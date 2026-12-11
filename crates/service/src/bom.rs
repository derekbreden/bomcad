//! `bom`: the bill of materials of an assembly, rolled up through its sub-assemblies, or as the
//! tree it is.
use crate::{Failure, Reply, Request, Service, bad, not_found};
use bomcad_project::{Found, Kind, Part, Project};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// How deep a bom is followed before it is taken to contain itself.
const DEEPEST: usize = 32;

/// A part whose bom is followed: an assembly, or any part whose catalog entry lists a bom.
fn assembly(part: &Part) -> bool {
    part.kind == Kind::Assembly || !part.bom.is_empty()
}

/// Which list a part goes on.
fn group(kind: Kind) -> &'static str {
    match kind {
        Kind::Made => "make",
        Kind::Bought => "buy",
        Kind::Tool => "tools",
        _ => "other",
    }
}

/// One part as a line: id, name, kind and maker number.
fn described(project: &Project, id: &str) -> Value {
    match project.part(id) {
        Some(p) => json!({ "id": p.id, "name": p.name, "kind": p.kind.name(), "maker_number": p.maker_number }),
        None => json!({ "id": id, "name": id, "kind": "missing", "maker_number": null }),
    }
}

/// Every leaf `of` takes, `times` over: by part and unit, the quantity, and each assembly it is
/// used in with the quantity that assembly takes in all.
fn roll(project: &Project, of: &Part, times: f64, depth: usize, out: &mut BTreeMap<(String, String), (f64, BTreeMap<String, f64>)>) {
    for item in &of.bom {
        let quantity = item.quantity * times;
        match project.part(&item.part) {
            Some(child) if assembly(child) && depth < DEEPEST && child.id != of.id => roll(project, child, quantity, depth + 1, out),
            _ => {
                let entry = out.entry((item.part.clone(), item.unit.clone())).or_default();
                entry.0 += quantity;
                *entry.1.entry(of.id.clone()).or_default() += quantity;
            }
        }
    }
}

/// `of` as the tree it is: each item with its quantity for `times` of `of`, and its own items.
fn tree(project: &Project, of: &Part, times: f64, depth: usize) -> Vec<Value> {
    of.bom
        .iter()
        .map(|item| {
            let quantity = item.quantity * times;
            let mut node = described(project, &item.part);
            node["quantity"] = json!(quantity);
            node["unit"] = json!(item.unit);
            if let Some(child) = project.part(&item.part).filter(|c| assembly(c) && depth < DEEPEST && c.id != of.id) {
                node["items"] = json!(tree(project, child, quantity, depth + 1));
            }
            node
        })
        .collect()
}

/// The assemblies a bom is asked of when none is named: the products, else every assembly no
/// other contains.
fn products(project: &Project) -> Vec<&Part> {
    let roots: Vec<&Part> = project.roots.iter().filter_map(|id| project.part(id)).filter(|p| assembly(p)).collect();
    if !roots.is_empty() {
        return roots;
    }
    project.parts.iter().filter(|p| assembly(p) && project.used_in(&p.id).is_empty()).collect()
}

pub(crate) fn op(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name", "quantity", "tree"])?;
    let project = service.project(request.text("project")?)?;
    let times = match request.whole("quantity")? {
        Some(0) => return Err(bad("quantity counts units to build, from 1")),
        Some(n) => n as f64,
        None => 1.0,
    };
    let shape_tree = match request.get("tree") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad("tree must be true or false")),
    };
    let of: Vec<&Part> = match request.text_or("name")? {
        Some(name) => match project.find(name) {
            Found::Part(p) if assembly(p) => vec![p],
            Found::Part(p) => return Err(bad(format!("{} has no bom: it is a {} part", p.id, p.kind.name())).hint("name an assembly; bomcad parts lists them")),
            Found::Ambiguous(parts) => return Err(ambiguous(name, &parts)),
            _ => return Err(not_found(format!("no part named {name:?}")).hint("bomcad parts lists every part")),
        },
        None => products(&project),
    };
    if of.is_empty() {
        return Err(not_found("the project has no assembly: no part lists a bom").hint("give a part a bom in the catalog (bomcad reference project)"));
    }
    let assemblies: Vec<Value> = of
        .iter()
        .map(|p| {
            let mut a = described(&project, &p.id);
            a["quantity"] = json!(times);
            a
        })
        .collect();
    if shape_tree {
        let items: Vec<Value> = of
            .iter()
            .map(|p| {
                let mut a = described(&project, &p.id);
                a["quantity"] = json!(times);
                a["items"] = json!(tree(&project, p, times, 0));
                a
            })
            .collect();
        return Ok(json!({ "of": assemblies, "tree": items, "view": { "view": "parts" } }));
    }
    let mut rolled = BTreeMap::new();
    for p in &of {
        roll(&project, p, times, 0, &mut rolled);
    }
    let mut groups: BTreeMap<&str, Vec<Value>> = ["make", "buy", "tools", "other"].into_iter().map(|g| (g, Vec::new())).collect();
    for ((id, unit), (quantity, used_in)) in &rolled {
        let mut line = described(&project, id);
        line["quantity"] = json!(quantity);
        line["unit"] = json!(unit);
        line["used_in"] = json!(used_in.iter().map(|(a, q)| json!({ "id": a, "name": project.part(a).map_or(a.as_str(), |p| p.name.as_str()), "quantity": q })).collect::<Vec<_>>());
        let kind = project.part(id).map_or(Kind::Other, |p| p.kind);
        groups.entry(group(kind)).or_default().push(line);
    }
    let named: Vec<&String> = rolled.keys().map(|(id, _)| id).collect();
    for tool in project.parts.iter().filter(|p| p.kind == Kind::Tool && !named.contains(&&p.id)) {
        let mut line = described(&project, &tool.id);
        line["quantity"] = Value::Null;
        line["used_in"] = json!([]);
        groups.entry("tools").or_default().push(line);
    }
    Ok(json!({ "of": assemblies, "make": groups["make"], "buy": groups["buy"], "tools": groups["tools"], "other": groups["other"], "view": { "view": "parts" } }))
}

/// A name more than one part answers to.
fn ambiguous(name: &str, parts: &[&Part]) -> Failure {
    Failure::new("ambiguous", format!("{name:?} is an alias of {}", parts.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", "))).hint("name one by its id")
}

//! Build planning over the validated catalog and its explicitly linked stock file.
use super::{CATALOG_LIMIT, Failure, Project, Reply, project_file};
use crate::routes::{err_json, ok_json};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use bomcad_project::{Kind, Part, Stock, StockEntry, stock};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

const MAX_QUANTITY: u32 = 1_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Materials {
    part: String,
    quantity: u32,
}

fn stock_file(project: &Project) -> Result<Option<Stock>, Failure> {
    let invalid = || {
        err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The project stock counts could not be read.",
        )
    };
    let file = project.config.stock_file.as_ref().ok_or_else(invalid)?;
    if file.is_none()
        && project
            .root
            .join(stock::FILE)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(None);
    }
    let file = file.as_deref().unwrap_or(stock::FILE);
    if !file.ends_with(".json") {
        return Err(invalid());
    }
    let path = project_file(project.root, file, CATALOG_LIMIT).ok_or_else(invalid)?;
    let text = fs::read_to_string(path).map_err(|_| invalid())?;
    let (stock, problems) = stock::read(&text, file, &project.catalog.parts, false);
    if !problems.is_empty() {
        return Err(invalid());
    }
    Ok(stock)
}

fn visit<'a>(
    project: &'a Project,
    part: &'a Part,
    seen: &mut BTreeSet<&'a str>,
    order: &mut Vec<&'a Part>,
    depth: usize,
) -> Result<(), Failure> {
    if depth >= 128 {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The assembly chain is too deep to plan.",
        ));
    }
    if seen.insert(&part.id) {
        for row in &part.bom {
            visit(project, project.part(&row.part)?, seen, order, depth + 1)?;
        }
        order.push(part);
    }
    Ok(())
}

fn rounded(n: f64) -> f64 {
    (n * 1e9).round() / 1e9
}

fn available(entry: &StockEntry) -> Option<f64> {
    entry.on_hand.map(|n| rounded((n - entry.reserved).max(0.)))
}

#[derive(Default)]
struct Demand {
    gross: f64,
    net: f64,
}

// Process shared components only after every parent. As in the native plan,
// a stocked subassembly consumes no additional parts. Unknown balances cannot
// cover a build, but the API keeps their counts and shortages unknown.
fn demand<'a>(parts: &[&'a Part], stock: &Option<Stock>, count: u32) -> BTreeMap<&'a str, Demand> {
    let mut needs = BTreeMap::new();
    needs.insert(
        parts[0].id.as_str(),
        Demand {
            gross: count.into(),
            net: count.into(),
        },
    );
    for (index, part) in parts.iter().enumerate() {
        let need = &needs[part.id.as_str()];
        let gross = need.gross;
        let required = if index == 0 {
            need.net
        } else if part.kind == Kind::Bought {
            0.
        } else {
            let balance = stock
                .as_ref()
                .and_then(|s| s.entry(&part.id))
                .and_then(available);
            rounded((need.net - balance.unwrap_or(0.)).max(0.))
        };
        for line in &part.bom {
            let child = needs.entry(line.part.as_str()).or_default();
            child.gross += gross * line.quantity;
            child.net += required * line.quantity;
        }
    }
    needs
}

fn buildable(parts: &[&Part], stock: &Option<Stock>) -> Option<u32> {
    let counts = stock.as_ref()?;
    if !parts[1..]
        .iter()
        .any(|p| counts.entry(&p.id).and_then(available).is_some())
    {
        return None;
    }
    let (mut low, mut high) = (0, MAX_QUANTITY + 1);
    while high - low > 1 {
        let mid = (low + high) / 2;
        let required = demand(parts, stock, mid);
        let covered = parts[1..]
            .iter()
            .filter(|p| p.bom.is_empty() || p.kind == Kind::Bought)
            .all(|p| {
                rounded(required[p.id.as_str()].net)
                    <= counts.entry(&p.id).and_then(available).unwrap_or(0.)
            });
        if covered { low = mid } else { high = mid }
    }
    Some(low)
}

pub(super) fn plan(project: &Project, q: Materials) -> Reply {
    let product = project.part(&q.part)?;
    if product.bom.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Choose a part with a bill of materials.",
        ));
    }
    if !(1..=MAX_QUANTITY).contains(&q.quantity) {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Choose a build quantity from 1 to 1,000,000.",
        ));
    }
    let stock = stock_file(project)?;
    let mut order = vec![];
    visit(project, product, &mut BTreeSet::new(), &mut order, 0)?;
    order.reverse();
    let requirements = demand(&order, &stock, q.quantity);
    let mut known_cost = None;
    let mut unpriced = 0;
    let mut rows = Vec::new();
    for part in &project.catalog.parts {
        let Some(need) = requirements.get(part.id.as_str()) else {
            continue;
        };
        if part.id == q.part {
            continue;
        }
        let entry = stock.as_ref().and_then(|s| s.entry(&part.id));
        let balance = entry.and_then(available);
        let seller = part
            .buy
            .iter()
            .find(|b| b.price.is_some())
            .or_else(|| part.buy.first());
        let unit_cost = seller.and_then(|b| Some(b.price? / b.pack));
        let cost = unit_cost.map(|v| rounded(v * need.gross));
        if !rounded(need.gross).is_finite()
            || !rounded(need.net).is_finite()
            || cost.is_some_and(|v| !v.is_finite())
        {
            return Err(err_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The build quantity is too large for this bill of materials.",
            ));
        }
        if let Some(amount) = cost {
            *known_cost.get_or_insert(0.) += amount;
        } else if part.bom.is_empty() {
            unpriced += 1;
        }
        rows.push(json!({
            "part":part.id, "name":part.name, "kind":part.kind.name(), "assembly":!part.bom.is_empty(),
            "unit":part.unit, "need":rounded(need.gross), "net_need":rounded(need.net),
            "available":balance, "on_order":entry.map(|e| e.on_order),
            "shortage":balance.map(|n| rounded((need.net - n).max(0.))),
            "estimated":entry.is_some_and(|e| e.estimated),
            "unit_cost":unit_cost, "cost":cost, "supplier":seller.and_then(|b| b.from.as_ref()),
            "lead_days":seller.and_then(|b| b.lead_days),
        }));
    }
    let known_cost = known_cost.map(rounded);
    Ok(ok_json(json!({
        "part":q.part, "quantity":q.quantity, "rows":rows, "buildable":buildable(&order, &stock),
        "currency":project.config.costs.as_ref().and_then(|c| c.currency.as_ref()),
        "cost":if unpriced == 0 { known_cost } else { None },
        "known_cost":known_cost, "unpriced":unpriced,
    }))?
    .into_response())
}

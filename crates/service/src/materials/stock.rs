//! A build netted against the stock file: what each part needs, what is short, what to buy and
//! how many builds the stock on hand covers.
use bomcad_project::{Buy, Kind, Part, Project, Stock};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The most builds `buildable` looks for.
const MOST: u64 = 1_000_000;

pub(super) fn rounded(n: f64) -> f64 {
    (n * 1e9).round() / 1e9
}

/// What reaches a part from above it: the parts its parents are short of, times their lines.
/// A part that is bought, or has no `bom`, passes nothing down.
fn passes_down(part: &Part) -> bool {
    !part.bom.is_empty() && part.kind != Kind::Bought
}

/// On hand less reserved; unknown when no count is recorded.
fn available(stock: &Stock, id: &str) -> Option<f64> {
    let entry = stock.entry(id)?;
    entry.on_hand.map(|n| rounded((n - entry.reserved).max(0.)))
}

/// Need and shortage of every part `order` (parents first) reaches, for `count` of its first.
/// The product itself is not netted against its own stock. An unknown balance counts as 0.
fn net(order: &[&Part], stock: &Stock, count: f64) -> BTreeMap<String, (f64, f64)> {
    let mut needs: BTreeMap<String, f64> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for (at, part) in order.iter().enumerate() {
        let need = if at == 0 { count } else { rounded(needs.get(&part.id).copied().unwrap_or(0.)) };
        let short = if at == 0 { need } else { rounded((need - available(stock, &part.id).unwrap_or(0.)).max(0.)) };
        if passes_down(part) {
            for line in &part.bom {
                *needs.entry(line.part.clone()).or_default() += short * line.quantity;
            }
        }
        out.insert(part.id.clone(), (need, short));
    }
    out
}

/// The parts bought or made to order: those that pass nothing down.
fn leaves<'a>(order: &[&'a Part]) -> Vec<&'a Part> {
    order.iter().skip(1).filter(|p| !passes_down(p)).copied().collect()
}

/// The first buy entry with a price, else the first.
fn seller(part: &Part) -> Option<&Buy> {
    part.buy.iter().find(|b| b.price.is_some()).or_else(|| part.buy.first())
}

fn order_line(part: &Part, quantity: f64) -> Value {
    let buy = seller(part);
    let pack = buy.map_or(1., |b| b.pack);
    let packs = (quantity / pack - 1e-9).ceil().max(1.);
    let cost = buy.and_then(|b| b.price).map(|price| rounded(packs * price));
    json!({
        "packs": packs, "pack": pack, "quantity": rounded(packs * pack), "cost": cost,
        "from": buy.and_then(|b| b.from.as_ref()), "number": buy.and_then(|b| b.number.as_ref()),
        "url": buy.and_then(|b| b.url.as_ref()), "leadDays": buy.and_then(|b| b.lead_days),
    })
}

pub(super) struct Planned {
    pub rows: Vec<Value>,
    pub to_buy: Value,
    pub buildable: Value,
}

/// `order` is every part the product reaches, parents first, the product first of all.
pub(super) fn plan(project: &Project, stock: &Stock, order: &[&Part], count: u64) -> Planned {
    let netted = net(order, stock, count as f64);
    let leaves = leaves(order);
    let mut orders: BTreeMap<&str, Value> = BTreeMap::new();
    for part in &leaves {
        let short = netted[&part.id].1;
        let on_order = stock.entry(&part.id).map_or(0., |e| e.on_order);
        let quantity = rounded((short - on_order).max(0.));
        if quantity > 0. {
            orders.insert(&part.id, order_line(part, quantity));
        }
    }
    let priced: Vec<f64> = orders.values().filter_map(|o| o["cost"].as_f64()).collect();
    let sellers: BTreeSet<&str> = orders.values().filter_map(|o| o["from"].as_str()).collect();
    let to_buy = json!({
        "cost": if orders.is_empty() || !priced.is_empty() { Some(rounded(priced.iter().fold(0., |sum, cost| sum + cost))) } else { None },
        "unpriced": orders.len() - priced.len(), "lines": orders.len(), "sellers": sellers.len(),
    });

    let feasible = |m: u64| {
        let netted = net(order, stock, m as f64);
        leaves.iter().all(|p| netted[&p.id].1 <= 0.)
    };
    let (mut low, mut high) = (0, MOST);
    if feasible(MOST) {
        low = MOST;
    } else {
        while high - low > 1 {
            let mid = low + (high - low) / 2;
            if feasible(mid) { low = mid } else { high = mid }
        }
    }
    let next = net(order, stock, (low + 1).min(MOST) as f64);
    let mut limited: Vec<&Part> = if low == MOST { vec![] } else { leaves.iter().filter(|p| next[&p.id].1 > 0.).copied().collect() };
    limited.sort_by_cached_key(|p| p.name.to_lowercase());
    let unknown = leaves.iter().filter(|p| next[&p.id].0 > 0. && available(stock, &p.id).is_none()).count();
    let buildable = json!({
        "quantity": low,
        "limitedBy": limited.iter().map(|p| json!({"id": p.id, "name": p.name})).collect::<Vec<_>>(),
        "unknown": unknown,
    });

    let root = order.first().map(|p| p.id.as_str());
    let mut ids: Vec<&str> = order.iter().skip(1).map(|p| p.id.as_str()).collect();
    ids.extend(stock.entries.iter().map(|e| e.part.as_str()).filter(|id| !netted.contains_key(*id) || Some(*id) == root));
    let mut rows: Vec<Value> = ids
        .into_iter()
        .filter_map(|id| {
            let part = project.part(id)?;
            let entry = stock.entry(id);
            let reached = netted.get(id).filter(|_| Some(id) != root);
            let mut row = json!({
                "id": id, "name": part.name, "unit": part.unit,
                "available": available(stock, id), "incoming": rounded(entry.map_or(0., |e| e.on_order)),
                "estimated": entry.is_some_and(|e| e.estimated),
                "needed": reached.map(|n| n.0), "shortage": reached.map(|n| n.1),
                "location": entry.and_then(|e| e.location.as_ref()), "counted": entry.and_then(|e| e.counted.as_ref()),
            });
            if let Some(line) = orders.get(id) {
                row["order"] = line.clone();
            }
            Some(row)
        })
        .collect();
    rows.sort_by_cached_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
    Planned { rows, to_buy, buildable }
}

//! Stock in a ledger kept as Markdown tables: a `stock.json` of `resources` beside the catalog,
//! with opening balances from purchase lots (`purchases.export.json`, `purchases.md`) or
//! counts, followed by physical stock events. Only resource totals leave the project. Order
//! numbers and purchase records stay here.
use super::tables::read;
use bomcad_project::{Part, Project};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn date(purchase: &Value) -> Option<&str> {
    ["delivery_date", "receipt_date", "order_date", "row_date"]
        .into_iter()
        .find_map(|key| {
            let date = &purchase[key];
            date.as_str().and_then(|d| d.get(..10)).or_else(|| {
                (date["precision"] == "day")
                    .then(|| date["value"].as_str())
                    .flatten()
            })
        })
}

struct Lots<'a> {
    purchases: BTreeMap<&'a str, &'a Value>,
    products: BTreeMap<&'a str, Vec<&'a str>>,
}

impl<'a> Lots<'a> {
    fn new(export: &'a Value, rows: &'a str) -> Self {
        let purchases = array(&export["purchases"])
            .iter()
            .filter_map(|p| Some((p["purchase_id"].as_str()?, p)))
            .collect();
        let mut products: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for line in rows.lines() {
            let Some((_, tail)) = line.split_once("<!--purchase:") else {
                continue;
            };
            let Some((id, _)) = tail.split_once("-->") else {
                continue;
            };
            let Some(cell) = line.trim().trim_matches('|').split('|').nth(1) else {
                continue;
            };
            for code in cell
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|s| s.len() == 10 && s.starts_with("B0"))
            {
                products.entry(code).or_default().push(id);
            }
        }
        Self {
            purchases,
            products,
        }
    }

    fn balance(&self, item: &Value) -> Option<(f64, f64)> {
        if let Some(q) = item["onHand"].as_f64() {
            return Some((q, item["incoming"].as_f64().unwrap_or_default()));
        }
        if item["balanceUnknown"] == true {
            return None;
        }
        let rules = &item["match"];
        let mut lots = BTreeMap::new();
        let codes = array(&rules["asins"])
            .iter()
            .filter_map(Value::as_str)
            .chain(rules["asin"].as_str());
        for code in codes {
            for &id in self.products.get(code).into_iter().flatten() {
                if array(&rules["exclude"]).iter().any(|v| v == id) {
                    continue;
                }
                let purchase = self.purchases.get(id)?;
                if purchase["record_role"] == "group_summary" {
                    continue;
                }
                let n = rules["overrides"][id].as_f64().unwrap_or_else(|| {
                    purchase["quantity"].as_f64().unwrap_or(1.)
                        * rules["packSize"].as_f64().unwrap_or(1.)
                });
                lots.insert(id, n);
            }
        }
        for lot in array(&item["purchases"]) {
            let id = lot.as_str().or_else(|| lot["id"].as_str())?;
            let purchase = self.purchases.get(id)?;
            let n = lot["quantity"].as_f64().unwrap_or_else(|| {
                purchase["quantity"].as_f64().unwrap_or(1.) * lot["packSize"].as_f64().unwrap_or(1.)
            });
            lots.insert(id, n);
        }
        let reported = &item["reported"];
        let baseline = reported["onHand"].as_f64();
        if lots.is_empty() && baseline.is_none() {
            return None;
        }
        let through = reported["through"]
            .as_str()
            .or_else(|| reported["asOf"].as_str())
            .unwrap_or_default();
        let mut usable = baseline.unwrap_or_else(|| -item["deducted"].as_f64().unwrap_or_default());
        let mut incoming = 0.;
        for (id, n) in lots {
            let purchase = self.purchases.get(id)?;
            match purchase["fulfillment"].as_str()? {
                "ACQUIRED" | "REPLACEMENT"
                    if baseline.is_none() || date(purchase).is_some_and(|d| d > through) =>
                {
                    usable += n
                }
                "ON-ORDER" => incoming += n,
                _ => {}
            }
        }
        Some((usable.max(0.), incoming))
    }
}

fn rounded(n: f64) -> f64 {
    (n * 1e9).round() / 1e9
}

pub(super) fn inventory(project: &Project, root: &Part, count: u64) -> Vec<Value> {
    let Some(stock) =
        read(project, "stock.json").and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return vec![];
    };
    let export = read(project, "purchases.export.json")
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let lines = read(project, "purchases.md").unwrap_or_default();
    let lots = Lots::new(&export, &lines);
    let mut rows = vec![];
    for resource in array(&stock["resources"]) {
        let (Some(id), Some(name), Some(unit)) = (
            resource["id"].as_str(),
            resource["name"].as_str(),
            resource["unit"].as_str(),
        ) else {
            continue;
        };
        let mut reserved = resource["reserved"].as_f64().unwrap_or_default();
        let balance = lots.balance(resource);
        let mut on_hand = balance.map(|v| v.0);
        let mut incoming = balance.map(|v| v.1).unwrap_or_default();
        let mut estimated = resource["estimated"]
            .as_bool()
            .unwrap_or_else(|| resource["onHand"].is_null() && on_hand.is_some_and(|n| n > 0.));
        for event in array(&stock["observations"])
            .iter()
            .chain(array(&stock["events"]))
        {
            if event["resource"] == id {
                if let Some(n) = event["reserved"].as_f64() {
                    reserved = n;
                }
                if let Some(n) = event["incoming"].as_f64() {
                    incoming = n;
                }
                match event["kind"].as_str() {
                    Some("receipt") => {
                        if let Some(q) = event["quantity"].as_f64() {
                            on_hand = Some(on_hand.unwrap_or_default() + q);
                            incoming = (incoming - q).max(0.);
                        }
                    }
                    Some("count") | None => {
                        on_hand = event
                            .get("quantity")
                            .or_else(|| event.get("onHand"))
                            .and_then(Value::as_f64);
                        estimated = event["estimated"].as_bool().unwrap_or(false);
                    }
                    _ => {}
                }
            }
            if event["kind"] == "completion" {
                for input in array(&event["inputs"])
                    .iter()
                    .filter(|i| i["resource"] == id)
                {
                    on_hand = on_hand.zip(input["quantity"].as_f64()).map(|(n, q)| n - q);
                    estimated |= input["estimated"] == true;
                }
                if event["output"]["resource"] == id {
                    on_hand = event["output"]["quantity"]
                        .as_f64()
                        .map(|q| on_hand.unwrap_or_default() + q);
                }
            }
        }
        let available = on_hand
            .filter(|n| *n >= 0.)
            .map(|n| rounded((n - reserved).max(0.)));
        let plan = &resource["planning"];
        let need = (plan["root"] == root.id)
            .then(|| plan["perUnit"].as_f64())
            .flatten()
            .map(|q| {
                rounded(if plan["reusable"] == true {
                    q
                } else {
                    q * count as f64
                })
            });
        let shortage = need.zip(available).map(|(q, n)| rounded((q - n).max(0.)));
        rows.push(json!({"id":id,"name":name,"unit":unit,"available":available,"incoming":rounded(incoming),"estimated":estimated,"needed":need,"shortage":shortage,"location":null,"counted":null}));
    }
    rows.sort_by_cached_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
    rows
}

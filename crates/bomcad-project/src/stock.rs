use crate::bom_cost::{
    BomLine, PurchasesIndex, category_name, plain_markdown, read_purchases_index, strip_pack,
};
use crate::materials::{MaterialCatalog, bom_items, material_configurations};
use crate::types::{
    BuildGapRow, BuildMaterialRow, BuildPlanResponse, BuildResourceRow, MaterialStockSummary,
    PurchasePackChoice, ShortageRow, StockEventInput, StockEventResult, UnitForecastCounts,
    UnitForecastPoint,
};
use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const EPSILON: f64 = 1e-8;
static UUID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Generates an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`) with zero external crates.
pub fn utc_now_iso() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    let sec = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

/// Howard Hinnant's exact civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Generates a unique RFC-4122-style UUID v4 string without pulling extra dependencies.
pub fn generate_uuid() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    let seq = UUID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(now.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    )
}

fn round_qty(v: f64) -> f64 {
    (v * 1e9).round() / 1e9
}

pub fn material_key(material: &str, finish: Option<&str>) -> String {
    match finish {
        Some(f) if !f.is_empty() => format!("{material}:{f}"),
        _ => material.to_string(),
    }
}

pub fn normal_stock_unit(unit: &str) -> &str {
    match unit {
        "pieces" | "piece" | "sets" | "set" | "caps" | "collars" | "rods" => "ea",
        "inches" => "in",
        other => other,
    }
}

pub fn convert_stock(value: f64, from: &str, to: &str) -> Option<f64> {
    let f = normal_stock_unit(from);
    let t = normal_stock_unit(to);
    if f == t {
        return Some(value);
    }
    let spec = |u: &str| -> Option<(&str, f64)> {
        match u {
            "mm" => Some(("length", 1.0)),
            "m" => Some(("length", 1000.0)),
            "ft" => Some(("length", 304.8)),
            "in" => Some(("length", 25.4)),
            "kg" => Some(("mass", 1000.0)),
            "g" => Some(("mass", 1.0)),
            "ea" => Some(("count", 1.0)),
            _ => None,
        }
    };
    let (fk, fs) = spec(f)?;
    let (tk, ts) = spec(t)?;
    if fk != tk {
        return None;
    }
    Some(value * fs / ts)
}

fn is_integer_unit(unit: &str) -> bool {
    matches!(
        unit,
        "ea" | "pieces" | "piece" | "sets" | "set" | "caps" | "collars" | "rods" | "coil cuts"
    )
}

fn re_asin() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\bB0[A-Z0-9]{8}\b").unwrap())
}

fn re_filament_family() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(PET-GF|PETG|Bambu TPU 85A|Bambu TPU 90A|Siraya TPU 85A)(?: |$)").unwrap()
    })
}

fn extract_asin(s: Option<&str>) -> Option<String> {
    let text = s?;
    re_asin().find(text).map(|m| m.as_str().to_string())
}

fn url_identity(s: Option<&str>) -> String {
    let Some(v) = s else {
        return String::new();
    };
    let no_q = v.split(['?', '#']).next().unwrap_or(v);
    no_q.trim_end_matches('/').to_string()
}

fn stock_name_norm(s: &str) -> String {
    strip_pack(&plain_markdown(s)).to_ascii_lowercase()
}

/// Planning metadata attached to a resource in `stock.json`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ResourcePlanning {
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default, alias = "perUnit")]
    pub per_unit: Option<f64>,
    #[serde(default, alias = "materialAllowance")]
    pub material_allowance: Option<f64>,
    #[serde(default)]
    pub reusable: bool,
    #[serde(default, alias = "purchaseReserve")]
    pub purchase_reserve: Option<HashMap<String, f64>>,
}

/// Derived resource balance after purchase-ledger resolution & event replay.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DerivedResource {
    pub id: String,
    pub name: String,
    pub unit: String,
    pub category: Option<String>,
    pub href: Option<String>,
    pub materials: Vec<String>,
    pub on_hand: Option<f64>,
    pub available: Option<f64>,
    pub incoming: f64,
    pub reserved: f64,
    pub estimated: bool,
    pub needs_count: bool,
    pub basis: Option<String>,
    pub as_of: Option<String>,
    pub note: String,
    pub purchase_reference: Option<serde_json::Value>,
    pub planning: ResourcePlanning,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MaterialBalance {
    pub material: String,
    pub finish: Option<String>,
    pub on_hand: Option<f64>,
    pub available: Option<f64>,
    pub incoming: f64,
    pub reserved: f64,
    pub estimated: bool,
    pub needs_count: bool,
    pub as_of: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct MaterialStockInput {
    pub resource: String,
    pub quantity: Option<f64>,
    pub finish: Option<String>,
    /// `None` (normal) | `Some("reusable")` | `Some("kit")`
    pub mode: Option<String>,
    pub estimated: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MaterialStockState {
    pub has_stock_file: bool,
    pub as_of: Option<String>,
    pub opening_note: Option<String>,
    pub resources: HashMap<String, DerivedResource>,
    pub inputs: HashMap<String, Vec<MaterialStockInput>>,
    pub materials: HashMap<String, MaterialBalance>,
    pub events_count: usize,
}

fn available_stock(on_hand: Option<f64>, reserved: f64) -> Option<f64> {
    let oh = on_hand?;
    if !oh.is_finite() {
        return None;
    }
    Some((oh - reserved).max(0.0))
}

fn derive_resource_from_json(
    raw: &serde_json::Value,
    opening_as_of: Option<&str>,
    purchases: Option<&PurchasesIndex>,
) -> DerivedResource {
    let id = raw
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let name = raw
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(&id)
        .to_string();
    let unit = raw
        .get("unit")
        .and_then(|v| v.as_str())
        .unwrap_or("ea")
        .to_string();
    let category = raw
        .get("category")
        .and_then(|v| v.as_str())
        .map(String::from);
    let href = raw.get("href").and_then(|v| v.as_str()).map(String::from);
    let materials: Vec<String> = raw
        .get("materials")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let planning: ResourcePlanning = raw
        .get("planning")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let reserved = raw.get("reserved").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let purchase_reference = raw.get("purchaseReference").cloned();

    let mut item = DerivedResource {
        id: id.clone(),
        name,
        unit: unit.clone(),
        category,
        href,
        materials,
        on_hand: raw.get("onHand").and_then(|v| v.as_f64()),
        available: None,
        incoming: raw.get("incoming").and_then(|v| v.as_f64()).unwrap_or(0.0),
        reserved,
        estimated: raw
            .get("estimated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        needs_count: false,
        basis: raw.get("basis").and_then(|v| v.as_str()).map(String::from),
        as_of: raw.get("asOf").and_then(|v| v.as_str()).map(String::from),
        note: raw
            .get("note")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        purchase_reference,
        planning,
    };

    let has_match = raw.get("match").is_some_and(|v| !v.is_null());
    let has_purchases = raw
        .get("purchases")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty());
    let has_reported = raw.get("reported").is_some_and(|v| !v.is_null());

    let Some(pidx) = purchases else {
        if let Some(rep) = raw.get("reported").and_then(|v| v.as_object()) {
            item.on_hand = rep.get("onHand").and_then(|v| v.as_f64());
            item.estimated = raw
                .get("estimated")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            item.basis = item.basis.or_else(|| Some("reported".to_string()));
            if let Some(d) = rep.get("asOf").and_then(|v| v.as_str()) {
                item.as_of = Some(d.to_string());
            }
        }
        item.available = available_stock(item.on_hand, item.reserved);
        return item;
    };

    if !has_match && !has_purchases && !has_reported {
        if raw
            .get("balanceUnknown")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            item.on_hand = None;
            item.incoming = 0.0;
        }
        item.available = available_stock(item.on_hand, item.reserved);
        return item;
    }

    let mut matched: HashMap<String, (&crate::bom_cost::ExportedPurchase, f64)> = HashMap::new();

    if let Some(mobj) = raw.get("match").and_then(|v| v.as_object()) {
        let mut asins: Vec<String> = Vec::new();
        if let Some(arr) = mobj.get("asins").and_then(|v| v.as_array()) {
            for a in arr {
                if let Some(s) = a.as_str() {
                    asins.push(s.to_string());
                }
            }
        } else if let Some(s) = mobj.get("asin").and_then(|v| v.as_str()) {
            asins.push(s.to_string());
        }
        let exclude: HashSet<String> = mobj
            .get("exclude")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let overrides = mobj.get("overrides").and_then(|v| v.as_object());
        let pack_size = mobj.get("packSize").and_then(|v| v.as_f64()).unwrap_or(1.0);

        for asin in &asins {
            if let Some(pids) = pidx.by_asin.get(asin) {
                for pid in pids {
                    if exclude.contains(pid) {
                        continue;
                    }
                    let Some(purchase) = pidx.by_id.get(pid) else {
                        continue;
                    };
                    if purchase.record_role.as_deref() == Some("group_summary") {
                        continue;
                    }
                    let qty = overrides
                        .and_then(|o| o.get(pid))
                        .and_then(|v| v.as_f64())
                        .unwrap_or_else(|| purchase.quantity.unwrap_or(1.0) * pack_size);
                    matched.insert(pid.clone(), (purchase, qty));
                }
            }
        }
    }

    if let Some(parr) = raw.get("purchases").and_then(|v| v.as_array()) {
        for entry in parr {
            let (pid, explicit_qty, pack_size) = if let Some(s) = entry.as_str() {
                (s.to_string(), None, 1.0)
            } else if let Some(obj) = entry.as_object() {
                let s = obj
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let q = obj.get("quantity").and_then(|v| v.as_f64());
                let ps = obj.get("packSize").and_then(|v| v.as_f64()).unwrap_or(1.0);
                (s, q, ps)
            } else {
                continue;
            };
            let Some(purchase) = pidx.by_id.get(&pid) else {
                continue;
            };
            let qty = explicit_qty.unwrap_or_else(|| purchase.quantity.unwrap_or(1.0) * pack_size);
            matched.insert(pid, (purchase, qty));
        }
    }

    let mut dates: Vec<String> = matched
        .values()
        .filter_map(|(p, _)| p.best_date())
        .collect();
    if let Some(d) = raw
        .get("reported")
        .and_then(|r| r.get("asOf"))
        .and_then(|v| v.as_str())
    {
        dates.push(d.to_string());
    }
    dates.sort();
    let latest_date = dates
        .last()
        .cloned()
        .or_else(|| item.as_of.clone())
        .or_else(|| opening_as_of.map(String::from));

    if let Some(rep) = raw.get("reported").and_then(|v| v.as_object()) {
        let through = rep
            .get("through")
            .or_else(|| rep.get("asOf"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let mut extra_acquired = 0.0;
        let mut incoming = 0.0;
        for (purchase, qty) in matched.values() {
            match purchase.fulfillment.as_deref() {
                Some("ON-ORDER") => incoming += *qty,
                Some("ACQUIRED") | Some("REPLACEMENT") => {
                    let d = purchase.best_date().unwrap_or_default();
                    if d.as_str() > through {
                        extra_acquired += *qty;
                    }
                }
                _ => {}
            }
        }
        let base_oh = rep.get("onHand").and_then(|v| v.as_f64()).unwrap_or(0.0);
        item.on_hand = Some(round_qty(base_oh + extra_acquired));
        item.incoming = round_qty(incoming);
        item.estimated = raw
            .get("estimated")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        item.basis = item.basis.or_else(|| Some("reported".to_string()));
        item.as_of = latest_date;
    } else if raw
        .get("balanceUnknown")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        item.on_hand = None;
        item.incoming = 0.0;
        item.estimated = raw
            .get("estimated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        item.basis = item.basis.or_else(|| {
            Some(if item.purchase_reference.is_some() {
                "related_purchase".to_string()
            } else {
                "unknown".to_string()
            })
        });
        item.as_of = latest_date;
    } else {
        let mut acquired = 0.0;
        let mut incoming = 0.0;
        for (purchase, qty) in matched.values() {
            match purchase.fulfillment.as_deref() {
                Some("ACQUIRED") | Some("REPLACEMENT") => acquired += *qty,
                Some("ON-ORDER") => incoming += *qty,
                _ => {}
            }
        }
        let deducted = raw.get("deducted").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let oh = round_qty((acquired - deducted).max(0.0));
        item.on_hand = Some(oh);
        item.incoming = round_qty(incoming);
        item.estimated = raw
            .get("estimated")
            .and_then(|v| v.as_bool())
            .unwrap_or(oh > 0.0);
        item.basis = item.basis.or_else(|| {
            Some(if oh == 0.0 && item.incoming > 0.0 {
                "order".to_string()
            } else {
                "purchase_ledger".to_string()
            })
        });
        item.as_of = latest_date;
        if item.note.is_empty() {
            item.note = if oh == 0.0 && item.incoming > 0.0 {
                "On order in the purchase ledger; arrival is required before assembly.".to_string()
            } else if deducted > 0.0 {
                format!(
                    "Derived from the purchase ledger minus a provisional reserve of {deducted} {}; usable remainder is uncounted.",
                    item.unit
                )
            } else if item.estimated {
                "Derived from the purchase ledger; usable remainder after development is not separately counted.".to_string()
            } else {
                "Derived from the purchase ledger.".to_string()
            };
        }
    }

    item.available = available_stock(item.on_hand, item.reserved);
    item
}

#[derive(Debug, Clone)]
pub struct ProjectedStockLedger {
    pub record: serde_json::Value,
    pub resources: HashMap<String, DerivedResource>,
    pub materials: HashMap<String, MaterialBalance>,
    pub as_of: Option<String>,
    pub opening_note: Option<String>,
    pub events_count: usize,
}

/// Projects `stock.json` v3 balances by deriving purchase-ledger openings and replaying all events.
pub fn project_stock(
    record: &serde_json::Value,
    purchases: Option<&PurchasesIndex>,
) -> ProjectedStockLedger {
    let opening_as_of = record
        .get("opening")
        .and_then(|o| o.get("asOf"))
        .and_then(|v| v.as_str());
    let opening_note = record
        .get("opening")
        .and_then(|o| o.get("note"))
        .and_then(|v| v.as_str())
        .map(String::from);

    let mut resources: HashMap<String, DerivedResource> = HashMap::new();
    if let Some(arr) = record.get("resources").and_then(|v| v.as_array()) {
        for r in arr {
            let derived = derive_resource_from_json(r, opening_as_of, purchases);
            if !derived.id.is_empty() {
                resources.insert(derived.id.clone(), derived);
            }
        }
    }

    let mut materials: HashMap<String, MaterialBalance> = HashMap::new();

    // Replay observations
    if let Some(obs_arr) = record.get("observations").and_then(|v| v.as_array()) {
        for obs in obs_arr {
            if let Some(res_id) = obs.get("resource").and_then(|v| v.as_str()) {
                if let Some(r) = resources.get_mut(res_id) {
                    apply_observation_to_resource(r, obs);
                }
            } else if let Some(mat_id) = obs.get("material").and_then(|v| v.as_str()) {
                let fin = obs.get("finish").and_then(|v| v.as_str());
                let key = material_key(mat_id, fin);
                let entry = materials.entry(key).or_insert_with(|| MaterialBalance {
                    material: mat_id.to_string(),
                    finish: fin.map(String::from),
                    ..Default::default()
                });
                if let Some(oh) = obs.get("onHand").and_then(|v| v.as_f64()) {
                    entry.on_hand = Some(oh);
                }
                if let Some(res) = obs.get("reserved").and_then(|v| v.as_f64()) {
                    entry.reserved = res;
                }
                if let Some(inc) = obs.get("incoming").and_then(|v| v.as_f64()) {
                    entry.incoming = inc;
                }
                if let Some(est) = obs.get("estimated").and_then(|v| v.as_bool()) {
                    entry.estimated = est;
                }
                if let Some(d) = obs.get("asOf").and_then(|v| v.as_str()) {
                    entry.as_of = Some(d.to_string());
                }
                if let Some(n) = obs.get("note").and_then(|v| v.as_str()) {
                    entry.note = n.to_string();
                }
            }
        }
    }

    let events = record
        .get("events")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    for ev in &events {
        let kind = ev.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let occurred = ev
            .get("occurredAt")
            .and_then(|v| v.as_str())
            .map(String::from);
        let note = ev.get("note").and_then(|v| v.as_str()).unwrap_or("");

        match kind {
            "count" => {
                let qty = ev.get("quantity").and_then(|v| v.as_f64());
                let est = ev
                    .get("estimated")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let inc = ev.get("incoming").and_then(|v| v.as_f64());
                let res = ev.get("reserved").and_then(|v| v.as_f64());
                let display_note = if note.is_empty() {
                    "Physical stock count recorded."
                } else {
                    note
                };
                if let Some(res_id) = ev.get("resource").and_then(|v| v.as_str()) {
                    if let Some(t) = resources.get_mut(res_id) {
                        t.on_hand = qty;
                        t.estimated = est;
                        t.as_of = occurred.clone();
                        t.note = display_note.to_string();
                        t.basis = Some("count".to_string());
                        if let Some(i) = inc {
                            t.incoming = i;
                        }
                        if let Some(r) = res {
                            t.reserved = r;
                        }
                    }
                } else if let Some(mat_id) = ev.get("material").and_then(|v| v.as_str()) {
                    let fin = ev.get("finish").and_then(|v| v.as_str());
                    let key = material_key(mat_id, fin);
                    let t = materials.entry(key).or_insert_with(|| MaterialBalance {
                        material: mat_id.to_string(),
                        finish: fin.map(String::from),
                        ..Default::default()
                    });
                    t.on_hand = qty;
                    t.estimated = est;
                    t.as_of = occurred.clone();
                    t.note = display_note.to_string();
                    if let Some(i) = inc {
                        t.incoming = i;
                    }
                    if let Some(r) = res {
                        t.reserved = r;
                    }
                }
            }
            "receipt" => {
                let qty = ev.get("quantity").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let display_note = if note.is_empty() {
                    "Receipt recorded; usable stock follows this ledger."
                } else {
                    note
                };
                if let Some(res_id) = ev.get("resource").and_then(|v| v.as_str()) {
                    if let Some(t) = resources.get_mut(res_id) {
                        t.on_hand = Some(t.on_hand.unwrap_or(0.0) + qty);
                        t.incoming = (t.incoming - qty).max(0.0);
                        t.as_of = occurred.clone();
                        t.note = display_note.to_string();
                        t.basis = Some("receipt".to_string());
                    }
                } else if let Some(mat_id) = ev.get("material").and_then(|v| v.as_str()) {
                    let fin = ev.get("finish").and_then(|v| v.as_str());
                    let key = material_key(mat_id, fin);
                    let t = materials.entry(key).or_insert_with(|| MaterialBalance {
                        material: mat_id.to_string(),
                        finish: fin.map(String::from),
                        ..Default::default()
                    });
                    t.on_hand = Some(t.on_hand.unwrap_or(0.0) + qty);
                    t.incoming = (t.incoming - qty).max(0.0);
                    t.as_of = occurred.clone();
                    t.note = display_note.to_string();
                }
            }
            "completion" => {
                if let Some(inputs) = ev.get("inputs").and_then(|v| v.as_array()) {
                    for inp in inputs {
                        let q = inp.get("quantity").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let est = inp
                            .get("estimated")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if let Some(res_id) = inp.get("resource").and_then(|v| v.as_str()) {
                            if let Some(t) = resources.get_mut(res_id) {
                                if let Some(oh) = t.on_hand {
                                    t.on_hand = Some(oh - q);
                                }
                                if est {
                                    t.estimated = true;
                                }
                                t.as_of = occurred.clone();
                                t.note = "Recorded use is deducted from the last balance; a physical count establishes the remaining usable stock.".to_string();
                            }
                        } else if let Some(mat_id) = inp.get("material").and_then(|v| v.as_str()) {
                            let fin = inp.get("finish").and_then(|v| v.as_str());
                            let key = material_key(mat_id, fin);
                            let t = materials.entry(key).or_insert_with(|| MaterialBalance {
                                material: mat_id.to_string(),
                                finish: fin.map(String::from),
                                ..Default::default()
                            });
                            if let Some(oh) = t.on_hand {
                                t.on_hand = Some(oh - q);
                            }
                            if est {
                                t.estimated = true;
                            }
                            t.as_of = occurred.clone();
                            t.note = "Recorded use is deducted from the last balance; a physical count establishes the remaining usable stock.".to_string();
                        }
                    }
                }
                if let Some(out) = ev.get("output").and_then(|v| v.as_object())
                    && let Some(mat_id) = out.get("material").and_then(|v| v.as_str())
                {
                    let fin = out.get("finish").and_then(|v| v.as_str());
                    let q = out.get("quantity").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let key = material_key(mat_id, fin);
                    let t = materials.entry(key).or_insert_with(|| MaterialBalance {
                        material: mat_id.to_string(),
                        finish: fin.map(String::from),
                        ..Default::default()
                    });
                    t.on_hand = Some(t.on_hand.unwrap_or(0.0) + q);
                    t.as_of = occurred.clone();
                    t.note = if note.is_empty() {
                        "Completed stock from recorded work.".to_string()
                    } else {
                        note.to_string()
                    };
                }
            }
            _ => {}
        }
    }

    let mut dates: Vec<String> = Vec::new();
    for r in resources.values_mut() {
        r.available = available_stock(r.on_hand, r.reserved);
        if r.on_hand.is_some_and(|oh| oh < 0.0) {
            r.needs_count = true;
            r.estimated = true;
            r.note = "Recorded consumption exceeds the last balance; a stock count is needed."
                .to_string();
        }
        if let Some(d) = &r.as_of {
            dates.push(d.clone());
        }
    }
    for m in materials.values_mut() {
        m.available = available_stock(m.on_hand, m.reserved);
        if m.on_hand.is_some_and(|oh| oh < 0.0) {
            m.needs_count = true;
            m.estimated = true;
            m.note = "Recorded consumption exceeds the last balance; a stock count is needed."
                .to_string();
        }
        if let Some(d) = &m.as_of {
            dates.push(d.clone());
        }
    }
    dates.sort();
    let as_of = dates
        .last()
        .cloned()
        .or_else(|| opening_as_of.map(String::from));

    ProjectedStockLedger {
        record: record.clone(),
        resources,
        materials,
        as_of,
        opening_note,
        events_count: events.len(),
    }
}

fn apply_observation_to_resource(r: &mut DerivedResource, obs: &serde_json::Value) {
    if let Some(oh) = obs.get("onHand").and_then(|v| v.as_f64()) {
        r.on_hand = Some(oh);
    }
    if let Some(res) = obs.get("reserved").and_then(|v| v.as_f64()) {
        r.reserved = res;
    }
    if let Some(inc) = obs.get("incoming").and_then(|v| v.as_f64()) {
        r.incoming = inc;
    }
    if let Some(est) = obs.get("estimated").and_then(|v| v.as_bool()) {
        r.estimated = est;
    }
    if let Some(d) = obs.get("asOf").and_then(|v| v.as_str()) {
        r.as_of = Some(d.to_string());
    }
    if let Some(n) = obs.get("note").and_then(|v| v.as_str()) {
        r.note = n.to_string();
    }
}

/// Joins `stock.json` (or generic `bom.csv` stock) with BOM lines to map every material to physical inputs.
pub fn read_material_stock(
    ledger_dir: &Path,
    catalog: &MaterialCatalog,
    bom_lines: &[BomLine],
) -> MaterialStockState {
    let stock_path = ledger_dir.join("stock.json");
    let stock_text = fs::read_to_string(&stock_path).ok();

    let (has_stock_file, record, mut resources, materials, as_of, opening_note, events_count) =
        if let Some(text) = stock_text
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
        {
            let purchases = read_purchases_index(ledger_dir);
            let proj = project_stock(&val, purchases.as_ref());
            (
                true,
                proj.record,
                proj.resources,
                proj.materials,
                proj.as_of,
                proj.opening_note,
                proj.events_count,
            )
        } else {
            // Synthetic stock from bom.csv if present
            let mut synth_res = HashMap::new();
            for line in bom_lines {
                if let Some(oh) = line.csv_stock_on_hand {
                    let id = line
                        .targets
                        .as_ref()
                        .and_then(|t| t.first())
                        .map(|t| t.id.clone())
                        .unwrap_or_else(|| line.name.clone());
                    synth_res.insert(
                        id.clone(),
                        DerivedResource {
                            id: id.clone(),
                            name: line.name.clone(),
                            unit: "ea".to_string(),
                            category: Some(line.category.clone()),
                            href: line.href.clone(),
                            materials: vec![id],
                            on_hand: Some(oh),
                            available: Some(oh.max(0.0)),
                            incoming: 0.0,
                            reserved: 0.0,
                            estimated: false,
                            needs_count: false,
                            basis: Some("bom_csv".to_string()),
                            as_of: None,
                            note: "Stock quantity read from bom.csv.".to_string(),
                            purchase_reference: None,
                            planning: ResourcePlanning::default(),
                        },
                    );
                }
            }
            (
                false,
                serde_json::json!({}),
                synth_res,
                HashMap::new(),
                None,
                None,
                0,
            )
        };

    let mut inputs: HashMap<String, Vec<MaterialStockInput>> = HashMap::new();
    let Some(root_id) = catalog.root_id() else {
        return MaterialStockState {
            has_stock_file,
            as_of,
            opening_note,
            resources,
            inputs,
            materials,
            events_count,
        };
    };

    let configs = material_configurations(catalog, root_id);
    let mut home: HashMap<String, usize> = HashMap::new();
    for (c, cfg) in configs.iter().enumerate() {
        for id in cfg.quantities.keys() {
            home.entry(id.clone()).or_insert(c);
        }
    }

    // Explicit bindings from `record.bindings` and each resource's `materials` array
    let mut material_bindings: HashMap<String, String> = HashMap::new();
    if let Some(bobj) = record.get("bindings").and_then(|v| v.as_object()) {
        for (k, v) in bobj {
            if let Some(s) = v.as_str() {
                material_bindings.insert(k.clone(), s.to_string());
            }
        }
    }
    for res in resources.values() {
        for mat_id in &res.materials {
            material_bindings.insert(mat_id.clone(), res.id.clone());
        }
    }

    let printing_faucet: HashSet<String> = record
        .get("printing")
        .and_then(|p| p.get("faucet"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let printing_colors: HashMap<String, String> = record
        .get("printing")
        .and_then(|p| p.get("colors"))
        .and_then(|v| v.as_object())
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();

    let printing_mixes: HashMap<String, Vec<(String, f64)>> = record
        .get("printing")
        .and_then(|p| p.get("mixes"))
        .and_then(|v| v.as_object())
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| {
                    let obj = v.as_object()?;
                    let list: Vec<(String, f64)> = obj
                        .iter()
                        .filter_map(|(shade, frac)| frac.as_f64().map(|f| (shade.clone(), f)))
                        .collect();
                    Some((k.clone(), list))
                })
                .collect()
        })
        .unwrap_or_default();

    let kits: HashMap<String, HashSet<String>> = record
        .get("kits")
        .and_then(|v| v.as_object())
        .map(|o| {
            o.iter()
                .map(|(k, v)| {
                    let set: HashSet<String> = v
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    (k.clone(), set)
                })
                .collect()
        })
        .unwrap_or_default();

    // Match each BOM line to stock resources
    for line in bom_lines {
        let targets = line.targets.as_deref().unwrap_or(&[]);
        for (c, cfg) in configs.iter().enumerate() {
            let present: Vec<_> = targets
                .iter()
                .filter(|t| cfg.quantities.get(&t.id).copied().unwrap_or(0.0) > 0.0)
                .collect();
            let total_w: f64 = present
                .iter()
                .map(|t| {
                    t.weight
                        .unwrap_or_else(|| cfg.quantities.get(&t.id).copied().unwrap_or(0.0))
                })
                .sum();
            if total_w <= 0.0 {
                continue;
            }
            for target in &present {
                if home.get(&target.id).copied() != Some(c) {
                    continue;
                }
                let id = &target.id;
                let pieces = cfg.quantities.get(id).copied().unwrap_or(1.0);
                let w = target.weight.unwrap_or(pieces);
                let share = w / total_w / pieces;

                let measure = line.measure.as_ref().map(|m| (m.value * share, m.unit.as_str()));

                // Filament matching (PET-GF / PETG / TPU)
                if let Some(stock_str) = line.stock.as_deref()
                    && let Some(caps) = re_filament_family().captures(stock_str)
                    && let Some((mval, munit)) = measure
                    && let Some(mass_kg) = convert_stock(mval, munit, "kg")
                {
                    let family = &caps[1];
                    let add_color = |inputs: &mut HashMap<String, Vec<MaterialStockInput>>,
                                     resources: &HashMap<String, DerivedResource>,
                                     key: String,
                                     fraction: f64,
                                     finish: Option<String>| {
                        let allow = resources
                            .get(&key)
                            .and_then(|r| r.planning.material_allowance)
                            .unwrap_or(0.0);
                        inputs.entry(id.clone()).or_default().push(MaterialStockInput {
                            resource: key,
                            quantity: Some(mass_kg * fraction * (1.0 + allow)),
                            finish,
                            mode: None,
                            estimated: true,
                        });
                    };

                    if let Some(mix) = printing_mixes.get(id)
                        && (family == "PET-GF" || family == "PETG")
                    {
                        let prefix = if family == "PETG" { "petg-" } else { "petgf-" };
                        for (shade, frac) in mix {
                            add_color(&mut inputs, &resources, format!("{prefix}{shade}"), *frac, None);
                        }
                        continue;
                    } else if family == "PET-GF" {
                        if printing_faucet.contains(id) {
                            for fin in ["black", "white"] {
                                add_color(
                                    &mut inputs,
                                    &resources,
                                    format!("petgf-{fin}"),
                                    1.0,
                                    Some(fin.to_string()),
                                );
                            }
                        } else {
                            let col = printing_colors
                                .get(id)
                                .map(|s| s.as_str())
                                .unwrap_or("black");
                            add_color(&mut inputs, &resources, format!("petgf-{col}"), 1.0, None);
                        }
                        continue;
                    } else if family == "Bambu TPU 90A" {
                        if printing_faucet.contains(id) {
                            for fin in ["black", "white"] {
                                add_color(
                                    &mut inputs,
                                    &resources,
                                    format!("tpu90a-{fin}"),
                                    1.0,
                                    Some(fin.to_string()),
                                );
                            }
                        } else {
                            add_color(&mut inputs, &resources, "tpu90a-black".to_string(), 1.0, None);
                        }
                        continue;
                    } else if family == "Bambu TPU 85A" {
                        add_color(&mut inputs, &resources, "tpu85a-black".to_string(), 1.0, None);
                        continue;
                    } else if family == "Siraya TPU 85A" {
                        add_color(&mut inputs, &resources, "siraya85a-clear".to_string(), 1.0, None);
                        continue;
                    } else {
                        let key = if stock_str.contains("translucent") {
                            "petg-clear"
                        } else {
                            "petg-black"
                        };
                        add_color(&mut inputs, &resources, key.to_string(), 1.0, None);
                        continue;
                    }
                }

                // General resource matching: ASIN/href -> explicit binding -> normalized name
                let matched_id = match_resource_id(&resources, &material_bindings, id, line);
                let key = matched_id.unwrap_or_else(|| {
                    format!(
                        "unrecorded:{}",
                        line.href.as_deref().unwrap_or(&line.name)
                    )
                });

                let res_entry = resources.entry(key.clone()).or_insert_with(|| DerivedResource {
                    id: key.clone(),
                    name: line.name.clone(),
                    unit: measure.map(|(_, u)| u.to_string()).unwrap_or_else(|| "ea".to_string()),
                    category: Some(line.category.clone()),
                    href: line.href.clone(),
                    materials: Vec::new(),
                    on_hand: None,
                    available: None,
                    incoming: 0.0,
                    reserved: 0.0,
                    estimated: false,
                    needs_count: false,
                    basis: None,
                    as_of: None,
                    note: "No usable balance for this stock is recorded".to_string(),
                    purchase_reference: None,
                    planning: ResourcePlanning::default(),
                });
                if res_entry.category.is_none() {
                    res_entry.category = Some(line.category.clone());
                }

                let mut qty = measure.and_then(|(mv, mu)| convert_stock(mv, mu, &res_entry.unit));
                let mut allowance = false;
                if qty.is_none()
                    && let Some(cnt) = line.count
                    && normal_stock_unit(&res_entry.unit) == "ea"
                {
                    qty = Some(cnt * share);
                }
                if qty.is_none()
                    && let Some(pu) = res_entry.planning.per_unit
                {
                    qty = Some(pu * share);
                    allowance = true;
                }
                if res_entry.unit == "coil cuts" && id == "HSM-0015" {
                    qty = Some(1.0);
                }
                let is_kit = kits.get(&key).is_some_and(|set| set.contains(id));
                let mode = if res_entry.planning.reusable {
                    Some("reusable".to_string())
                } else if is_kit {
                    Some("kit".to_string())
                } else {
                    None
                };

                inputs.entry(id.clone()).or_default().push(MaterialStockInput {
                    resource: key,
                    quantity: if is_kit { Some(1.0) } else { qty },
                    finish: None,
                    mode,
                    estimated: allowance || qty.is_none() || present.len() > 1,
                });
            }
        }
    }

    MaterialStockState {
        has_stock_file,
        as_of,
        opening_note,
        resources,
        inputs,
        materials,
        events_count,
    }
}

fn match_resource_id(
    resources: &HashMap<String, DerivedResource>,
    bindings: &HashMap<String, String>,
    mat_id: &str,
    line: &BomLine,
) -> Option<String> {
    let code = extract_asin(line.href.as_deref());
    let line_url = url_identity(line.href.as_deref());
    let exact: Vec<&str> = resources
        .values()
        .filter(|r| {
            if let Some(ref c) = code {
                &r.id == c || extract_asin(r.href.as_deref()).as_deref() == Some(c.as_str())
            } else {
                !line_url.is_empty() && url_identity(r.href.as_deref()) == line_url
            }
        })
        .map(|r| r.id.as_str())
        .collect();
    if exact.len() == 1 {
        return Some(exact[0].to_string());
    }
    if let Some(bound) = bindings.get(mat_id)
        && resources.contains_key(bound)
    {
        return Some(bound.clone());
    }
    let target_name = stock_name_norm(&line.name);
    let by_name: Vec<&str> = resources
        .values()
        .filter(|r| stock_name_norm(&r.name) == target_name)
        .map(|r| r.id.as_str())
        .collect();
    if by_name.len() == 1 {
        return Some(by_name[0].to_string());
    }
    None
}

/// Internal result of `plan_material` before UI enrichment.
#[derive(Debug, Clone)]
pub struct MaterialPlan {
    pub material_id: String,
    pub quantity: u32,
    pub finish: String,
    pub materials: Vec<BuildMaterialRow>,
    pub resources: Vec<BuildResourceRow>,
    pub gaps: Vec<BuildGapRow>,
    pub short_count: usize,
    pub unknown_count: usize,
    pub estimated: bool,
    pub status: String,
}

impl MaterialPlan {
    pub fn stock_summary(&self) -> &'static str {
        match self.status.as_str() {
            "short" => "Stock is short",
            "unknown" => "Stock records needed",
            "estimate" => "Materials covered · estimate",
            _ => "Materials covered",
        }
    }
}

/// Expands `id` x `quantity` through its BOM, consuming subassembly stock and sharing supply balances.
pub fn plan_material(
    catalog: &MaterialCatalog,
    stock: &MaterialStockState,
    id: &str,
    quantity: u32,
    finish: &str,
) -> Result<MaterialPlan> {
    if quantity == 0 {
        bail!("Choose a positive whole quantity");
    }
    if !catalog.contains(id) {
        bail!("Unknown material: {id}");
    }
    let mut opts = BTreeMap::new();
    opts.insert("finish".to_string(), finish.to_string());

    let mut balances: HashMap<String, f64> = HashMap::new();
    let mut estimated_mats: HashSet<String> = HashSet::new();
    for mb in stock.materials.values() {
        if let Some(ref f) = mb.finish
            && f != finish
        {
            continue;
        }
        let avail = (mb.on_hand.unwrap_or(0.0) - mb.reserved).max(0.0);
        *balances.entry(mb.material.clone()).or_insert(0.0) += avail;
        if mb.estimated {
            estimated_mats.insert(mb.material.clone());
        }
    }

    struct MatRowAgg {
        needed: f64,
        from_stock: f64,
        make: f64,
    }
    struct ResRowAgg {
        needed: f64,
        reusable: f64,
        kit: HashMap<String, f64>,
        quantity_known: bool,
        uses: BTreeSet<String>,
        estimated: bool,
    }

    let mut mat_rows: BTreeMap<String, MatRowAgg> = BTreeMap::new();
    let mut res_rows: BTreeMap<String, ResRowAgg> = BTreeMap::new();
    let mut gaps: Vec<BuildGapRow> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn need(
        catalog: &MaterialCatalog,
        stock: &MaterialStockState,
        opts: &BTreeMap<String, String>,
        finish: &str,
        mat_id: &str,
        count: f64,
        path: &mut HashSet<String>,
        balances: &mut HashMap<String, f64>,
        mat_rows: &mut BTreeMap<String, MatRowAgg>,
        res_rows: &mut BTreeMap<String, ResRowAgg>,
        gaps: &mut Vec<BuildGapRow>,
    ) {
        let row = mat_rows.entry(mat_id.to_string()).or_insert(MatRowAgg {
            needed: 0.0,
            from_stock: 0.0,
            make: 0.0,
        });
        row.needed += count;
        let avail = balances.get(mat_id).copied().unwrap_or(0.0);
        let used = count.min(avail);
        row.from_stock += used;
        balances.insert(mat_id.to_string(), avail - used);
        let remaining = count - used;
        if remaining <= EPSILON {
            return;
        }

        let mat = catalog.get(mat_id);
        if mat.is_none() || path.contains(mat_id) {
            gaps.push(BuildGapRow {
                material_id: mat_id.to_string(),
                description: mat.map(|m| m.description.clone()).unwrap_or_else(|| mat_id.to_string()),
                quantity: None,
                reason: if mat.is_some() {
                    "Assembly contents need review".to_string()
                } else {
                    "Material record missing".to_string()
                },
            });
            return;
        }
        let mat = mat.unwrap();

        let active_inputs: Vec<&MaterialStockInput> = stock
            .inputs
            .get(mat_id)
            .map(|list| {
                list.iter()
                    .filter(|i| i.finish.as_deref().is_none_or(|f| f == finish))
                    .collect()
            })
            .unwrap_or_default();
        let children = bom_items(Some(mat), opts);

        if children.is_empty() && active_inputs.is_empty() {
            gaps.push(BuildGapRow {
                material_id: mat_id.to_string(),
                description: mat.description.clone(),
                quantity: Some(remaining),
                reason: "No usable stock or manufacturing input recorded".to_string(),
            });
            return;
        }
        if mat.kind != "purchased" {
            mat_rows.get_mut(mat_id).unwrap().make += remaining;
        }

        for inp in active_inputs {
            if inp.quantity == Some(0.0) {
                continue;
            }
            let r_entry = res_rows
                .entry(inp.resource.clone())
                .or_insert_with(|| ResRowAgg {
                    needed: 0.0,
                    reusable: 0.0,
                    kit: HashMap::new(),
                    quantity_known: true,
                    uses: BTreeSet::new(),
                    estimated: false,
                });
            r_entry.uses.insert(mat_id.to_string());
            r_entry.estimated |= inp.estimated;
            if let Some(iq) = inp.quantity
                && iq.is_finite()
                && iq >= 0.0
            {
                match inp.mode.as_deref() {
                    Some("reusable") => r_entry.reusable = r_entry.reusable.max(iq),
                    Some("kit") => {
                        *r_entry.kit.entry(mat_id.to_string()).or_insert(0.0) += remaining * iq;
                    }
                    _ => r_entry.needed += remaining * iq,
                }
            } else {
                r_entry.quantity_known = false;
            }
            if !stock.resources.contains_key(&inp.resource) {
                r_entry.quantity_known = false;
            }
        }

        path.insert(mat_id.to_string());
        for child in children {
            match child.quantity {
                Some(cq) if cq.is_finite() && cq > 0.0 => {
                    need(
                        catalog,
                        stock,
                        opts,
                        finish,
                        &child.material,
                        remaining * cq,
                        path,
                        balances,
                        mat_rows,
                        res_rows,
                        gaps,
                    );
                }
                _ => {
                    gaps.push(BuildGapRow {
                        material_id: child.material.clone(),
                        description: catalog
                            .get(&child.material)
                            .map(|m| m.description.clone())
                            .unwrap_or_else(|| child.material.clone()),
                        quantity: None,
                        reason: "Required quantity is not recorded".to_string(),
                    });
                }
            }
        }
        path.remove(mat_id);
    }

    let mut path = HashSet::new();
    need(
        catalog,
        stock,
        &opts,
        finish,
        id,
        quantity as f64,
        &mut path,
        &mut balances,
        &mut mat_rows,
        &mut res_rows,
        &mut gaps,
    );

    let mut supplies: Vec<BuildResourceRow> = Vec::with_capacity(res_rows.len());
    let mut short_count = 0usize;
    let mut unknown_count = gaps.len();
    let mut any_estimated = false;

    for (res_id, agg) in res_rows {
        let res = stock.resources.get(&res_id);
        let unit = res.map(|r| r.unit.as_str()).unwrap_or("ea");
        let kit_max = agg.kit.values().copied().fold(0.0_f64, f64::max);
        let mut needed = agg.needed + kit_max + agg.reusable;
        if is_integer_unit(unit) {
            needed = (needed - EPSILON).ceil().max(0.0);
        }
        let avail = res.and_then(|r| available_stock(r.on_hand, r.reserved));
        let short = if agg.quantity_known {
            avail.map(|a| (needed - a).max(0.0))
        } else {
            None
        };
        let status = if !agg.quantity_known || avail.is_none() {
            unknown_count += 1;
            "unknown"
        } else if short.unwrap_or(0.0) > EPSILON {
            short_count += 1;
            "short"
        } else {
            "covered"
        };
        let estimated = agg.estimated || res.is_some_and(|r| r.estimated);
        any_estimated |= estimated;

        supplies.push(BuildResourceRow {
            resource_id: res_id.clone(),
            name: res
                .map(|r| r.name.clone())
                .unwrap_or_else(|| res_id.clone()),
            category: category_name(
                res.and_then(|r| r.category.as_deref())
                    .unwrap_or("supplies"),
            ),
            unit: unit.to_string(),
            needed: round_qty(needed),
            available: avail.map(round_qty),
            incoming: res.map(|r| r.incoming).unwrap_or(0.0),
            short: short.map(round_qty),
            status: status.to_string(),
            quantity_known: agg.quantity_known,
            estimated,
            uses: agg.uses.into_iter().collect(),
            note: res.map(|r| r.note.clone()).unwrap_or_default(),
            href: res.and_then(|r| r.href.clone()),
        });
    }

    let materials: Vec<BuildMaterialRow> = mat_rows
        .into_iter()
        .map(|(mid, m)| {
            if m.from_stock > EPSILON && estimated_mats.contains(&mid) {
                any_estimated = true;
            }
            let meta = catalog.get(&mid);
            BuildMaterialRow {
                material_id: mid.clone(),
                description: meta.map(|x| x.description.clone()).unwrap_or(mid),
                kind: meta
                    .map(|x| x.kind.clone())
                    .unwrap_or_else(|| "manufactured".to_string()),
                needed: round_qty(m.needed),
                from_stock: round_qty(m.from_stock),
                to_make: round_qty(m.make),
            }
        })
        .collect();

    let status = if short_count > 0 {
        "short"
    } else if unknown_count > 0 {
        "unknown"
    } else if any_estimated {
        "estimate"
    } else {
        "covered"
    };

    Ok(MaterialPlan {
        material_id: id.to_string(),
        quantity,
        finish: finish.to_string(),
        materials,
        resources: supplies,
        gaps,
        short_count,
        unknown_count,
        estimated: any_estimated,
        status: status.to_string(),
    })
}

/// Binary-searches the maximum buildable whole units of `id` from current stock.
pub fn material_capacity(
    catalog: &MaterialCatalog,
    stock: &MaterialStockState,
    id: &str,
    finish: &str,
) -> Option<u32> {
    let first = plan_material(catalog, stock, id, 1, finish).ok()?;
    if first.short_count > 0 {
        return Some(0);
    }
    if first.unknown_count > 0 {
        return None;
    }
    let mut low: u32 = 1;
    let mut high: u32 = 2;
    while high < 100_000 {
        let p = plan_material(catalog, stock, id, high, finish).ok()?;
        if p.unknown_count > 0 {
            return None;
        }
        if p.short_count > 0 {
            break;
        }
        low = high;
        high = high.saturating_mul(2);
    }
    if high >= 100_000 {
        return None;
    }
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if plan_material(catalog, stock, id, mid, finish)
            .ok()?
            .short_count
            > 0
        {
            high = mid;
        } else {
            low = mid;
        }
    }
    Some(low)
}

/// Builds a `MaterialStockSummary` for a single material item in `PartsResponse`.
pub fn material_stock_summary(
    catalog: &MaterialCatalog,
    stock: &MaterialStockState,
    mat_id: &str,
    finish: &str,
) -> Option<MaterialStockSummary> {
    // Check direct finished-goods balance first
    let fin_bal = stock
        .materials
        .get(&material_key(mat_id, Some(finish)))
        .or_else(|| stock.materials.get(mat_id));

    // Check single 1:1 purchased resource input
    let mat = catalog.get(mat_id)?;
    if mat.kind == "purchased" {
        let active: Vec<&MaterialStockInput> = stock
            .inputs
            .get(mat_id)
            .map(|l| {
                l.iter()
                    .filter(|i| i.finish.as_deref().is_none_or(|f| f == finish))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(first_in) = active.first()
            && let Some(res) = stock.resources.get(&first_in.resource)
        {
            let status = if res.available.is_none() {
                "unknown"
            } else if res.available.unwrap_or(0.0) > EPSILON {
                if res.estimated { "estimate" } else { "covered" }
            } else if res.incoming > EPSILON {
                "incoming"
            } else {
                "short"
            };
            return Some(MaterialStockSummary {
                status: status.to_string(),
                on_hand: res.on_hand,
                available: res.available,
                incoming: res.incoming,
                reserved: res.reserved,
                unit: res.unit.clone(),
                max_buildable: res.available.map(|a| a.floor() as u32),
                estimated: res.estimated,
                as_of: res.as_of.clone(),
                note: if res.note.is_empty() {
                    None
                } else {
                    Some(res.note.clone())
                },
                resource_id: Some(res.id.clone()),
            });
        }
    }

    if !stock.has_stock_file && stock.resources.is_empty() && fin_bal.is_none() {
        return None;
    }

    let plan = plan_material(catalog, stock, mat_id, 1, finish).ok()?;
    let max_buildable = material_capacity(catalog, stock, mat_id, finish);
    Some(MaterialStockSummary {
        status: plan.status,
        on_hand: fin_bal.and_then(|b| b.on_hand),
        available: fin_bal.and_then(|b| b.available),
        incoming: fin_bal.map(|b| b.incoming).unwrap_or(0.0),
        reserved: fin_bal.map(|b| b.reserved).unwrap_or(0.0),
        unit: "ea".to_string(),
        max_buildable,
        estimated: plan.estimated,
        as_of: fin_bal
            .and_then(|b| b.as_of.clone())
            .or_else(|| stock.as_of.clone()),
        note: fin_bal
            .map(|b| b.note.clone())
            .filter(|s| !s.is_empty()),
        resource_id: None,
    })
}

/// Builds a complete `BuildPlanResponse` for `plan_material`.
pub fn build_plan_response(
    catalog: &MaterialCatalog,
    stock: &MaterialStockState,
    mat_id: &str,
    quantity: u32,
    finish: &str,
    attended_minutes_per_unit: f64,
    print_hours_per_unit: f64,
    can_record_stock: bool,
) -> Result<BuildPlanResponse> {
    let plan = plan_material(catalog, stock, mat_id, quantity, finish)?;
    let max_buildable = material_capacity(catalog, stock, mat_id, finish);
    let material_name = catalog
        .get(mat_id)
        .map(|m| m.description.clone())
        .unwrap_or_else(|| mat_id.to_string());
    let summary = plan.stock_summary().to_string();
    Ok(BuildPlanResponse {
        material_id: plan.material_id,
        material_name,
        quantity: plan.quantity,
        finish: plan.finish,
        max_buildable,
        status: plan.status,
        stock_summary: summary,
        attended_minutes: ((attended_minutes_per_unit * quantity as f64) * 10.0).round() / 10.0,
        print_hours: ((print_hours_per_unit * quantity as f64) * 10.0).round() / 10.0,
        materials_required: plan.materials,
        resources_required: plan.resources,
        gaps: plan.gaps,
        can_record_stock,
    })
}

// ---------------------------------------------------------------------------
// 1D Dynamic-Programming Lot Optimizer + Batch / Unit Forecast
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PurchaseTier {
    pub minimum: u32,
    #[serde(alias = "priceCents")]
    pub price_cents: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PurchaseOption {
    #[serde(default)]
    pub label: String,
    pub quantity: f64,
    #[serde(alias = "priceCents")]
    pub price_cents: f64,
    #[serde(default)]
    pub available: Option<bool>,
    #[serde(default)]
    pub tiers: Vec<PurchaseTier>,
}

#[derive(Debug, Clone)]
pub struct PurchasePackage {
    pub count: u32,
    pub option: PurchaseOption,
    pub cost_cents: i64,
}

#[derive(Debug, Clone)]
pub struct OptimizedPurchase {
    pub required: f64,
    pub quantity: f64,
    pub remaining: f64,
    pub cost_cents: i64,
    pub packages: Vec<PurchasePackage>,
}

pub fn lot_cost(option: &PurchaseOption, lots: u32) -> f64 {
    if lots == 0 {
        return 0.0;
    }
    let mut price = option.price_cents;
    let mut tiers = option.tiers.clone();
    tiers.sort_by_key(|t| t.minimum);
    for tier in tiers {
        if lots >= tier.minimum {
            price = tier.price_cents;
        }
    }
    (lots as f64) * price
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

/// 1D DP lot optimizer matching `homesodamachine/web/contracts/purchase-lots.js::optimizePurchase`.
pub fn optimize_purchase(required: f64, options: &[PurchaseOption]) -> Result<OptimizedPurchase> {
    if !required.is_finite() || required <= 0.0 || options.is_empty() {
        bail!("Invalid purchase requirement");
    }
    for opt in options {
        if !opt.quantity.is_finite()
            || opt.quantity <= 0.0
            || !opt.price_cents.is_finite()
            || opt.price_cents <= 0.0
        {
            bail!("Invalid purchase lot");
        }
        for tier in &opt.tiers {
            if tier.minimum < 1 || !tier.price_cents.is_finite() || tier.price_cents <= 0.0 {
                bail!("Invalid purchase tier");
            }
        }
    }

    let available: Vec<&PurchaseOption> = options
        .iter()
        .filter(|o| o.available != Some(false))
        .collect();
    let candidates: Vec<&PurchaseOption> = if available.is_empty() {
        options.iter().collect()
    } else {
        available
    };

    let sizes: Vec<u64> = candidates
        .iter()
        .map(|o| (o.quantity * 1000.0).round() as u64)
        .collect();
    if sizes.contains(&0) {
        bail!("Lot below quantity precision");
    }
    let divisor = sizes.iter().copied().reduce(gcd_u64).unwrap_or(1).max(1);
    let capacities: Vec<u64> = sizes.iter().map(|&s| s / divisor).collect();
    let target = ((required * 1000.0 / (divisor as f64)) - EPSILON).ceil().max(1.0) as u64;

    let max_cap = capacities.iter().copied().max().unwrap_or(1);
    let max_tier_cap = candidates
        .iter()
        .enumerate()
        .flat_map(|(idx, o)| {
            let cap = capacities[idx];
            o.tiers.iter().map(move |t| (t.minimum as u64) * cap)
        })
        .max()
        .unwrap_or(0);
    let limit = (target + max_cap - 1).max(max_tier_cap);
    if limit > 100_000 {
        bail!("Purchase range too large ({limit})");
    }

    let mut states: HashMap<u64, (f64, Vec<u32>)> = HashMap::new();
    states.insert(0, (0.0, Vec::new()));

    for (idx, opt) in candidates.iter().enumerate() {
        let cap = capacities[idx];
        let min_tier = opt.tiers.iter().map(|t| t.minimum).max().unwrap_or(0);
        let max_lots = (((target as f64) / (cap as f64)).ceil() as u32).max(min_tier);
        let mut next: HashMap<u64, (f64, Vec<u32>)> = HashMap::new();
        for (qty, (cur_cost, cur_lots)) in &states {
            for lots in 0..=max_lots {
                let covered = qty + (lots as u64) * cap;
                if covered > limit {
                    break;
                }
                let cost = cur_cost + lot_cost(opt, lots);
                let replace = match next.get(&covered) {
                    None => true,
                    Some((prev_cost, _)) => cost < *prev_cost,
                };
                if replace {
                    let mut new_lots = cur_lots.clone();
                    new_lots.push(lots);
                    next.insert(covered, (cost, new_lots));
                }
            }
        }
        states = next;
    }

    let mut best: Option<(u64, f64, Vec<u32>)> = None;
    for (qty, (cost, lots)) in states {
        if qty < target {
            continue;
        }
        let better = match &best {
            None => true,
            Some((bq, bc, _)) => {
                cost < *bc - EPSILON || ((cost - *bc).abs() < EPSILON && qty < *bq)
            }
        };
        if better {
            best = Some((qty, cost, lots));
        }
    }

    let (best_qty, best_cost, best_lots) =
        best.ok_or_else(|| anyhow!("No purchase plan covers requirement"))?;
    let quantity = (best_qty as f64) * (divisor as f64) / 1000.0;
    let packages: Vec<PurchasePackage> = candidates
        .iter()
        .enumerate()
        .filter_map(|(i, opt)| {
            let count = *best_lots.get(i)?;
            if count == 0 {
                return None;
            }
            Some(PurchasePackage {
                count,
                option: (*opt).clone(),
                cost_cents: lot_cost(opt, count).round() as i64,
            })
        })
        .collect();

    Ok(OptimizedPurchase {
        required,
        quantity,
        remaining: (quantity - required).max(0.0),
        cost_cents: best_cost.round() as i64,
        packages,
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct SupplierOfferItem {
    pub id: String,
    #[serde(default)]
    pub stock: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub supplier: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, alias = "sourceUrl")]
    pub source_url: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub options: Vec<PurchaseOption>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchForecastFile {
    #[serde(default, alias = "checkedAt")]
    pub checked_at: Option<String>,
    #[serde(default, alias = "taxRate")]
    pub tax_rate: f64,
    #[serde(default)]
    pub items: Vec<SupplierOfferItem>,
}

pub fn read_batch_forecast_file(ledger_dir: &Path) -> Option<BatchForecastFile> {
    let text = fs::read_to_string(ledger_dir.join("batch-forecast.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Projects cumulative coverage across Units 1..=horizon and computes shortages for `horizon`.
pub fn project_production_forecast(
    catalog: &MaterialCatalog,
    stock: &MaterialStockState,
    offers: Option<&BatchForecastFile>,
    finish: &str,
    horizon: u32,
) -> (Vec<UnitForecastPoint>, Vec<ShortageRow>) {
    let Some(root_id) = catalog.root_id() else {
        return (Vec::new(), Vec::new());
    };
    let horizon = horizon.clamp(1, 20);
    let max_unit = horizon.max(10);

    // Build supplier quote lookup keyed by stock resource id
    let mut quotes: HashMap<String, SupplierOfferItem> = HashMap::new();
    if let Some(bf) = offers {
        for item in &bf.items {
            let mut q = item.clone();
            if q.status.as_deref() == Some("unconfirmed") {
                for opt in &mut q.options {
                    opt.available = Some(false);
                }
            }
            let key = if q.stock.is_empty() {
                q.id.clone()
            } else {
                q.stock.clone()
            };
            quotes.insert(key, q);
        }
    }

    struct ForecastRow {
        id: String,
        name: String,
        category: String,
        supplier: String,
        unit: String,
        available: Option<f64>,
        incoming: f64,
        estimated: bool,
        quantity_known: bool,
        is_material_gap: bool,
        needs: Vec<f64>,
        active: Vec<bool>,
        uses: BTreeSet<String>,
        note: String,
        href: Option<String>,
        options: Vec<PurchaseOption>,
    }

    let mut rows: BTreeMap<String, ForecastRow> = BTreeMap::new();

    for u in 1..=max_unit {
        let Ok(plan) = plan_material(catalog, stock, root_id, u, finish) else {
            break;
        };
        let uidx = u as usize;
        for r in plan.resources {
            let quote = quotes.get(&r.resource_id);
            let entry = rows
                .entry(r.resource_id.clone())
                .or_insert_with(|| ForecastRow {
                    id: r.resource_id.clone(),
                    name: r.name.clone(),
                    category: r.category.clone(),
                    supplier: quote.map(|q| q.supplier.clone()).unwrap_or_default(),
                    unit: r.unit.clone(),
                    available: r.available,
                    incoming: r.incoming,
                    estimated: r.estimated,
                    quantity_known: true,
                    is_material_gap: false,
                    needs: vec![0.0; (max_unit + 1) as usize],
                    active: vec![false; (max_unit + 1) as usize],
                    uses: BTreeSet::new(),
                    note: r.note.clone(),
                    href: quote
                        .and_then(|q| q.source_url.clone())
                        .or_else(|| r.href.clone()),
                    options: quote.map(|q| q.options.clone()).unwrap_or_default(),
                });
            entry.needs[uidx] = r.needed;
            entry.active[uidx] = true;
            entry.quantity_known &= r.quantity_known;
            for use_id in r.uses {
                entry.uses.insert(use_id);
            }
        }
        for g in plan.gaps {
            let gid = format!("material:{}", g.material_id);
            let entry = rows.entry(gid.clone()).or_insert_with(|| ForecastRow {
                id: gid,
                name: g.description.clone(),
                category: "Manufacturing input needed".to_string(),
                supplier: String::new(),
                unit: "ea".to_string(),
                available: None,
                incoming: 0.0,
                estimated: false,
                quantity_known: false,
                is_material_gap: true,
                needs: vec![0.0; (horizon + 1) as usize],
                active: vec![false; (horizon + 1) as usize],
                uses: BTreeSet::from([g.material_id.clone()]),
                note: g.reason.clone(),
                href: None,
                options: Vec::new(),
            });
            entry.needs[uidx] += g.quantity.unwrap_or(1.0);
            entry.active[uidx] = true;
        }
    }

    let mut units_out = Vec::with_capacity(max_unit as usize);
    let mut horizon_shortages: Vec<ShortageRow> = Vec::new();

    for u in 1..=max_unit {
        let uidx = u as usize;
        let mut counts = UnitForecastCounts {
            stock: 0,
            estimate: 0,
            incoming: 0,
            planned: 0,
            short: 0,
            unknown: 0,
        };
        let mut extra_cents: i64 = 0;
        let mut unquoted = 0usize;
        let mut unavailable = 0usize;

        for row in rows.values() {
            let needed = row.needs[uidx];
            let on_hand = row.available.unwrap_or(0.0).max(0.0);
            let incoming = row.incoming;

            if needed <= EPSILON && (row.quantity_known || !row.active[uidx]) {
                continue;
            }
            let status = if !row.quantity_known {
                "unknown"
            } else if on_hand + EPSILON >= needed {
                if row.estimated { "estimate" } else { "stock" }
            } else if on_hand + incoming + EPSILON >= needed {
                "incoming"
            } else if row.available.is_none() {
                "unknown"
            } else {
                "short"
            };

            match status {
                "stock" => counts.stock += 1,
                "estimate" => counts.estimate += 1,
                "incoming" => counts.incoming += 1,
                "short" => counts.short += 1,
                _ => counts.unknown += 1,
            }

            let shortfall = if row.quantity_known {
                Some((needed - on_hand - incoming).max(0.0))
            } else {
                None
            };

            let opt_plan = if let Some(sf) = shortfall
                && sf > EPSILON
                && !row.options.is_empty()
            {
                optimize_purchase(sf, &row.options).ok()
            } else {
                None
            };

            if let Some(ref plan) = opt_plan {
                extra_cents += plan.cost_cents;
                if plan.packages.iter().any(|p| p.option.available == Some(false)) {
                    unavailable += 1;
                }
            } else if !matches!(status, "stock" | "estimate" | "incoming") && !row.is_material_gap
            {
                unquoted += 1;
            }

            if u == horizon && matches!(status, "short" | "unknown" | "incoming") {
                let packages: Vec<PurchasePackChoice> = opt_plan
                    .as_ref()
                    .map(|p| {
                        p.packages
                            .iter()
                            .map(|pk| PurchasePackChoice {
                                count: pk.count,
                                label: pk.option.label.clone(),
                                quantity: pk.option.quantity,
                                cost_usd: (pk.cost_cents as f64) / 100.0,
                                available: pk.option.available != Some(false),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                horizon_shortages.push(ShortageRow {
                    resource_id: row.id.clone(),
                    name: row.name.clone(),
                    category: row.category.clone(),
                    supplier: row.supplier.clone(),
                    unit: row.unit.clone(),
                    status: status.to_string(),
                    needed: round_qty(needed),
                    available: row.available.map(round_qty),
                    incoming: round_qty(incoming),
                    shortfall: shortfall.map(round_qty),
                    estimated_cost_usd: opt_plan.as_ref().map(|p| (p.cost_cents as f64) / 100.0),
                    packages,
                    uses: row.uses.iter().cloned().collect(),
                    note: row.note.clone(),
                    href: row.href.clone(),
                });
            }
        }

        let total_lines =
            counts.stock + counts.estimate + counts.incoming + counts.planned + counts.short + counts.unknown;
        let ready = counts.short == 0
            && counts.unknown == 0
            && counts.incoming == 0
            && counts.planned == 0
            && counts.estimate == 0;
        let covered = counts.short == 0 && counts.unknown == 0;
        let extra_usd = (extra_cents as f64) / 100.0;

        units_out.push(UnitForecastPoint {
            unit: u,
            counts,
            total_lines,
            extra_parts_usd: extra_usd,
            baseline_parts_usd: extra_usd,
            unquoted,
            unavailable,
            ready,
            covered,
        });
    }

    horizon_shortages.sort_by(|a, b| {
        b.estimated_cost_usd
            .unwrap_or(-1.0)
            .partial_cmp(&a.estimated_cost_usd.unwrap_or(-1.0))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });

    (units_out, horizon_shortages)
}

// ---------------------------------------------------------------------------
// Atomic Lockfile Stock Event Recording
// ---------------------------------------------------------------------------

struct LockFileGuard {
    path: PathBuf,
}

impl Drop for LockFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn acquire_lock(lock_path: &Path) -> Result<LockFileGuard> {
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent)?;
    }
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)
    {
        Ok(mut f) => {
            let _ = write!(f, "{{\"pid\":{}}}", std::process::id());
            let _ = f.sync_all();
            Ok(LockFileGuard {
                path: lock_path.to_path_buf(),
            })
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            // Treat lock older than 30 seconds as stale/abandoned
            let stale = fs::metadata(lock_path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age > Duration::from_secs(30));
            if !stale {
                bail!("Stock is being recorded by another process; retry in a moment");
            }
            let _ = fs::remove_file(lock_path);
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(lock_path)
                .context("acquiring stock.json.lock after stale cleanup")?;
            let _ = write!(f, "{{\"pid\":{}}}", std::process::id());
            let _ = f.sync_all();
            Ok(LockFileGuard {
                path: lock_path.to_path_buf(),
            })
        }
        Err(err) => Err(err).context("creating stock.json.lock"),
    }
}

fn canonical_resource_for_material(
    catalog: &MaterialCatalog,
    stock: &MaterialStockState,
    mat_id: &str,
    finish: Option<&str>,
) -> Option<String> {
    let mat = catalog.get(mat_id)?;
    if mat.kind != "purchased" {
        return None;
    }
    let active: Vec<&MaterialStockInput> = stock
        .inputs
        .get(mat_id)?
        .iter()
        .filter(|i| i.finish.as_deref().is_none_or(|f| finish.is_none_or(|want| f == want)))
        .collect();
    if active.is_empty() {
        return None;
    }
    let mut keys = HashSet::new();
    let mut sum = 0.0;
    for inp in &active {
        if inp.mode.as_deref() == Some("kit") {
            return None;
        }
        let q = inp.quantity?;
        keys.insert(inp.resource.as_str());
        sum += q;
    }
    if keys.len() == 1 && (sum - 1.0).abs() < EPSILON {
        Some(active[0].resource.clone())
    } else {
        None
    }
}

/// Atomically records a `receipt`, `count`, or `completion` event into `<ledger_dir>/stock.json`.
/// Creates a clean schema-3 `stock.json` on first event for generic hardware folders.
pub fn record_stock_event(
    ledger_dir: &Path,
    catalog: &MaterialCatalog,
    bom_lines: &[BomLine],
    input: &StockEventInput,
) -> Result<StockEventResult> {
    let stock_path = ledger_dir.join("stock.json");
    let lock_path = ledger_dir.join("stock.json.lock");
    let _lock = acquire_lock(&lock_path)?;

    let mut record: serde_json::Value = if stock_path.is_file() {
        let text = fs::read_to_string(&stock_path)
            .with_context(|| format!("reading {}", stock_path.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("parsing {}", stock_path.display()))?
    } else {
        serde_json::json!({
            "schema": 3,
            "opening": {
                "asOf": utc_now_iso()[..10].to_string(),
                "note": "Initialized by BOMCAD stock ledger."
            },
            "printing": { "faucet": [], "colors": {}, "mixes": {} },
            "kits": {},
            "resources": [],
            "events": []
        })
    };

    let current_stock = read_material_stock(ledger_dir, catalog, bom_lines);
    let event_id = input
        .id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(generate_uuid);
    if event_id.len() > 200 {
        bail!("Invalid record identity (too long)");
    }

    let kind = input.kind.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "receipt" | "count" | "completion") {
        bail!("Choose completion, receipt, or count");
    }

    let existing = record
        .get("events")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|e| e.get("id").and_then(|x| x.as_str()) == Some(event_id.as_str()))
        })
        .cloned();

    let occurred_at = input
        .occurred_at
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            existing
                .as_ref()
                .and_then(|e| e.get("occurredAt"))
                .and_then(|v| v.as_str())
                .map(String::from)
        })
        .unwrap_or_else(utc_now_iso);

    let mut event_obj = serde_json::Map::new();
    event_obj.insert("id".to_string(), serde_json::json!(event_id));
    event_obj.insert("kind".to_string(), serde_json::json!(kind));
    event_obj.insert("occurredAt".to_string(), serde_json::json!(occurred_at));
    event_obj.insert(
        "note".to_string(),
        serde_json::json!(input.note.clone().unwrap_or_default()),
    );
    event_obj.insert(
        "sources".to_string(),
        serde_json::json!(input.sources.clone().unwrap_or_default()),
    );

    let mut referenced_resources: Vec<String> = Vec::new();
    let summary: String;

    match kind.as_str() {
        "receipt" | "count" => {
            let qty = input
                .quantity
                .ok_or_else(|| anyhow!("Enter a valid stock quantity"))?;
            if !qty.is_finite() || (kind == "count" && qty < 0.0) || (kind == "receipt" && qty <= 0.0)
            {
                bail!("Enter a valid stock quantity");
            }
            if let Some(ref res_id) = input.resource
                && !res_id.is_empty()
            {
                event_obj.insert("resource".to_string(), serde_json::json!(res_id));
                referenced_resources.push(res_id.clone());
                summary = format!("{kind} {qty} of resource {res_id}");
            } else if let Some(ref mat_id) = input.material
                && !mat_id.is_empty()
            {
                if !catalog.contains(mat_id) {
                    bail!("Unknown material: {mat_id}");
                }
                if let Some(res_id) = canonical_resource_for_material(
                    catalog,
                    &current_stock,
                    mat_id,
                    input.finish.as_deref(),
                ) {
                    event_obj.insert("resource".to_string(), serde_json::json!(res_id));
                    referenced_resources.push(res_id.clone());
                    summary = format!("{kind} {qty} of {mat_id} (resource {res_id})");
                } else {
                    event_obj.insert("material".to_string(), serde_json::json!(mat_id));
                    if let Some(ref fin) = input.finish
                        && !fin.is_empty()
                    {
                        event_obj.insert("finish".to_string(), serde_json::json!(fin));
                    }
                    summary = format!("{kind} {qty} of {mat_id}");
                }
            } else {
                bail!("Choose a recorded stock resource or material");
            }
            event_obj.insert("quantity".to_string(), serde_json::json!(qty));
            if let Some(inc) = input.incoming {
                if !inc.is_finite() || inc < 0.0 {
                    bail!("Incoming stock quantity must be nonnegative");
                }
                event_obj.insert("incoming".to_string(), serde_json::json!(inc));
            }
            if let Some(res) = input.reserved {
                if !res.is_finite() || res < 0.0 {
                    bail!("Reserved stock quantity must be nonnegative");
                }
                event_obj.insert("reserved".to_string(), serde_json::json!(res));
            }
            event_obj.insert(
                "estimated".to_string(),
                serde_json::json!(input.estimated.unwrap_or(false)),
            );
        }
        "completion" => {
            let out = input
                .output
                .as_ref()
                .ok_or_else(|| anyhow!("Completion requires an output material and quantity"))?;
            if out.quantity < 1 || !catalog.contains(&out.material) {
                bail!("Choose a material and a positive whole output quantity");
            }
            if catalog
                .get(&out.material)
                .is_some_and(|m| m.kind == "purchased")
            {
                bail!("Record a receipt or count for a purchased part");
            }
            let inputs_vec = input
                .inputs
                .as_ref()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| anyhow!("Record the actual inputs used"))?;

            let mut out_obj = serde_json::Map::new();
            out_obj.insert("material".to_string(), serde_json::json!(out.material));
            out_obj.insert("quantity".to_string(), serde_json::json!(out.quantity));
            if let Some(ref fin) = out.finish
                && !fin.is_empty()
            {
                out_obj.insert("finish".to_string(), serde_json::json!(fin));
            }
            event_obj.insert("output".to_string(), serde_json::Value::Object(out_obj));

            let mut norm_inputs = Vec::with_capacity(inputs_vec.len());
            for inp in inputs_vec {
                if !inp.quantity.is_finite() || inp.quantity <= 0.0 {
                    bail!("Enter a positive quantity for every completion input");
                }
                let mut iobj = serde_json::Map::new();
                if let Some(ref res_id) = inp.resource
                    && !res_id.is_empty()
                {
                    if current_stock
                        .resources
                        .get(res_id)
                        .is_some_and(|r| r.planning.reusable)
                    {
                        bail!("Reusable equipment stays in stock and is not consumed");
                    }
                    let res_unit = current_stock
                        .resources
                        .get(res_id)
                        .map(|r| r.unit.clone())
                        .unwrap_or_else(|| inp.unit.clone().unwrap_or_else(|| "ea".to_string()));
                    let converted = inp
                        .unit
                        .as_deref()
                        .and_then(|u| convert_stock(inp.quantity, u, &res_unit))
                        .unwrap_or(inp.quantity);
                    iobj.insert("resource".to_string(), serde_json::json!(res_id));
                    iobj.insert("quantity".to_string(), serde_json::json!(converted));
                    iobj.insert("unit".to_string(), serde_json::json!(res_unit));
                    referenced_resources.push(res_id.clone());
                } else if let Some(ref mat_id) = inp.material
                    && !mat_id.is_empty()
                {
                    if mat_id == &out.material {
                        bail!("A completion cannot consume its own output");
                    }
                    if !catalog.contains(mat_id) {
                        bail!("Unknown input material: {mat_id}");
                    }
                    if let Some(res_id) = canonical_resource_for_material(
                        catalog,
                        &current_stock,
                        mat_id,
                        inp.finish.as_deref(),
                    ) {
                        let res_unit = current_stock
                            .resources
                            .get(&res_id)
                            .map(|r| r.unit.clone())
                            .unwrap_or_else(|| inp.unit.clone().unwrap_or_else(|| "ea".to_string()));
                        let converted = inp
                            .unit
                            .as_deref()
                            .and_then(|u| convert_stock(inp.quantity, u, &res_unit))
                            .unwrap_or(inp.quantity);
                        iobj.insert("resource".to_string(), serde_json::json!(res_id));
                        iobj.insert("quantity".to_string(), serde_json::json!(converted));
                        iobj.insert("unit".to_string(), serde_json::json!(res_unit));
                        referenced_resources.push(res_id);
                    } else {
                        iobj.insert("material".to_string(), serde_json::json!(mat_id));
                        if let Some(ref fin) = inp.finish
                            && !fin.is_empty()
                        {
                            iobj.insert("finish".to_string(), serde_json::json!(fin));
                        }
                        iobj.insert("quantity".to_string(), serde_json::json!(inp.quantity));
                        iobj.insert(
                            "unit".to_string(),
                            serde_json::json!(inp.unit.clone().unwrap_or_else(|| "ea".to_string())),
                        );
                    }
                } else {
                    bail!("Every completion input must name a resource or material");
                }
                if inp.estimated {
                    iobj.insert("estimated".to_string(), serde_json::json!(true));
                }
                norm_inputs.push(serde_json::Value::Object(iobj));
            }
            event_obj.insert("inputs".to_string(), serde_json::Value::Array(norm_inputs));
            if let Some(mins) = input.attended_minutes {
                if !mins.is_finite() || mins < 0.0 {
                    bail!("Hands-on minutes must be nonnegative");
                }
                event_obj.insert("attendedMinutes".to_string(), serde_json::json!(mins));
            } else {
                event_obj.insert("attendedMinutes".to_string(), serde_json::Value::Null);
            }
            summary = format!("completed {}x {}", out.quantity, out.material);
        }
        _ => unreachable!(),
    }

    // Duplicate idempotency check
    if let Some(prior) = existing {
        let mut prior_cmp = prior.clone();
        if let Some(obj) = prior_cmp.as_object_mut() {
            obj.remove("recordedAt");
        }
        if prior_cmp != serde_json::Value::Object(event_obj.clone()) {
            bail!("This record identity already belongs to different work");
        }
        let rec_at = prior
            .get("recordedAt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        return Ok(StockEventResult {
            event_id,
            kind,
            duplicate: true,
            recorded_at: rec_at,
            stock_path: stock_path.to_string_lossy().to_string(),
            summary,
        });
    }

    // Ensure every referenced resource exists in `record.resources`
    if let Some(res_arr) = record.get_mut("resources").and_then(|v| v.as_array_mut()) {
        for rid in referenced_resources {
            let exists = res_arr
                .iter()
                .any(|r| r.get("id").and_then(|v| v.as_str()) == Some(rid.as_str()));
            if !exists {
                if let Some(known) = current_stock.resources.get(&rid) {
                    res_arr.push(serde_json::json!({
                        "id": known.id,
                        "name": known.name,
                        "unit": known.unit,
                        "onHand": known.on_hand,
                        "incoming": known.incoming,
                        "reserved": known.reserved,
                        "estimated": known.estimated,
                        "note": known.note,
                    }));
                } else {
                    res_arr.push(serde_json::json!({
                        "id": rid,
                        "name": rid,
                        "unit": "ea",
                        "onHand": 0,
                        "incoming": 0,
                        "reserved": 0,
                        "estimated": false,
                    }));
                }
            }
        }
    }

    let recorded_at = utc_now_iso();
    event_obj.insert("recordedAt".to_string(), serde_json::json!(recorded_at));
    let event_val = serde_json::Value::Object(event_obj);

    if record.get("events").is_none() {
        record["events"] = serde_json::json!([]);
    }
    record
        .get_mut("events")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| anyhow!("stock.json events field is not an array"))?
        .push(event_val);

    // Verify replay integrity before writing
    let purchases = read_purchases_index(ledger_dir);
    let _verified = project_stock(&record, purchases.as_ref());

    // Atomic write: temp file -> sync_all -> rename
    let tmp_path = ledger_dir.join(format!("stock.json.{}.tmp", generate_uuid()));
    let json_bytes = format!("{}\n", serde_json::to_string_pretty(&record)?);
    let write_res = (|| -> Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(json_bytes.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e).context("writing temporary stock.json");
    }
    if let Err(e) = fs::rename(&tmp_path, &stock_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e).context("atomically renaming stock.json");
    }

    Ok(StockEventResult {
        event_id,
        kind,
        duplicate: false,
        recorded_at,
        stock_path: stock_path.to_string_lossy().to_string(),
        summary,
    })
}

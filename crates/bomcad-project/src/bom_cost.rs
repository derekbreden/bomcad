use crate::materials::{MaterialCatalog, bom_items, material_configurations};
use crate::types::{
    CostCategory, CostCategoryPart, InvestmentRow, LaborCategory, LaborOpRow, LaborRunSpec,
    MachineProcessRow, MaterialCostElement, MaterialCostSummary, PartRollupRow,
};
use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

pub const DEFAULT_SALE_PRICE_USD: f64 = 4495.0;
pub const DEFAULT_INVESTMENT_SCENARIO_USD: f64 = 80_000.0;

pub fn category_name(tag: &str) -> String {
    match tag {
        "sensors" => "Sensors".to_string(),
        "wiring" => "Wires & wire connectors".to_string(),
        "plumbing" => "Tubes, connectors, adapters & safety".to_string(),
        "solenoid-valves" => "Solenoid valves".to_string(),
        "pumps" => "Pumps".to_string(),
        "electronics" => "Electronics".to_string(),
        "printed" => "FDM printed parts".to_string(),
        "cut-parts" => "SendCutSend cut parts".to_string(),
        "pipes" => "Pipes".to_string(),
        "refrigeration" => "Refrigeration".to_string(),
        "water-filter" => "Water filter".to_string(),
        "insulation" => "Insulation & foam".to_string(),
        "faucet" => "Faucet".to_string(),
        "fasteners" => "Fasteners".to_string(),
        "consumables" => "Fab consumables".to_string(),
        "funnel-casting" => "Funnel casting".to_string(),
        "ac-mains" => "AC-mains hardware".to_string(),
        "carbonation" => "Carbonation (sparge stone)".to_string(),
        "cable-mgmt" => "Cable management".to_string(),
        "vent-filter" => "Vent filter".to_string(),
        "welding" => "Welding filler".to_string(),
        "cold-kit" => "Cold kit".to_string(),
        "documentation" => "Printed documentation".to_string(),
        "supplies" => "Other supplies".to_string(),
        other => other
            .split('-')
            .map(|w| {
                let mut ch = w.chars();
                match ch.next() {
                    None => String::new(),
                    Some(c) => format!("{}{}", c.to_uppercase(), ch.as_str()),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn re_comment() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<!--.*?-->").unwrap())
}

fn re_md_link() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap())
}

fn re_backtick() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`([^`]*)`").unwrap())
}

fn re_bold() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\*\*([^*]*)\*\*").unwrap())
}

fn re_strike() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"~~([^~]*)~~").unwrap())
}

fn re_ws() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

fn re_pack_paren() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\s*\([^()]*\b(?:pk|pack|pcs?|ct|sets?|pieces?|count|bag)\b[^()]*\)")
            .unwrap()
    })
}

fn re_pack_comma() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i),\s*\d+\s*(?:pc|pcs|pk|pack)\b").unwrap())
}

fn re_category() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<!--@([a-z][a-z-]*)-->").unwrap())
}

fn re_parts_block() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<!--parts\s+(.*?)-->").unwrap())
}

fn re_part_target() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b([A-Z]{2,6}-\d{3,})(?::(\d+(?:\.\d+)?))?").unwrap())
}

fn re_money() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\$\s?([0-9][0-9,]*(?:\.[0-9]+)?)").unwrap())
}

fn re_http_href() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\]\((https?:[^)\s]+)\)").unwrap())
}

fn re_stock_colors() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s*\([^)]*[×,][^)]*\)").unwrap())
}

fn re_section_heading() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^## (\d+)\.\s*(.+?)\s*$").unwrap())
}

fn re_count_disqual() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)[/]|\b(?:ft|kg|g|m|in|inches|mL|oz|roll|pair|set|sets|collars?|columns?)\b")
            .unwrap()
    })
}

fn re_count_disqual_rollup() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)[/]|\b(?:ft|kg|g|m|mL|oz|roll|pair)\b").unwrap())
}

fn re_count_num() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^~?\s*(\d+(?:\.\d+)?)\b").unwrap())
}

fn re_count_num_rollup() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*\[?~?\s*(\d+(?:\.\d+)?)\b").unwrap())
}

fn re_measure() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^~?\s*([0-9]+(?:\.[0-9]+)?)\s*(ft|m|mm|in|inches|g|kg|mL)\b").unwrap())
}

fn re_run() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^([0-9][0-9 hms]*?) setup an? ([a-z][a-z-]*)(?: of ([0-9]+))? · ([0-9][0-9 hms]*?) an? ([a-z][a-z -]*?) · ([0-9]+) an? machine$").unwrap()
    })
}

fn re_run_dur() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:([0-9]+) h)? ?(?:([0-9]+) m)? ?(?:([0-9]+) s)?$").unwrap())
}

fn re_plain_num() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([0-9][0-9,]*(?:\.[0-9]+)?)").unwrap())
}

fn re_asin() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\bB0[A-Z0-9]{8}\b").unwrap())
}

fn re_purchase_id() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<!--purchase:(pur-[A-Za-z0-9_-]+)-->").unwrap())
}

/// Strips markdown comments, `[value](MARKER)` links, bold, backticks, strikethrough, and collapses spaces.
pub fn plain_markdown(text: &str) -> String {
    let s = re_comment().replace_all(text, "");
    let s = re_md_link().replace_all(&s, "$1");
    let s = re_backtick().replace_all(&s, "$1");
    let s = re_bold().replace_all(&s, "$1");
    let s = re_strike().replace_all(&s, "$1");
    re_ws().replace_all(&s, " ").trim().to_string()
}

/// Drops purchase pack sizes from display names while keeping ASINs, part numbers, and dimensions.
pub fn strip_pack(name: &str) -> String {
    let s = re_pack_paren().replace_all(name, "");
    let s = re_pack_comma().replace_all(&s, "");
    let s = re_ws().replace_all(&s, " ");
    s.trim().trim_end_matches(',').trim().to_string()
}

pub fn cells_of(row: &str) -> Vec<String> {
    let trimmed = row.trim();
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    trimmed.split('|').map(|c| c.trim().to_string()).collect()
}

pub fn is_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells
            .iter()
            .all(|c| c.chars().all(|ch| ch == '-' || ch == ':' || ch.is_whitespace()))
}

pub fn parse_money(cell: &str) -> Option<f64> {
    let cleaned = re_comment().replace_all(cell, "");
    let caps = re_money().captures(&cleaned)?;
    caps[1].replace(',', "").parse::<f64>().ok()
}

#[derive(Debug, Clone)]
pub struct BomTarget {
    pub id: String,
    pub weight: Option<f64>,
}

pub fn parse_targets(text: &str) -> Option<Vec<BomTarget>> {
    let block = re_parts_block().captures(text)?;
    let body = &block[1];
    let list: Vec<BomTarget> = re_part_target()
        .captures_iter(body)
        .map(|c| BomTarget {
            id: c[1].to_string(),
            weight: c.get(2).and_then(|m| m.as_str().parse::<f64>().ok()),
        })
        .collect();
    Some(list)
}

#[derive(Debug, Clone)]
pub struct BomMeasure {
    pub value: f64,
    pub unit: String,
}

fn parse_count(cell: &str) -> Option<f64> {
    let text = plain_markdown(cell);
    if re_count_disqual().is_match(&text) {
        return None;
    }
    let caps = re_count_num().captures(&text)?;
    caps[1].parse::<f64>().ok()
}

fn parse_count_rollup(qty_cell: &str) -> Option<f64> {
    if qty_cell.is_empty() || re_count_disqual_rollup().is_match(qty_cell) {
        return None;
    }
    let caps = re_count_num_rollup().captures(qty_cell)?;
    caps[1].parse::<f64>().ok()
}

fn parse_measure(cell: &str) -> Option<BomMeasure> {
    let text = plain_markdown(cell);
    let caps = re_measure().captures(&text)?;
    let value = caps[1].parse::<f64>().ok()?;
    let unit_low = caps[2].to_ascii_lowercase();
    let unit = match unit_low.as_str() {
        "inches" => "in".to_string(),
        "ml" => "mL".to_string(),
        other => other.to_string(),
    };
    Some(BomMeasure { value, unit })
}

#[derive(Debug, Clone)]
pub struct BomLine {
    pub section: u32,
    pub section_name: String,
    pub name: String,
    pub raw_name: String,
    pub href: Option<String>,
    pub qty: String,
    pub raw_qty: String,
    pub count: Option<f64>,
    pub measure: Option<BomMeasure>,
    pub stock: Option<String>,
    pub usd: Option<f64>,
    pub category: String,
    pub targets: Option<Vec<BomTarget>>,
    /// Optional stock quantity from generic `bom.csv`.
    pub csv_stock_on_hand: Option<f64>,
}

/// Parses `bom.md` text into structured `BomLine` entries matching `homesodamachine/web/lib/bom-lines.js`.
pub fn parse_bom_md(text: &str) -> Vec<BomLine> {
    let mut lines = Vec::new();
    let mut section: Option<(u32, String)> = None;

    for raw in text.lines() {
        if raw.starts_with("## ") {
            if let Some(caps) = re_section_heading().captures(raw) {
                if let Ok(n) = caps[1].parse::<u32>() {
                    section = Some((n, caps[2].trim().to_string()));
                } else {
                    section = None;
                }
            } else {
                section = None;
            }
            continue;
        }
        let Some((sec_num, ref sec_name)) = section else {
            continue;
        };
        if !raw.starts_with('|') {
            continue;
        }
        let Some(cat_caps) = re_category().captures(raw) else {
            continue;
        };
        let category = cat_caps[1].to_string();
        let cells = cells_of(raw);
        if cells.len() < 3 || is_separator(&cells) {
            continue;
        }
        let first_low = cells[0].replace('*', "").trim().to_ascii_lowercase();
        if first_low == "part" || first_low.contains("total") {
            continue;
        }

        let printed = sec_num == 7 && cells.len() >= 5;
        let qty_cell = if printed {
            cells.get(1).map(|s| s.as_str()).unwrap_or("")
        } else {
            cells
                .len()
                .checked_sub(3)
                .and_then(|i| cells.get(i))
                .map(|s| s.as_str())
                .unwrap_or("")
        };
        let raw_name = plain_markdown(&cells[0]);
        let name = if printed {
            raw_name.clone()
        } else {
            strip_pack(&raw_name)
        };
        let href = re_http_href()
            .captures(&cells[0])
            .map(|c| c[1].to_string());
        let measure = if printed {
            plain_markdown(&cells[3])
                .parse::<f64>()
                .ok()
                .map(|value| BomMeasure {
                    value,
                    unit: "kg".to_string(),
                })
        } else {
            parse_measure(qty_cell)
        };
        let stock = if printed {
            let plain = plain_markdown(&cells[2]);
            Some(re_stock_colors().replace_all(&plain, "").trim().to_string())
        } else {
            None
        };
        let usd = cells.last().and_then(|c| parse_money(c));

        lines.push(BomLine {
            section: sec_num,
            section_name: sec_name.clone(),
            name,
            raw_name,
            href,
            qty: plain_markdown(qty_cell),
            raw_qty: qty_cell.to_string(),
            count: parse_count(qty_cell),
            measure,
            stock,
            usd,
            category,
            targets: parse_targets(raw),
            csv_stock_on_hand: None,
        });
    }

    lines
}

/// Simple RFC-4180 CSV line splitter supporting quoted fields.
fn split_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
    out
}

/// Parses a generic `bom.csv` (`part,sku,qty,unit_cost,category,stock`) into `BomLine` entries.
pub fn parse_bom_csv(text: &str) -> Vec<BomLine> {
    let mut iter = text.lines().filter(|l| !l.trim().is_empty());
    let Some(header_line) = iter.next() else {
        return Vec::new();
    };
    let headers: Vec<String> = split_csv_line(header_line)
        .into_iter()
        .map(|h| h.to_ascii_lowercase())
        .collect();
    let col = |names: &[&str]| -> Option<usize> {
        headers
            .iter()
            .position(|h| names.iter().any(|n| h == n || h.contains(n)))
    };
    let part_i = col(&["part", "name", "description"]).unwrap_or(0);
    let sku_i = col(&["sku", "id", "material", "part_number"]);
    let qty_i = col(&["qty", "quantity"]);
    let cost_i = col(&["unit_cost", "cost", "price"]);
    let cat_i = col(&["category", "group", "tag"]);
    let stock_i = col(&["stock", "on_hand", "inventory"]);

    let mut lines = Vec::new();
    for line in iter {
        let cols = split_csv_line(line);
        let name = cols.get(part_i).cloned().unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let qty = qty_i
            .and_then(|i| cols.get(i))
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1.0);
        let unit_cost = cost_i
            .and_then(|i| cols.get(i))
            .and_then(|s| s.trim_start_matches('$').replace(',', "").parse::<f64>().ok());
        let line_usd = unit_cost.map(|u| (u * qty * 100.0).round() / 100.0);
        let category = cat_i
            .and_then(|i| cols.get(i))
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase().replace(' ', "-"))
            .unwrap_or_else(|| "supplies".to_string());
        let sku = sku_i.and_then(|i| cols.get(i)).filter(|s| !s.is_empty());
        let targets = sku.map(|s| {
            vec![BomTarget {
                id: s.clone(),
                weight: None,
            }]
        });
        let csv_stock = stock_i
            .and_then(|i| cols.get(i))
            .and_then(|s| s.parse::<f64>().ok());

        lines.push(BomLine {
            section: 1,
            section_name: "Bill of Materials".to_string(),
            name: name.clone(),
            raw_name: name,
            href: None,
            qty: format!("{qty}"),
            raw_qty: format!("{qty}"),
            count: Some(qty),
            measure: None,
            stock: None,
            usd: line_usd,
            category,
            targets,
            csv_stock_on_hand: csv_stock,
        });
    }
    lines
}

/// Reads BOM lines from `ledger/bom.md`, or falls back to `bom.csv`.
pub fn read_bom_lines(project_root: &Path, hardware_dir: &Path, ledger_dir: &Path) -> Vec<BomLine> {
    let md_candidates = [
        ledger_dir.join("bom.md"),
        hardware_dir.join("bom.md"),
        project_root.join("bom.md"),
    ];
    for p in md_candidates {
        if p.is_file()
            && let Ok(text) = fs::read_to_string(&p)
        {
            let parsed = parse_bom_md(&text);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    let csv_candidates = [
        ledger_dir.join("bom.csv"),
        hardware_dir.join("bom.csv"),
        project_root.join("bom.csv"),
    ];
    for p in csv_candidates {
        if p.is_file()
            && let Ok(text) = fs::read_to_string(&p)
        {
            return parse_bom_csv(&text);
        }
    }
    Vec::new()
}

#[derive(Debug, Clone)]
pub struct CostRollup {
    pub total_usd: f64,
    pub row_count: usize,
    pub unpriced_count: usize,
    pub categories: Vec<CostCategory>,
}

/// Computes category rollup matching `homesodamachine/web/lib/cost.js::readCostRollup`.
pub fn compute_cost_rollup(lines: &[BomLine]) -> CostRollup {
    struct PartAgg {
        name: String,
        qty: f64,
        countable: bool,
        raw_qty: String,
        cost: Option<f64>,
        sections: BTreeSet<u32>,
    }
    struct CatAgg {
        tag: String,
        name: String,
        sum: f64,
        parts: HashMap<String, PartAgg>,
    }

    let mut by_tag: HashMap<String, CatAgg> = HashMap::new();
    let mut unpriced_count = 0usize;

    for line in lines {
        if line.usd.is_none() {
            unpriced_count += 1;
        }
        let cat = by_tag.entry(line.category.clone()).or_insert_with(|| CatAgg {
            tag: line.category.clone(),
            name: category_name(&line.category),
            sum: 0.0,
            parts: HashMap::new(),
        });
        cat.sum += line.usd.unwrap_or(0.0);

        let count = parse_count_rollup(&line.raw_qty);
        let p = cat
            .parts
            .entry(line.raw_name.clone())
            .or_insert_with(|| PartAgg {
                name: line.raw_name.clone(),
                qty: 0.0,
                countable: true,
                raw_qty: line.raw_qty.clone(),
                cost: Some(0.0),
                sections: BTreeSet::new(),
            });
        p.cost = match (p.cost, line.usd) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        p.sections.insert(line.section);
        match count {
            None => p.countable = false,
            Some(c) => p.qty += c,
        }
    }

    let total_usd: f64 = by_tag.values().map(|c| c.sum).sum();
    let mut categories: Vec<CostCategory> = by_tag
        .into_values()
        .map(|c| {
            let mut parts: Vec<CostCategoryPart> = c
                .parts
                .into_values()
                .map(|p| CostCategoryPart {
                    name: p.name,
                    qty: p.qty,
                    countable: p.countable,
                    raw_qty: p.raw_qty,
                    cost_usd: p.cost.map(|v| (v * 100.0).round() / 100.0),
                    sections: p.sections.into_iter().collect(),
                })
                .collect();
            parts.sort_by(|a, b| {
                b.cost_usd
                    .unwrap_or(-1.0)
                    .partial_cmp(&a.cost_usd.unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let share_pct = if total_usd > 0.0 {
                (c.sum / total_usd) * 100.0
            } else {
                0.0
            };
            CostCategory {
                tag: c.tag,
                name: c.name,
                sum_usd: (c.sum * 100.0).round() / 100.0,
                share_pct: (share_pct * 10.0).round() / 10.0,
                parts,
            }
        })
        .collect();

    categories.sort_by(|a, b| {
        b.sum_usd
            .partial_cmp(&a.sum_usd)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    CostRollup {
        total_usd: (total_usd * 100.0).round() / 100.0,
        row_count: lines.len(),
        unpriced_count,
        categories,
    }
}

/// Parses a duration string like `"15 m"`, `"30 s"`, `"1 h 10 m"` into minutes.
fn parse_run_duration(text: &str) -> Option<f64> {
    let caps = re_run_dur().captures(text.trim())?;
    if caps.get(1).is_none() && caps.get(2).is_none() && caps.get(3).is_none() {
        return None;
    }
    let h: f64 = caps
        .get(1)
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0.0);
    let m: f64 = caps
        .get(2)
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0.0);
    let s: f64 = caps
        .get(3)
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0.0);
    Some(h * 60.0 + m + s / 60.0)
}

/// Parses a `labor.md` Run cell such as `"15 m setup a plate of 30 · 30 s a float · 3 a machine"`.
pub fn parse_run(text: &str) -> Option<LaborRunSpec> {
    let clean = re_ws().replace_all(text.trim(), " ");
    let caps = re_run().captures(&clean)?;
    let setup = parse_run_duration(&caps[1])?;
    let run_kind = caps[2].to_string();
    let cap = caps.get(3).and_then(|m| m.as_str().parse::<u32>().ok());
    let each = parse_run_duration(&caps[4])?;
    let piece = caps[5].to_string();
    let per_machine: u32 = caps[6].parse().ok()?;
    if (run_kind == "batch") != cap.is_none() {
        return None;
    }
    Some(LaborRunSpec {
        setup_minutes: setup,
        run_kind,
        cap,
        each_minutes: each,
        piece,
        per_machine,
    })
}

/// Attended minutes per machine when `batch` machines are built together.
pub fn run_minutes(run: &LaborRunSpec, batch: u32) -> f64 {
    let batch_f = batch.max(1) as f64;
    let pieces = batch_f * (run.per_machine as f64);
    let runs = match run.cap {
        None => 1.0,
        Some(cap) => (pieces / (cap.max(1) as f64)).ceil(),
    };
    (((runs * run.setup_minutes + pieces * run.each_minutes) / batch_f) * 10.0 + 1e-8).round()
        / 10.0
}

#[derive(Debug, Clone)]
pub struct LaborOperation {
    pub section: u32,
    pub section_name: String,
    pub name: String,
    pub cards: String,
    pub minutes: f64,
    pub run: Option<LaborRunSpec>,
    pub targets: Option<Vec<BomTarget>>,
}

#[derive(Debug, Clone, Default)]
pub struct LaborRollup {
    pub minutes: f64,
    pub rate: f64,
    pub batch_size: Option<u32>,
    pub op_count: usize,
    pub categories: Vec<LaborCategory>,
    pub operations: Vec<LaborOperation>,
}

/// Parses `labor.md` matching `homesodamachine/web/lib/cost.js::readLaborRollup`.
pub fn parse_labor_md(text: &str) -> LaborRollup {
    let rate_re = Regex::new(r"\[\$([0-9][0-9,]*(?:\.[0-9]+)?)\]\(LABOR_RATE\)").unwrap();
    let batch_re = Regex::new(r"\[(\d+)\]\(BATCH_SIZE\)").unwrap();

    let rate = rate_re
        .captures(text)
        .and_then(|c| c[1].replace(',', "").parse::<f64>().ok())
        .unwrap_or(0.0);
    let batch_size = batch_re
        .captures(text)
        .and_then(|c| c[1].parse::<u32>().ok());

    let mut cats: Vec<LaborCategory> = Vec::new();
    let mut operations: Vec<LaborOperation> = Vec::new();
    let mut cur_idx: Option<usize> = None;
    let mut run_col: Option<usize> = None;

    for raw in text.lines() {
        if raw.starts_with("## ") {
            if let Some(caps) = re_section_heading().captures(raw)
                && let Ok(n) = caps[1].parse::<u32>()
            {
                cats.push(LaborCategory {
                    section: n,
                    name: caps[2].trim().to_string(),
                    minutes: 0.0,
                    cost_usd: 0.0,
                    ops: Vec::new(),
                });
                cur_idx = Some(cats.len() - 1);
                run_col = None;
            } else {
                cur_idx = None;
            }
            continue;
        }
        let Some(ci) = cur_idx else {
            continue;
        };
        if !raw.starts_with('|') {
            continue;
        }
        let cells = cells_of(raw);
        if cells.len() < 2 || is_separator(&cells) {
            continue;
        }
        let first = &cells[0];
        if first.eq_ignore_ascii_case("operation") {
            run_col = cells.iter().position(|c| c == "Run");
            continue;
        }
        if first.starts_with("**") {
            continue;
        }
        let last_plain = plain_markdown(cells.last().unwrap());
        let minutes = re_plain_num()
            .captures(&last_plain)
            .and_then(|c| c[1].replace(',', "").parse::<f64>().ok())
            .unwrap_or(0.0);
        let cards_raw = cells.get(1).map(|s| s.as_str()).unwrap_or("");
        let cards = if cards_raw == "—" {
            String::new()
        } else {
            plain_markdown(cards_raw)
        };
        let run = run_col
            .filter(|&rc| rc > 0 && rc < cells.len() - 1)
            .and_then(|rc| parse_run(&cells[rc]));
        let name = plain_markdown(first);
        let cost_usd = (minutes / 60.0 * rate * 100.0).round() / 100.0;

        let sec_num = cats[ci].section;
        let sec_name = cats[ci].name.clone();
        cats[ci].minutes += minutes;
        cats[ci].ops.push(LaborOpRow {
            name: name.clone(),
            cards: cards.clone(),
            minutes,
            cost_usd,
            run: run.clone(),
        });
        operations.push(LaborOperation {
            section: sec_num,
            section_name: sec_name,
            name,
            cards,
            minutes,
            run,
            targets: parse_targets(raw),
        });
    }

    cats.retain(|c| !c.ops.is_empty());
    for c in &mut cats {
        c.cost_usd = (c.minutes / 60.0 * rate * 100.0).round() / 100.0;
    }
    cats.sort_by(|a, b| {
        b.minutes
            .partial_cmp(&a.minutes)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let total_minutes: f64 = cats.iter().map(|c| c.minutes).sum();
    let op_count: usize = cats.iter().map(|c| c.ops.len()).sum();

    LaborRollup {
        minutes: total_minutes,
        rate,
        batch_size,
        op_count,
        categories: cats,
        operations,
    }
}

pub fn read_labor_rollup(ledger_dir: &Path) -> LaborRollup {
    let p = ledger_dir.join("labor.md");
    let Ok(text) = fs::read_to_string(p) else {
        return LaborRollup::default();
    };
    parse_labor_md(&text)
}

#[derive(Debug, Clone, Default)]
pub struct MachineRollup {
    pub print_hours: f64,
    pub print_wall_hours: f64,
    pub printers: u32,
    pub units_per_year: u32,
    pub turn_days: f64,
    pub processes: Vec<MachineProcessRow>,
}

fn extract_marker_f64(text: &str, name: &str) -> f64 {
    let pattern = format!(r"\[~?([0-9][0-9,]*(?:\.[0-9]+)?)[^\]]*\]\({name}\)");
    let Ok(re) = Regex::new(&pattern) else {
        return 0.0;
    };
    re.captures(text)
        .and_then(|c| c[1].replace(',', "").parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// Parses `machine-time.md` matching `homesodamachine/web/lib/cost.js::readMachineRollup`.
pub fn parse_machine_time_md(text: &str) -> MachineRollup {
    let mut section: Option<u32> = None;
    let mut processes = Vec::new();
    let marker_strip = Regex::new(r"^\[|\]\(\w+\)$").unwrap();

    for raw in text.lines() {
        if raw.starts_with("## ") {
            section = re_section_heading()
                .captures(raw)
                .and_then(|c| c[1].parse::<u32>().ok());
            continue;
        }
        let Some(sec) = section else {
            continue;
        };
        if !raw.starts_with('|') {
            continue;
        }
        let cells = cells_of(raw);
        if cells.len() < 4 || is_separator(&cells) {
            continue;
        }
        let first_low = cells[0].to_ascii_lowercase();
        if cells[0].starts_with("**") || first_low == "process" || first_low == "group" {
            continue;
        }
        let last_clean = marker_strip.replace_all(cells.last().unwrap(), "");
        let Ok(hours) = last_clean.trim().parse::<f64>() else {
            continue;
        };
        if !hours.is_finite() {
            continue;
        }
        let sec_label = match sec {
            1 => "Printing",
            2 => "Curing & baking",
            3 => "Soaking & holding",
            4 => "Running",
            _ => "",
        };
        let machine = plain_markdown(if sec == 1 { &cells[2] } else { &cells[1] });
        processes.push(MachineProcessRow {
            section: sec_label.to_string(),
            name: plain_markdown(&cells[0]),
            machine,
            hours,
        });
    }

    MachineRollup {
        print_hours: extract_marker_f64(text, "MT_H_PRINT"),
        print_wall_hours: extract_marker_f64(text, "MT_H_PRINT_WALL"),
        printers: extract_marker_f64(text, "MT_PRINTERS").round() as u32,
        units_per_year: extract_marker_f64(text, "MT_UNITS_YEAR").round() as u32,
        turn_days: extract_marker_f64(text, "MT_DAYS_TURN"),
        processes,
    }
}

pub fn read_machine_rollup(ledger_dir: &Path) -> MachineRollup {
    let p = ledger_dir.join("machine-time.md");
    let Ok(text) = fs::read_to_string(p) else {
        return MachineRollup::default();
    };
    parse_machine_time_md(&text)
}

#[derive(Debug, Clone)]
pub struct InvestmentRollup {
    pub total_usd: f64,
    pub rows: Vec<InvestmentRow>,
}

fn extract_dollar_marker(text: &str, name: &str) -> Option<f64> {
    let pattern = format!(r"\[\$([0-9][0-9,]*(?:\.[0-9]{{1,2}})?)\]\({name}\)");
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(text)?;
    let v = caps[1].replace(',', "").parse::<f64>().ok()?;
    Some((v * 100.0).round() / 100.0)
}

/// Parses investment summary markers from `purchases.md`.
pub fn parse_investment_rollup(text: &str) -> Option<InvestmentRollup> {
    let hw = extract_dollar_marker(text, "LEDGER_ACQUIRED_HW")?;
    let labor = extract_dollar_marker(text, "LEDGER_LABOR")?;
    let on_order = extract_dollar_marker(text, "LEDGER_ON_ORDER")?;
    let missing = extract_dollar_marker(text, "LEDGER_MISSING")?;
    let total = extract_dollar_marker(text, "LEDGER_GRAND_TOTAL")?;

    let rows = vec![
        InvestmentRow {
            name: "Parts, tools, equipment, supplies & infrastructure".to_string(),
            cost_usd: hw,
        },
        InvestmentRow {
            name: "Engineering services".to_string(),
            cost_usd: labor,
        },
        InvestmentRow {
            name: "Open procurement".to_string(),
            cost_usd: on_order,
        },
        InvestmentRow {
            name: "Items not received".to_string(),
            cost_usd: missing,
        },
    ];
    Some(InvestmentRollup {
        total_usd: total,
        rows,
    })
}

pub fn read_investment_rollup(ledger_dir: &Path) -> Option<InvestmentRollup> {
    let text = fs::read_to_string(ledger_dir.join("purchases.md")).ok()?;
    parse_investment_rollup(&text)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ExportedPurchase {
    pub purchase_id: String,
    #[serde(default)]
    pub fulfillment: Option<String>,
    #[serde(default)]
    pub record_role: Option<String>,
    #[serde(default)]
    pub quantity: Option<f64>,
    #[serde(default)]
    pub delivery_date: Option<serde_json::Value>,
    #[serde(default)]
    pub receipt_date: Option<serde_json::Value>,
    #[serde(default)]
    pub order_date: Option<serde_json::Value>,
    #[serde(default)]
    pub row_date: Option<serde_json::Value>,
}

impl ExportedPurchase {
    pub fn best_date(&self) -> Option<String> {
        for field in [
            &self.delivery_date,
            &self.receipt_date,
            &self.order_date,
            &self.row_date,
        ] {
            if let Some(d) = precision_date(field.as_ref()) {
                return Some(d);
            }
        }
        None
    }
}

fn precision_date(val: Option<&serde_json::Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        return Some(s.chars().take(10).collect());
    }
    if v.get("precision").and_then(|p| p.as_str()) == Some("day")
        && let Some(s) = v.get("value").and_then(|p| p.as_str())
    {
        return Some(s.to_string());
    }
    None
}

#[derive(Debug, Clone, Default)]
pub struct PurchasesIndex {
    pub by_id: HashMap<String, ExportedPurchase>,
    pub line_by_id: HashMap<String, usize>,
    pub by_asin: HashMap<String, Vec<String>>,
}

/// Reads `purchases.export.json` + scans `purchases.md` for ASIN & line-number mappings.
pub fn read_purchases_index(ledger_dir: &Path) -> Option<PurchasesIndex> {
    let export_path = ledger_dir.join("purchases.export.json");
    let export_text = fs::read_to_string(&export_path).ok()?;
    let exported: serde_json::Value = serde_json::from_str(&export_text).ok()?;
    let mut by_id = HashMap::new();
    if let Some(arr) = exported.get("purchases").and_then(|v| v.as_array()) {
        for item in arr {
            if let Ok(p) = serde_json::from_value::<ExportedPurchase>(item.clone())
                && !p.purchase_id.is_empty()
            {
                by_id.insert(p.purchase_id.clone(), p);
            }
        }
    }

    let mut line_by_id = HashMap::new();
    let mut by_asin: HashMap<String, Vec<String>> = HashMap::new();

    if let Ok(md_text) = fs::read_to_string(ledger_dir.join("purchases.md")) {
        for (idx, line) in md_text.lines().enumerate() {
            let Some(caps) = re_purchase_id().captures(line) else {
                continue;
            };
            let id = caps[1].to_string();
            line_by_id.insert(id.clone(), idx + 1);
            let cells = cells_of(line);
            if cells.len() == 8 {
                let mut seen_asin = HashSet::new();
                for m in re_asin().find_iter(&cells[1]) {
                    let asin = m.as_str().to_string();
                    if seen_asin.insert(asin.clone()) {
                        by_asin.entry(asin).or_default().push(id.clone());
                    }
                }
            }
        }
    }

    Some(PurchasesIndex {
        by_id,
        line_by_id,
        by_asin,
    })
}

/// Direct per-piece allocated cost for a single material.
#[derive(Debug, Clone, Default)]
pub struct DirectPartCost {
    pub usd: f64,
    pub minutes: f64,
    pub elements: Vec<MaterialCostElement>,
}

/// Result of allocating BOM lines and labor operations across materials.
#[derive(Debug, Clone, Default)]
pub struct AllocatedPartCosts {
    pub root: String,
    pub rate: f64,
    pub batch: Option<u32>,
    pub default_options: BTreeMap<String, String>,
    pub direct: HashMap<String, DirectPartCost>,
    pub unallocated_usd: f64,
    pub unallocated_minutes: f64,
    pub unpriced_materials: Vec<(String, String)>,
}

/// Allocates BOM line dollars and labor minutes to material numbers using exact `part-costs.js` rules.
pub fn allocate_part_costs(
    catalog: &MaterialCatalog,
    bom_lines: &[BomLine],
    labor: &LaborRollup,
) -> Result<AllocatedPartCosts> {
    let Some(root_id) = catalog.root_id() else {
        return Ok(AllocatedPartCosts::default());
    };
    let configs = material_configurations(catalog, root_id);
    if configs.is_empty() {
        return Ok(AllocatedPartCosts::default());
    }

    let mut home: HashMap<String, usize> = HashMap::new();
    for (c, config) in configs.iter().enumerate() {
        for id in config.quantities.keys() {
            home.entry(id.clone()).or_insert(c);
        }
    }

    let mut direct: HashMap<String, DirectPartCost> = HashMap::new();
    let mut unallocated_usd = 0.0;
    let mut unallocated_minutes = 0.0;
    let mut unpriced_materials = Vec::new();

    let mut add = |id: &str, elem: MaterialCostElement| {
        let entry = direct.entry(id.to_string()).or_default();
        entry.usd += elem.usd.unwrap_or(0.0);
        entry.minutes += elem.minutes.unwrap_or(0.0);
        entry.elements.push(elem);
    };

    // 1. BOM lines
    for line in bom_lines {
        let targets = line.targets.as_deref().unwrap_or(&[]);
        let Some(amount) = line.usd else {
            let mat_label = if targets.is_empty() {
                root_id.to_string()
            } else {
                targets
                    .iter()
                    .map(|t| t.id.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            unpriced_materials.push((mat_label, line.name.clone()));
            continue;
        };

        let mut placed = false;
        for (c, config) in configs.iter().enumerate() {
            let present: Vec<&BomTarget> = targets
                .iter()
                .filter(|t| {
                    catalog.contains(&t.id)
                        && config.quantities.get(&t.id).copied().unwrap_or(0.0) > 0.0
                })
                .collect();
            let sum_weight: f64 = present
                .iter()
                .map(|t| {
                    t.weight
                        .unwrap_or_else(|| config.quantities.get(&t.id).copied().unwrap_or(0.0))
                })
                .sum();
            if sum_weight <= 0.0 {
                continue;
            }
            if c == 0 {
                placed = true;
            }
            for t in present {
                if home.get(&t.id).copied() != Some(c) {
                    continue;
                }
                let pieces = config.quantities.get(&t.id).copied().unwrap_or(1.0);
                let w = t.weight.unwrap_or(pieces);
                let fraction = w / sum_weight;
                let per_piece = amount * fraction / pieces;
                let mat = catalog.get(&t.id);
                let kind = if mat.map(|m| m.kind.as_str()) == Some("purchased") {
                    "price"
                } else if line.category == "consumables"
                    || mat.map(|m| m.kind.as_str()) == Some("assembly")
                {
                    "supplies"
                } else {
                    "stock"
                };
                let label = match &line.stock {
                    Some(st) if !st.is_empty() => format!("{st} filament"),
                    _ => line.name.clone(),
                };
                let (m_val, m_unit) = match &line.measure {
                    Some(m) if m.value.is_finite() => {
                        (Some(m.value * fraction / pieces), Some(m.unit.clone()))
                    }
                    _ => (None, None),
                };
                add(
                    &t.id,
                    MaterialCostElement {
                        kind: kind.to_string(),
                        label,
                        section: Some(format!("{}. {}", line.section, line.section_name)),
                        usd: Some(per_piece),
                        minutes: None,
                        href: line.href.clone(),
                        measure_value: m_val,
                        measure_unit: m_unit,
                    },
                );
            }
        }
        if !placed {
            unallocated_usd += amount;
        }
    }

    // 2. Labor operations
    for op in &labor.operations {
        let targets = op.targets.as_deref().unwrap_or(&[]);
        let amount = op.minutes;
        let mut placed = false;
        for (c, config) in configs.iter().enumerate() {
            let present: Vec<&BomTarget> = targets
                .iter()
                .filter(|t| {
                    catalog.contains(&t.id)
                        && config.quantities.get(&t.id).copied().unwrap_or(0.0) > 0.0
                })
                .collect();
            let sum_weight: f64 = present
                .iter()
                .map(|t| {
                    t.weight
                        .unwrap_or_else(|| config.quantities.get(&t.id).copied().unwrap_or(0.0))
                })
                .sum();
            if sum_weight <= 0.0 {
                continue;
            }
            if c == 0 {
                placed = true;
            }
            for t in present {
                if home.get(&t.id).copied() != Some(c) {
                    continue;
                }
                let pieces = config.quantities.get(&t.id).copied().unwrap_or(1.0);
                let w = t.weight.unwrap_or(pieces);
                let fraction = w / sum_weight;
                let per_piece = amount * fraction / pieces;
                add(
                    &t.id,
                    MaterialCostElement {
                        kind: "labor".to_string(),
                        label: op.name.clone(),
                        section: Some(format!("{}. {}", op.section, op.section_name)),
                        usd: None,
                        minutes: Some(per_piece),
                        href: None,
                        measure_value: None,
                        measure_unit: None,
                    },
                );
            }
        }
        if !placed {
            unallocated_minutes += amount;
        }
    }

    if unallocated_usd > 0.0 {
        add(
            root_id,
            MaterialCostElement {
                kind: "unallocated".to_string(),
                label: "Unassigned BOM rows".to_string(),
                section: None,
                usd: Some(unallocated_usd),
                minutes: None,
                href: None,
                measure_value: None,
                measure_unit: None,
            },
        );
    }
    if unallocated_minutes > 0.0 {
        add(
            root_id,
            MaterialCostElement {
                kind: "unallocated".to_string(),
                label: "labor.md operations not yet on a part number".to_string(),
                section: None,
                usd: None,
                minutes: Some(unallocated_minutes),
                href: None,
                measure_value: None,
                measure_unit: None,
            },
        );
    }

    Ok(AllocatedPartCosts {
        root: root_id.to_string(),
        rate: labor.rate,
        batch: labor.batch_size,
        default_options: configs[0].options.clone(),
        direct,
        unallocated_usd,
        unallocated_minutes,
        unpriced_materials,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RollupResult {
    pub usd: f64,
    pub parts: f64,
    pub labor: f64,
    pub minutes: f64,
    pub costed: bool,
}

/// Computes per-piece rolled-up cost (parts + labor) of `id` recursively through its BOM.
pub fn rollup_cost(
    catalog: &MaterialCatalog,
    allocated: &AllocatedPartCosts,
    id: &str,
    options: &BTreeMap<String, String>,
    memo: &mut HashMap<String, RollupResult>,
) -> RollupResult {
    fn visit(
        catalog: &MaterialCatalog,
        allocated: &AllocatedPartCosts,
        id: &str,
        options: &BTreeMap<String, String>,
        memo: &mut HashMap<String, RollupResult>,
        seen: &mut HashSet<String>,
    ) -> RollupResult {
        if let Some(&hit) = memo.get(id) {
            return hit;
        }
        if !seen.insert(id.to_string()) {
            return RollupResult::default();
        }
        let own = allocated.direct.get(id);
        let mut parts = own.map(|o| o.usd).unwrap_or(0.0);
        let mut minutes = own.map(|o| o.minutes).unwrap_or(0.0);
        let mut costed = own.is_some();

        for item in bom_items(catalog.get(id), options) {
            let Some(qty) = item.quantity else {
                continue;
            };
            if !qty.is_finite() {
                continue;
            }
            let child = visit(catalog, allocated, &item.material, options, memo, seen);
            parts += qty * child.parts;
            minutes += qty * child.minutes;
            costed |= child.costed;
        }
        seen.remove(id);

        let labor = minutes * allocated.rate / 60.0;
        let result = RollupResult {
            usd: parts + labor,
            parts,
            labor,
            minutes,
            costed,
        };
        memo.insert(id.to_string(), result);
        result
    }
    let mut seen = HashSet::new();
    visit(catalog, allocated, id, options, memo, &mut seen)
}

/// Builds a `MaterialCostSummary` for a material given allocated costs and rollup memo.
pub fn material_cost_summary(
    catalog: &MaterialCatalog,
    allocated: &AllocatedPartCosts,
    id: &str,
    options: &BTreeMap<String, String>,
    memo: &mut HashMap<String, RollupResult>,
) -> Option<MaterialCostSummary> {
    let r = rollup_cost(catalog, allocated, id, options, memo);
    let own = allocated.direct.get(id);
    if !r.costed && own.is_none() {
        return None;
    }
    Some(MaterialCostSummary {
        direct_usd: own.map(|o| (o.usd * 100.0).round() / 100.0).unwrap_or(0.0),
        direct_minutes: own.map(|o| (o.minutes * 100.0).round() / 100.0).unwrap_or(0.0),
        rollup_parts_usd: (r.parts * 100.0).round() / 100.0,
        rollup_labor_usd: (r.labor * 100.0).round() / 100.0,
        rollup_minutes: (r.minutes * 100.0).round() / 100.0,
        rollup_total_usd: (r.usd * 100.0).round() / 100.0,
        costed: r.costed,
        elements: own.map(|o| o.elements.clone()).unwrap_or_default(),
    })
}

/// Builds sorted per-part rollup rows for `CostDashboard`.
pub fn build_part_rollups(
    catalog: &MaterialCatalog,
    allocated: &AllocatedPartCosts,
    options: &BTreeMap<String, String>,
) -> Vec<PartRollupRow> {
    let mut memo = HashMap::new();
    let mut rows: Vec<PartRollupRow> = catalog
        .materials
        .iter()
        .filter_map(|m| {
            let r = rollup_cost(catalog, allocated, &m.id, options, &mut memo);
            if !r.costed {
                return None;
            }
            Some(PartRollupRow {
                material_id: m.id.clone(),
                description: m.description.clone(),
                kind: m.kind.clone(),
                parts_usd: (r.parts * 100.0).round() / 100.0,
                labor_usd: (r.labor * 100.0).round() / 100.0,
                minutes: (r.minutes * 100.0).round() / 100.0,
                total_usd: (r.usd * 100.0).round() / 100.0,
                costed: r.costed,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b.total_usd
            .partial_cmp(&a.total_usd)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rows
}

/// Identifies made-to-order sourcing providers per material ID from BOM line descriptions.
pub fn extract_sourcing_providers(lines: &[BomLine]) -> HashMap<String, String> {
    let providers: [(&str, &str); 6] = [
        ("SendCutSend", "sendcutsend"),
        ("JLCPCB", "jlcpcb"),
        ("Lulu", "lulu"),
        ("OnlineMetals", "onlinemetals #12498"),
        ("CNC Shop", "cnc"),
        ("Swiss Lathe", "swiss"),
    ];
    let mut map: HashMap<String, String> = HashMap::new();
    for line in lines {
        let low = line.name.to_ascii_lowercase();
        let matched = providers
            .iter()
            .find(|(_, needle)| low.contains(*needle))
            .map(|(label, _)| *label);
        if let Some(prov) = matched {
            for target in line.targets.as_deref().unwrap_or(&[]) {
                map.entry(target.id.clone())
                    .or_insert_with(|| prov.to_string());
            }
        }
    }
    map
}

/// Computes whole-cent break-even unit counts matching `cost-recovery.js`.
pub fn compute_recovery(
    unit_cost_usd: f64,
    investment_usd: Option<f64>,
    sale_price_usd: f64,
    scenario_target_usd: f64,
) -> (f64, Option<u32>, Option<u32>) {
    let cost_cents = (unit_cost_usd * 100.0).round() as i64;
    let price_cents = (sale_price_usd * 100.0).round() as i64;
    let contribution_cents = price_cents - cost_cents;
    let contribution_usd = contribution_cents as f64 / 100.0;

    let Some(inv) = investment_usd else {
        return (contribution_usd, None, None);
    };
    if contribution_cents <= 0 {
        return (contribution_usd, None, None);
    }
    let inv_cents = (inv * 100.0).round().max(0.0) as i64;
    let target_cents = inv_cents.max((scenario_target_usd * 100.0).round() as i64);
    let low = ((inv_cents + contribution_cents - 1) / contribution_cents) as u32;
    let high = ((target_cents + contribution_cents - 1) / contribution_cents) as u32;
    (contribution_usd, Some(low), Some(high))
}

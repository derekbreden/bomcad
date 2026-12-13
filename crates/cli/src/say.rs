//! Answers as a person reads them: one line per fact, each number with its unit, the link last.
use serde_json::Value;

/// A number as replies print it: up to three decimals, no trailing zeros.
pub fn num(value: &Value) -> String {
    match value.as_f64() {
        Some(v) if (v - v.round()).abs() < 5e-4 => format!("{:.0}", v.round()).replace("-0", "0"),
        Some(v) => format!("{v:.3}").trim_end_matches('0').trim_end_matches('.').to_owned(),
        None => text(value),
    }
}

/// A point `[x, y, z]` as `x y z`.
pub fn point(value: &Value) -> String {
    match value.as_array() {
        Some(items) => items.iter().map(num).collect::<Vec<_>>().join(" "),
        None => text(value),
    }
}

/// A value as words: text as it is, numbers as [`num`] writes them, lists joined by commas.
pub fn text(value: &Value) -> String {
    match value {
        Value::Null => "none".to_owned(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => (if *b { "yes" } else { "no" }).to_owned(),
        Value::Number(_) => num(value),
        Value::Array(items) if items.iter().all(|i| i.is_number()) && !items.is_empty() => point(value),
        Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(", "),
        Value::Object(map) => map.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| format!("{k} {}", text(v))).collect::<Vec<_>>().join(" · "),
    }
}

/// Any answer as lines: each key with its value, objects indented under their key, the link last.
pub fn lines(value: &Value) -> String {
    fn walk(value: &Value, indent: usize, out: &mut String) {
        let pad = "  ".repeat(indent);
        let Some(map) = value.as_object() else {
            out.push_str(&format!("{pad}{}\n", text(value)));
            return;
        };
        for (key, v) in map {
            if key == "link" || v.is_null() || v.as_array().is_some_and(Vec::is_empty) || v.as_object().is_some_and(|m| m.is_empty()) {
                continue;
            }
            match v {
                Value::Object(_) => {
                    out.push_str(&format!("{pad}{key}:\n"));
                    walk(v, indent + 1, out);
                }
                Value::Array(items) if items.iter().any(|i| i.is_object()) => {
                    out.push_str(&format!("{pad}{key}:\n"));
                    for item in items {
                        out.push_str(&format!("{pad}  - {}\n", text(item)));
                    }
                }
                _ => out.push_str(&format!("{pad}{key}: {}\n", text(v))),
            }
        }
    }
    let mut out = String::new();
    walk(value, 0, &mut out);
    if let Some(link) = value["link"].as_str() {
        out.push_str(&format!("link: {link}\n"));
    }
    out
}

/// The link line of a picture's caption.
pub fn caption_link(result: &Value) -> Option<String> {
    result["caption"].as_str()?.lines().find(|l| l.starts_with("https://") || l.starts_with("bomcad:")).map(str::to_owned)
}

/// A tool's answer as lines.
pub fn tool(name: &str, result: &Value) -> String {
    match name {
        "reference" => {
            let text = result["text"].as_str().unwrap_or_default();
            format!("{text}{}", if text.ends_with('\n') { "" } else { "\n" })
        }
        "picture" | "compare" if result.get("out").is_some() => {
            let caption = result["caption"].as_str().unwrap_or_default();
            let mut lines = caption.lines();
            let heading = lines.next().unwrap_or_default();
            let link = caption_link(result).unwrap_or_default();
            let colours = caption.lines().find(|l| l.starts_with("Colours: ")).map(|l| format!("{l}\n")).unwrap_or_default();
            format!("{heading}\npicture: {} ({} bytes)\n{colours}link: {link}\n", result["out"].as_str().unwrap_or_default(), num(&result["bytes"]))
        }
        "print" => print(result),
        "fit" => fit(result),
        "part" => part(result),
        "bom" => bom(result),
        "pick" => pick(result),
        "compare" => compare(result),
        "link" => format!("{}{}\n", heading(result), result["link"].as_str().unwrap_or_default()),
        _ => lines(result),
    }
}

/// Where a project's checks stand, as one line: what is known, what fails, and what is not
/// measured yet.
pub fn standing(s: &Value) -> String {
    let n = |k: &str| s[k].as_u64().unwrap_or(0);
    if n("checks") == 0 {
        return "checks: none\n".to_owned();
    }
    let waiting = n("measuring") + n("not_measured");
    if n("pass") + n("fail") + n("unmeasured") == 0 {
        return format!("checks: {}, none measured yet; bomcad checks measures them\n", n("checks"));
    }
    let failing: Vec<&str> = s["failing"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let fail = if failing.is_empty() { "0 fail".to_owned() } else { format!("{} fail ({})", failing.len(), failing.join(", ")) };
    let later = if waiting > 0 { format!(", {waiting} not measured yet") } else { String::new() };
    format!("checks: {} pass, {fail}, {} unmeasured{later}; bomcad checks measures them now\n", n("pass"), n("unmeasured"))
}

/// The link an answer carries, as its last line.
pub fn link_line(result: &Value) -> String {
    result["link"].as_str().map(|l| format!("link: {l}\n")).unwrap_or_default()
}

/// A view's title and subtitle as a line, when it has them.
fn heading(result: &Value) -> String {
    match (result["title"].as_str().filter(|t| !t.is_empty()), result["subtitle"].as_str().filter(|t| !t.is_empty())) {
        (Some(t), Some(s)) => format!("{t} · {s}\n"),
        (Some(t), None) => format!("{t}\n"),
        _ => String::new(),
    }
}

/// Seconds as hours, minutes and seconds.
pub fn duration(value: &Value) -> String {
    let Some(total) = value.as_f64() else { return text(value) };
    let total = total.round() as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    match (h, m) {
        (0, 0) => format!("{s} s"),
        (0, _) => format!("{m} min {s} s"),
        _ => format!("{h} h {m} min"),
    }
}

fn print(r: &Value) -> String {
    let mut out = format!("{} · plate {} of {}\n", text(&r["file"]), num(&r["plate"]), num(&r["plates"]));
    out += &format!("time: {} ({} s) · {} layers\n", duration(&r["seconds"]), num(&r["seconds"]), num(&r["layers"]));
    for f in r["filament"].as_array().into_iter().flatten() {
        let material = f["material"].as_str().map(|m| format!(" {m}")).unwrap_or_default();
        out += &format!("filament: {} g · {} m{material}\n", num(&f["grams"]), num(&f["metres"]));
    }
    let mut made = Vec::new();
    for (key, label) in [("printer", ""), ("nozzle", "nozzle "), ("slicer", ""), ("sliced_at", "sliced ")] {
        if let Some(v) = r.get(key).filter(|v| !v.is_null()) {
            made.push(format!("{label}{}{}", text(v), if key == "nozzle" { " mm" } else { "" }));
        }
    }
    if !made.is_empty() {
        out += &format!("{}\n", made.join(" · "));
    }
    out += &match (r["stale"].as_bool(), r["slice"]["said"].as_str()) {
        (_, Some(said)) => format!("slice: {said}\n{}", r["slice"]["next"].as_str().map(|n| format!("next: {n}\n")).unwrap_or_default()),
        (Some(true), None) => "slice: older than the model\n".to_owned(),
        (Some(false), None) => "slice: of the model as it is now\n".to_owned(),
        _ => String::new(),
    };
    out + &link_line(r)
}

fn fit(r: &Value) -> String {
    let mut out = format!("{}\n", text(&r["summary"]));
    if let Some(at) = r["least"]["at"].as_array() {
        out += &format!("least clearance: {} mm, at {} on {}, {} on {}\n", num(&r["least"]["mm"]), point(&Value::Array(at.clone())), text(&r["a"]), point(&r["least"]["on_b"]), text(&r["b"]));
    }
    if r["interference_mm3"].as_f64().is_some_and(|v| v > 0.0) {
        out += &format!("they share {} mm³\n", num(&r["interference_mm3"]));
    }
    out + &link_line(r)
}

/// A part's details: each section's rows, links last.
fn part(r: &Value) -> String {
    let mut out = format!("{} · {} ({})\n", text(&r["name"]), text(&r["title"]), text(&r["kind"]));
    for section in r["sections"].as_array().into_iter().flatten() {
        out += &format!("{}:\n", text(&section["title"]));
        for row in section["rows"].as_array().into_iter().flatten() {
            match row.get("links").and_then(Value::as_array) {
                Some(links) if links.len() > 1 => {
                    out += &format!("  {}:\n", text(&row["label"]));
                    for l in links {
                        out += &format!("    {} {}\n", text(&l["title"]), text(&l["link"]));
                    }
                }
                Some(links) => out += &format!("  {}: {}\n", text(&row["label"]), links.iter().map(|l| format!("{} {}", text(&l["title"]), text(&l["link"]))).collect::<String>()),
                None => out += &format!("  {}: {}\n", text(&row["label"]), text(&row["value"])),
            }
        }
    }
    for (view, link) in r["links"].as_object().into_iter().flatten() {
        out += &format!("{view}: {}\n", text(link));
    }
    out
}

/// A quantity and its unit: `2`, or `1.5 m`.
fn amount(line: &Value) -> String {
    match line["unit"].as_str().filter(|u| *u != "ea") {
        Some(unit) => format!("{} {unit}", num(&line["quantity"])),
        None => num(&line["quantity"]),
    }
}

/// An amount of money in the plan's currency: `4.20 USD`, or `4.20` when none is stated.
fn money(value: &Value, currency: &Value) -> String {
    match (value.as_f64(), currency.as_str()) {
        (None, _) => "unknown".to_owned(),
        (Some(v), Some(code)) => format!("{v:.2} {code}"),
        (Some(v), None) => format!("{v:.2}"),
    }
}

/// A build plan (`bom` with `plan`): its rows with quantities and costs, the totals, labor,
/// stock with its shortages, what to buy and how many builds the stock covers.
fn plan(r: &Value) -> String {
    let currency = &r["currency"];
    let mut out = format!("Materials for {} × {} {}\n", num(&r["quantity"]), text(&r["id"]), text(&r["name"]));
    let rows = r["rows"].as_array().cloned().unwrap_or_default();
    let width = rows.iter().map(|l| text(&l["id"]).chars().count()).max().unwrap_or(0);
    let names = rows.iter().map(|l| text(&l["name"]).chars().count()).max().unwrap_or(0);
    let priced = !r["cost"].is_null();
    for l in &rows {
        let cost = if priced { format!("  {:>12}", if l["cost"].is_null() { "—".to_owned() } else { money(&l["cost"], currency) }) } else { String::new() };
        out += &format!("  {:>8}  {:<width$}  {:<names$}{cost}\n", amount(l), text(&l["id"]), text(&l["name"])).trim_end().to_owned();
        out.push('\n');
    }
    match r["cost"].as_f64() {
        Some(_) => {
            let unpriced = r["unpriced"].as_u64().unwrap_or(0);
            let note = if unpriced > 0 { format!(" ({unpriced} without a price)") } else { String::new() };
            out += &format!("Materials cost: {}{note}\n", money(&r["cost"], currency));
        }
        None => out += "Materials cost: no prices recorded\n",
    }
    if let Some(minutes) = r["minutes"].as_f64() {
        let labor = r["hourlyRate"].as_f64().map(|rate| format!(" · {} at {} an hour", money(&Value::from(minutes * rate / 60.), currency), money(&r["hourlyRate"], currency))).unwrap_or_default();
        out += &format!("Labor: {} min{labor}\n", num(&Value::from(minutes)));
    }
    let stock = r["stock"].as_array().cloned().unwrap_or_default();
    if !stock.is_empty() {
        out += "Stock:\n";
        for row in &stock {
            let unit = |v: &Value| amount(&serde_json::json!({ "quantity": v, "unit": row["unit"] }));
            let mut facts = vec![if row["available"].is_null() { "balance unknown".to_owned() } else { format!("{} available{}", unit(&row["available"]), if row["estimated"] == true { " (estimate)" } else { "" }) }];
            if row["incoming"].as_f64().is_some_and(|n| n > 0.) {
                facts.push(format!("{} on order", unit(&row["incoming"])));
            }
            if !row["needed"].is_null() {
                facts.push(format!("needs {}", unit(&row["needed"])));
            }
            if row["shortage"].as_f64().is_some_and(|n| n > 0.) {
                facts.push(format!("{} short", unit(&row["shortage"])));
            }
            let o = &row["order"];
            if o.is_object() {
                let mut line = format!("buy {} × {}", num(&o["packs"]), unit(&o["pack"]));
                for part in [money(&o["cost"], currency), text(&o["from"]), text(&o["number"]), text(&o["url"])] {
                    if part != "none" {
                        line += &format!(" · {part}");
                    }
                }
                if !o["leadDays"].is_null() {
                    line += &format!(" · {} days", num(&o["leadDays"]));
                }
                facts.push(line);
            }
            out += &format!("  {} {}: {}\n", text(&row["id"]), text(&row["name"]), facts.join(", "));
        }
    }
    let buy = &r["toBuy"];
    if buy.is_object() {
        let lines = buy["lines"].as_u64().unwrap_or(0);
        if lines == 0 {
            out += "To buy: nothing\n";
        } else {
            let unpriced = buy["unpriced"].as_u64().unwrap_or(0);
            let note = if unpriced > 0 { format!(", {unpriced} without a price") } else { String::new() };
            out += &format!("To buy: {} for {lines} line{} from {} seller{}{note}\n", money(&buy["cost"], currency), if lines == 1 { "" } else { "s" }, num(&buy["sellers"]), if buy["sellers"] == 1 { "" } else { "s" });
        }
    }
    let built = &r["buildable"];
    if built.is_object() {
        let limited: Vec<String> = built["limitedBy"].as_array().into_iter().flatten().map(|p| text(&p["name"])).collect();
        let limited = if limited.is_empty() { String::new() } else { format!("; limited by {}", limited.join(" · ")) };
        let unknown = built["unknown"].as_u64().unwrap_or(0);
        let unknown = if unknown > 0 { format!("; {unknown} balance{} unknown, counted as 0", if unknown == 1 { "" } else { "s" }) } else { String::new() };
        out += &format!("Stock on hand covers {} build{}{limited}{unknown}\n", num(&built["quantity"]), if built["quantity"] == 1 { "" } else { "s" });
    }
    out + &link_line(r)
}

fn bom(r: &Value) -> String {
    if r.get("rows").is_some() {
        return plan(r);
    }
    let of: Vec<String> = r["of"].as_array().into_iter().flatten().map(|a| format!("{} × {} {}", num(&a["quantity"]), text(&a["id"]), text(&a["name"]))).collect();
    let mut out = format!("bill of materials for {}\n", of.join(", "));
    if let Some(tree) = r["tree"].as_array() {
        fn walk(items: &[Value], depth: usize, out: &mut String) {
            for item in items {
                let maker = item["maker_number"].as_str().map(|m| format!(" · {m}")).unwrap_or_default();
                *out += &format!("{}{}  {}  {} ({}){maker}\n", "  ".repeat(depth), amount(item), text(&item["id"]), text(&item["name"]), text(&item["kind"]));
                walk(item["items"].as_array().map_or(&[][..], Vec::as_slice), depth + 1, out);
            }
        }
        for top in tree {
            walk(top["items"].as_array().map_or(&[][..], Vec::as_slice), 1, &mut out);
        }
        return out + &link_line(r);
    }
    for (key, title) in [("make", "To make"), ("buy", "To buy"), ("tools", "Tools"), ("other", "Other")] {
        let lines = r[key].as_array().cloned().unwrap_or_default();
        if lines.is_empty() {
            continue;
        }
        out += &format!("{title}:\n");
        let width = lines.iter().map(|l| text(&l["id"]).chars().count()).max().unwrap_or(0);
        for l in &lines {
            let count = if l["quantity"].is_null() { "-".to_owned() } else { amount(l) };
            let maker = l["maker_number"].as_str().map(|m| format!(" · {m}")).unwrap_or_default();
            let used: Vec<String> = l["used_in"].as_array().into_iter().flatten().map(|u| format!("{} in {}", num(&u["quantity"]), text(&u["id"]))).collect();
            let used = if used.len() > 1 { format!(" · {}", used.join(", ")) } else { String::new() };
            out += &format!("  {count:>4}  {:<width$}  {}{maker}{used}\n", text(&l["id"]), text(&l["name"]));
        }
    }
    out + &link_line(r)
}

fn compare(r: &Value) -> String {
    let summary = &r["summary"];
    let mut out = format!("{}: {}\n", text(&r["file"]), text(&summary["words"]));
    for solid in summary["solids"].as_array().into_iter().flatten() {
        let moved = solid["moved_by"].as_array().map(|_| format!(", moved by {} mm", point(&solid["moved_by"]))).unwrap_or_default();
        out += &format!(
            "  {}: {}, {} mm³ added, {} mm³ removed, surfaces moved up to {} mm{moved}\n",
            text(&solid["name"]),
            text(&solid["change"]),
            num(&solid["added_mm3"]),
            num(&solid["removed_mm3"]),
            num(&solid["moved_mm"])
        );
    }
    if let Some(was) = r["was"]["digest"].as_str() {
        out += &format!("against the version {}\n", was.chars().take(12).collect::<String>());
    }
    out + &link_line(r)
}

/// What a measured pick is, in one line.
fn measured(m: &Value) -> String {
    let kind = m["kind"].as_str().unwrap_or_default();
    let region = |r: &Value| format!("{} of {} triangles · area {} mm² · from {} to {}", text(&r["kind"]), num(&r["triangles"]), num(&r["area"]), point(&r["lo"]), point(&r["hi"]));
    match kind {
        "plane" => format!(
            "plane n {} · thru {} · flatness {} mm · {}° from the pick · {}",
            point(&m["normal"]),
            point(&m["thru"]),
            num(&m["flatness"]),
            num(&m["angle"]),
            region(&m["region"])
        ),
        "face" => region(&m["region"]),
        "straight" => format!("straight edge {} → {} · length {} mm · dir {}", point(&m["a"]), point(&m["b"]), num(&m["length"]), point(&m["dir"])),
        "arc" => format!("arc r {} mm · centre {} · axis {} · length {} mm", num(&m["r"]), point(&m["center"]), point(&m["axis"]), num(&m["length"])),
        "circle" => format!("circle ⌀{} mm · centre {} · axis {}", num(&m["d"]), point(&m["center"]), point(&m["axis"])),
        "cylinder" => format!("cylinder r {} mm · axis {} · dir {} · from {} to {} mm along it", num(&m["r"]), point(&m["axis"]), point(&m["dir"]), num(&m["extent"][0]), num(&m["extent"][1])),
        "nothing" => format!("not measured: {}", text(&m["reason"])),
        _ => text(m),
    }
}

fn pick(r: &Value) -> String {
    let mut out = format!("model: {}\n", text(&r["model"]));
    for p in r["picks"].as_array().into_iter().flatten() {
        out += &format!("{}\n", text(&p["text"]));
        for probe in p["drawn"]["probes"].as_array().into_iter().flatten() {
            let on = &probe["on"];
            if on.is_object() {
                let face = on["face"].as_u64().map_or("no stated faces".to_owned(), |f| format!("face {f}"));
                out += &format!("  {} {} is on {} ({face}), {} mm off\n", text(&probe["role"]), point(&probe["point"]), text(&on["solid"]), num(&on["distance"]));
            } else if probe["nearest"].is_object() {
                out += &format!("  {} {} is on no surface; the nearest is {}, {} mm away\n", text(&probe["role"]), point(&probe["point"]), text(&probe["nearest"]["solid"]), num(&probe["nearest"]["distance"]));
            }
        }
        if p["drawn"]["measured"].is_object() {
            out += &format!("  {}\n", measured(&p["drawn"]["measured"]));
        }
    }
    out + &link_line(r)
}

/// A scene question's answer: `info`, `where`, `around`, `features`, `gap`, `overlap`, `move`,
/// `section` or `ray`.
pub fn scene(op: &str, r: &Value) -> String {
    let d = if r["data"].is_object() { &r["data"] } else { r };
    let solid = |s: &Value| s["name"].as_str().map(str::to_owned).unwrap_or_else(|| text(&s["id"]));
    let place = |s: &Value| format!("{} to {} · size {} mm · {} triangles", point(&s["min_mm"]), point(&s["max_mm"]), point(&s["size_mm"]).replace(' ', " × "), num(&s["triangles"]));
    match op {
        "info" => format!(
            "{} · {} · {}, +{} up · {} solids · {} triangles · bounds {} to {} mm · digest {}\n",
            text(&r["scene"]),
            text(&d["format"]),
            text(&d["units"]),
            text(&d["file_up"]).to_uppercase(),
            num(&d["solids"]),
            num(&d["triangles"]),
            point(&d["bounds_mm"][0]),
            point(&d["bounds_mm"][1]),
            text(&r["digest"]).chars().take(12).collect::<String>()
        ),
        "where" => {
            let parts = d["parts"].as_array().cloned().unwrap_or_default();
            let width = parts.iter().map(|p| solid(p).chars().count()).max().unwrap_or(0);
            let mut out = String::new();
            for p in &parts {
                out += &format!("{:<width$}  {}\n", solid(p), place(p));
            }
            if parts.is_empty() {
                out += "no solid matches\n";
            }
            out
        }
        "around" => {
            let mut out = format!("{} solids within reach, nearest first:\n", d["neighbors"].as_array().map_or(0, Vec::len));
            for n in d["neighbors"].as_array().into_iter().flatten() {
                out += &format!("  {}  clearance {} mm\n", solid(n), num(&n["distance_mm"]));
            }
            out
        }
        "gap" => gap(d),
        "overlap" if d["overlaps"].is_array() => overlaps(d),
        "overlap" => format!("{} and {} share {} mm³\n", solid(&d["a"]), solid(&d["b"]), num(&d["volume_mm3"])),
        "move" => {
            let by = point(&d["translation_mm"]);
            let hits: Vec<String> = d["overlaps"].as_array().into_iter().flatten().map(|o| format!("{} {} mm³", solid(&o["part"]), num(&o["volume_mm3"]))).collect();
            let found = if hits.is_empty() { "cuts into nothing".to_owned() } else { format!("cuts into {}", hits.join(", ")) };
            format!("{} moved by {by} mm {found} · then {} to {}\n", solid(&d["part"]), point(&d["bounds_mm"][0]), point(&d["bounds_mm"][1]))
        }
        "section" => {
            let segments = d["section"]["segments"].as_array().cloned().unwrap_or_default();
            let points: Vec<&Value> = segments.iter().flat_map(|s| s["points"].as_array().into_iter().flatten()).collect();
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for p in &points {
                for i in 0..3 {
                    let v = p[i].as_f64().unwrap_or(0.0);
                    lo[i] = lo[i].min(v);
                    hi[i] = hi[i].max(v);
                }
            }
            let extent = if points.is_empty() { "nothing".to_owned() } else { format!("{} to {}", point(&serde_json::json!(lo)), point(&serde_json::json!(hi))) };
            format!("{} cut by the plane n {} at {} mm: {} segments, from {extent}\n", solid(&d["part"]), point(&d["section"]["normal"]), num(&d["section"]["offset_mm"]), segments.len())
        }
        "ray" => ray(d),
        _ => lines(d),
    }
}

/// What `bomcad render` drew: each picture and its legend.
pub fn render(r: &Value) -> String {
    let mut out = String::new();
    for report in r["reports"].as_array().into_iter().flatten() {
        let size = match (report["width"].as_u64(), report["height"].as_u64()) {
            (Some(w), Some(h)) => format!(" · {w} × {h} px"),
            _ => String::new(),
        };
        out += &format!("picture: {}{size}\n", text(&report["out"]));
    }
    for line in r["text"].as_array().into_iter().flatten() {
        out += &format!("{}\n", text(line));
    }
    if out.is_empty() {
        out = lines(r);
    }
    out
}

/// A solid as a reply names it: its name, else its id.
fn solid_name(s: &Value) -> String {
    s["name"].as_str().map(str::to_owned).unwrap_or_else(|| text(&s["id"]))
}

/// A direction as words: `up (+Z)`, `+X`, or the unit vector.
fn way(v: &Value) -> Option<String> {
    let v: Vec<f64> = v.as_array()?.iter().filter_map(Value::as_f64).collect();
    bomcad_query::words::direction(v.try_into().ok()?)
}

/// Two solids' gap in words: how far apart, or that they touch or cut in, and where.
fn gap(d: &Value) -> String {
    let mut out = String::new();
    if let Some([pa, pb]) = d["patterns"].as_array().map(|p| [format!("\"{}\"", text(&p[0])), format!("\"{}\"", text(&p[1]))]) {
        let (named, measured) = (d["pairs_named"].as_u64().unwrap_or(0), d["pairs_measured"].as_u64().unwrap_or(0));
        let rest = if measured < named { format!(" ({measured} measured; the others' boxes lie farther apart)") } else { String::new() };
        out += &format!("least clearance among the {named} pairs of {pa} and {pb}{rest}:\n");
        if d["gap"].is_null() {
            out += "  no pair could be measured\n";
        }
    }
    let g = &d["gap"];
    if g.is_object() {
        let (a, b) = (solid_name(&d["a"]), solid_name(&d["b"]));
        let at = |p: &str| point(&g[p]);
        let shared = g["intersection_volume_mm3"].as_f64();
        let surface = g["surface_distance_mm"].as_f64().unwrap_or(0.0);
        let points = format!("from {} on {a} to {} on {b}", at("point_a"), at("point_b"));
        out += &if g["surface_only"] == true {
            if surface == 0.0 && g["point_a"].is_array() { format!("{a} and {b} meet at {}\n", at("point_a")) } else { format!("{a} to {b}: surface distance {} mm, {points}\n", num(&g["surface_distance_mm"])) }
        } else if g["clearance_mm"].is_null() {
            format!("{a} to {b}: surface distance {} mm, {points}; whether they cut into each other is unknown: {}\n", num(&g["surface_distance_mm"]), text(&g["volume_error"]))
        } else if shared.is_some_and(|v| v > bomcad_query::geometry::CONTACT_RESIDUE_MM3) {
            let v = num(&g["intersection_volume_mm3"]);
            if surface > 0.0 {
                format!("one of {a} and {b} lies inside the other: they share {v} mm³, and their surfaces are {} mm apart at the closest, {points}\n", num(&g["surface_distance_mm"]))
            } else if g["point_a"].is_array() {
                format!("{a} and {b} cut into each other: they share {v} mm³; their surfaces cross at {}\n", at("point_a"))
            } else {
                format!("{a} and {b} cut into each other: they share {v} mm³\n")
            }
        } else if g["clearance_mm"].as_f64() == Some(0.0) {
            match (g["point_a"].is_array(), way(&g["normal_a"])) {
                (true, Some(facing)) => format!("{a} and {b} touch, sharing no volume: at {}, where {a}'s surface faces {facing}\n", at("point_a")),
                (true, None) => format!("{a} and {b} touch, sharing no volume: at {}\n", at("point_a")),
                _ => format!("{a} and {b} touch, sharing no volume\n"),
            }
        } else {
            format!("{a} to {b}: clearance {} mm, {points}\n", num(&g["clearance_mm"]))
        };
    }
    let ties = d["pairs_at_least"].as_u64().unwrap_or(0);
    if ties > 1 {
        let more = ties - 1;
        out += &if d["gap"]["clearance_mm"].as_f64() == Some(0.0) {
            format!("{more} more {} touch or cut in; bomcad overlap '{}' '{}' lists those that cut in\n", if more == 1 { "pair" } else { "pairs" }, text(&d["patterns"][0]), text(&d["patterns"][1]))
        } else {
            format!("{more} more {} as close\n", if more == 1 { "pair is" } else { "pairs are" })
        };
    }
    out + &unmeasured(d)
}

/// The pairs a glob question could not measure, the first few with the reason.
fn unmeasured(d: &Value) -> String {
    let unknown = d["unknown"].as_array().cloned().unwrap_or_default();
    let mut out = String::new();
    for u in unknown.iter().filter(|u| u["a"].is_object()).take(5) {
        out += &format!("could not measure {} ∩ {}: {}\n", solid_name(&u["a"]), solid_name(&u["b"]), text(&u["error"]));
    }
    if unknown.len() > 5 {
        out += &format!("and {} more pairs could not be measured\n", unknown.len() - 5);
    }
    out
}

/// `overlap` over globs: every pair that cuts in, worst first.
fn overlaps(d: &Value) -> String {
    let found = d["overlaps"].as_array().cloned().unwrap_or_default();
    let (pa, pb) = (format!("\"{}\"", text(&d["patterns"][0])), format!("\"{}\"", text(&d["patterns"][1])));
    let (named, measured) = (num(&d["pairs_named"]), num(&d["pairs_measured"]));
    let mut out = if found.is_empty() {
        format!("no pair cuts in: of the {named} pairs of {pa} and {pb}, {measured} have touching boxes and none of them share volume\n")
    } else {
        format!("{} of the {named} pairs of {pa} and {pb} cut in, worst first ({measured} pairs with touching boxes measured):\n", found.len())
    };
    const SHOWN: usize = 20;
    let width = found.iter().take(SHOWN).map(|p| format!("{} ∩ {}", solid_name(&p["a"]), solid_name(&p["b"])).chars().count()).max().unwrap_or(0);
    for p in found.iter().take(SHOWN) {
        out += &format!("  {:<width$}  {} mm³\n", format!("{} ∩ {}", solid_name(&p["a"]), solid_name(&p["b"])), num(&p["volume_mm3"]));
    }
    if found.len() > SHOWN {
        out += &format!("  and {} more; --json lists them all\n", found.len() - SHOWN);
    }
    out + &unmeasured(d)
}

/// The first surface a ray meets: where, how far, and which way the surface faces.
fn ray(d: &Value) -> String {
    let hit = &d["closest"]["hit"];
    if !hit.is_object() {
        return "hits nothing\n".to_owned();
    }
    let name = solid_name(&d["closest"]["part"]);
    let facing = way(&hit["normal"]).map(|w| format!(", facing {w}")).unwrap_or_default();
    let normal = format!("outward normal {}{facing}", point(&hit["normal"]));
    if hit["leaving"] == true {
        format!("starts inside {name} and leaves it at {}, {} mm along the ray · {normal}\n", point(&hit["point"]), num(&hit["distance_mm"]))
    } else {
        format!("hits {name} at {}, {} mm along the ray · {normal}\n", point(&hit["point"]), num(&hit["distance_mm"]))
    }
}

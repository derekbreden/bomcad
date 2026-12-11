use crate::replay::{compute_bounds, road_kind_from_feature};
use crate::types::{PrintPlayback, PrintRoad, RoadKind, TrackSample};
use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::f64::consts::TAU;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;
use zip::ZipArchive;

/// Maximum chord length when subdividing G2/G3 arcs (mm).
const MAX_ARC_CHORD_MM: f64 = 0.5;
/// Cap on segments per single arc to protect against malformed huge radii.
const MAX_ARC_STEPS: usize = 2_048;
/// Target maximum number of evenly spaced track samples.
const MAX_TRACK_SAMPLES: usize = 8_000;
/// Default XY acceleration for timing estimate (mm/s^2).
const DEFAULT_XY_ACCEL: f64 = 3_000.0;
/// Default Z acceleration for timing estimate (mm/s^2).
const DEFAULT_Z_ACCEL: f64 = 500.0;
/// Safety cap on G-code size read from a ZIP entry (256 MiB).
const MAX_GCODE_BYTES: u64 = 256 * 1024 * 1024;
/// Safety cap on small metadata config files inside a 3MF archive (16 MiB).
const MAX_META_BYTES: u64 = 16 * 1024 * 1024;

/// Metadata parsed quickly from a `.gcode.3mf` archive without parsing the full toolpath.
#[derive(Debug, Clone, Default)]
pub struct Gcode3mfMetadata {
    pub plate_index: u32,
    pub gcode_entry_name: Option<String>,
    pub prediction_seconds: Option<f32>,
    pub weight_grams: Option<f32>,
    pub support_used: Option<bool>,
    pub objects: Vec<String>,
    pub filaments: Vec<FilamentUsage>,
    pub bed_width: Option<f32>,
    pub bed_depth: Option<f32>,
    pub layers: Option<u32>,
    pub process: BTreeMap<String, String>,
}

/// Single filament record extracted from `Metadata/slice_info.config`.
#[derive(Debug, Clone, Default)]
pub struct FilamentUsage {
    pub filament_type: String,
    pub color: String,
    pub used_grams: Option<f32>,
}

/// Header-only summary extracted quickly from the start of a plain `.gcode` file.
#[derive(Debug, Clone, Default)]
pub struct GcodeHeaderMeta {
    pub estimated_seconds: Option<f32>,
    pub filament_grams: Option<f32>,
    pub layers: Option<u32>,
    pub bed_width: Option<f32>,
    pub bed_depth: Option<f32>,
}

/// Parse either a `.gcode.3mf` ZIP archive or a plain `.gcode` file from disk.
pub fn parse_gcode_file(path: &Path) -> Result<PrintPlayback> {
    let is_zip = is_zip_file(path)?;
    if is_zip {
        parse_gcode_3mf_file(path, None)
    } else {
        let gcode = std::fs::read_to_string(path)
            .with_context(|| format!("reading G-code file {}", path.display()))?;
        let source_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("print.gcode");
        parse_gcode_str(&gcode, source_name)
    }
}

/// Parse a `.gcode.3mf` file from disk (selecting `plate`, defaulting to plate 1 or first available).
pub fn parse_gcode_3mf_file(path: &Path, plate: Option<u32>) -> Result<PrintPlayback> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let source_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("plate.gcode.3mf");
    parse_gcode_3mf_reader(BufReader::new(file), source_name, plate)
}

/// Parse a `.gcode.3mf` archive from any `Read + Seek` stream.
pub fn parse_gcode_3mf_reader<R: Read + Seek>(
    reader: R,
    source_name: &str,
    plate: Option<u32>,
) -> Result<PrintPlayback> {
    let mut archive = ZipArchive::new(reader).context("opening .gcode.3mf ZIP archive")?;
    let mut meta = extract_3mf_metadata(&mut archive, plate)?;
    let entry_name = meta.gcode_entry_name.clone().ok_or_else(|| {
        anyhow!("no plate G-code entry found inside 3MF archive `{source_name}`")
    })?;

    let gcode = read_zip_entry_string(&mut archive, &entry_name, MAX_GCODE_BYTES)
        .with_context(|| format!("reading {entry_name} from {source_name}"))?;

    // Merge any missing header fields from the G-code header block.
    let header = parse_gcode_header_comments(&gcode);
    if meta.prediction_seconds.is_none() {
        meta.prediction_seconds = header.estimated_seconds;
    }
    if meta.weight_grams.is_none() {
        meta.weight_grams = header.filament_grams;
    }
    if meta.bed_width.is_none() || meta.bed_depth.is_none() {
        meta.bed_width = meta.bed_width.or(header.bed_width);
        meta.bed_depth = meta.bed_depth.or(header.bed_depth);
    }
    if meta.layers.is_none() {
        meta.layers = header.layers;
    }

    parse_gcode_with_meta(&gcode, source_name, Some(&meta))
}

/// Quickly read metadata from a `.gcode.3mf` file without parsing its full G-code toolpath.
pub fn peek_gcode_3mf_metadata(path: &Path, plate: Option<u32>) -> Result<Gcode3mfMetadata> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut archive =
        ZipArchive::new(BufReader::new(file)).context("opening .gcode.3mf ZIP archive")?;
    let mut meta = extract_3mf_metadata(&mut archive, plate)?;

    if let Some(entry_name) = meta.gcode_entry_name.clone()
        && let Ok(entry) = archive.by_name(&entry_name)
    {
        let mut head = String::new();
        let _ = entry.take(16 * 1024).read_to_string(&mut head);
        let header = parse_gcode_header_comments(&head);
        if meta.prediction_seconds.is_none() {
            meta.prediction_seconds = header.estimated_seconds;
        }
        if meta.weight_grams.is_none() {
            meta.weight_grams = header.filament_grams;
        }
        if meta.layers.is_none() {
            meta.layers = header.layers;
        }
        if meta.bed_width.is_none() {
            meta.bed_width = header.bed_width;
        }
        if meta.bed_depth.is_none() {
            meta.bed_depth = header.bed_depth;
        }
    }

    Ok(meta)
}

/// Quickly peek header metadata from the first 32 KiB of a plain `.gcode` file.
pub fn peek_gcode_header(path: &Path) -> Result<GcodeHeaderMeta> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut buf = Vec::with_capacity(32 * 1024);
    file.take(32 * 1024).read_to_end(&mut buf)?;
    let head = String::from_utf8_lossy(&buf);
    Ok(parse_gcode_header_comments(&head))
}

/// Parse plain G-code text into a [`PrintPlayback`].
pub fn parse_gcode_str(gcode: &str, source_name: &str) -> Result<PrintPlayback> {
    parse_gcode_with_meta(gcode, source_name, None)
}

fn is_zip_file(path: &Path) -> Result<bool> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut magic = [0u8; 4];
    let n = file.read(&mut magic)?;
    Ok(n >= 2 && magic[0] == b'P' && magic[1] == b'K')
}

fn extract_3mf_metadata<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    plate: Option<u32>,
) -> Result<Gcode3mfMetadata> {
    let names: Vec<String> = archive
        .file_names()
        .flatten()
        .map(|s| s.into_owned())
        .collect();

    let requested_plate = plate.unwrap_or(1).max(1);
    let (resolved_plate, gcode_entry_name) = select_plate_gcode_entry(&names, requested_plate);

    let mut meta = Gcode3mfMetadata {
        plate_index: resolved_plate,
        gcode_entry_name,
        ..Default::default()
    };

    if let Some(slice_info_name) = find_entry_ci(&names, "Metadata/slice_info.config")
        && let Ok(xml) = read_zip_entry_string(archive, &slice_info_name, MAX_META_BYTES)
    {
        parse_slice_info_xml(&xml, resolved_plate, &mut meta);
    }

    if let Some(settings_name) = find_entry_ci(&names, "Metadata/project_settings.config")
        && let Ok(json_str) = read_zip_entry_string(archive, &settings_name, MAX_META_BYTES)
    {
        parse_project_settings_json(&json_str, &mut meta);
    }

    populate_3mf_process_map(&mut meta);
    Ok(meta)
}

fn select_plate_gcode_entry(names: &[String], requested_plate: u32) -> (u32, Option<String>) {
    let exact = format!("Metadata/plate_{requested_plate}.gcode");
    if let Some(found) = find_entry_ci(names, &exact) {
        return (requested_plate, Some(found));
    }

    let mut plates: Vec<(u32, String)> = Vec::new();
    for name in names {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("metadata/plate_") && lower.ends_with(".gcode") {
            let num_part = &lower["metadata/plate_".len()..lower.len() - ".gcode".len()];
            if let Ok(idx) = num_part.parse::<u32>() {
                plates.push((idx, name.clone()));
            }
        }
    }
    plates.sort_by_key(|(idx, _)| *idx);
    if let Some((idx, name)) = plates.into_iter().next() {
        return (idx, Some(name));
    }

    // Fallback: any `.gcode` member in the ZIP.
    for name in names {
        if name.to_ascii_lowercase().ends_with(".gcode") {
            return (requested_plate, Some(name.clone()));
        }
    }
    (requested_plate, None)
}

fn find_entry_ci(names: &[String], target: &str) -> Option<String> {
    names
        .iter()
        .find(|n| n.eq_ignore_ascii_case(target))
        .cloned()
}

fn read_zip_entry_string<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    max_bytes: u64,
) -> Result<String> {
    let entry = archive
        .by_name(name)
        .with_context(|| format!("missing ZIP entry `{name}`"))?;
    let mut buf = Vec::new();
    entry
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .with_context(|| format!("reading ZIP entry `{name}`"))?;
    if (buf.len() as u64) > max_bytes {
        bail!("ZIP entry `{name}` exceeds {max_bytes} byte safety limit");
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn parse_slice_info_xml(xml: &str, target_plate: u32, meta: &mut Gcode3mfMetadata) {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return;
    };

    let plate_nodes: Vec<roxmltree::Node<'_, '_>> = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "plate")
        .collect();

    if plate_nodes.is_empty() {
        return;
    }

    let selected = plate_nodes
        .iter()
        .copied()
        .find(|plate| {
            plate.children().any(|c| {
                c.is_element()
                    && c.tag_name().name() == "metadata"
                    && c.attribute("key") == Some("index")
                    && c.attribute("value")
                        .and_then(|v| v.trim().parse::<u32>().ok())
                        == Some(target_plate)
            })
        })
        .unwrap_or(plate_nodes[0]);

    for child in selected.children().filter(|c| c.is_element()) {
        match child.tag_name().name() {
            "metadata" => {
                let key = child.attribute("key").unwrap_or("");
                let value = child.attribute("value").unwrap_or("").trim();
                match key {
                    "prediction" => {
                        if let Ok(sec) = value.parse::<f32>()
                            && sec.is_finite()
                            && sec > 0.0
                        {
                            meta.prediction_seconds = Some(sec);
                        }
                    }
                    "weight" => {
                        if let Ok(g) = value.parse::<f32>()
                            && g.is_finite()
                            && g > 0.0
                        {
                            meta.weight_grams = Some(g);
                        }
                    }
                    "support_used" => {
                        meta.support_used = Some(
                            value.eq_ignore_ascii_case("true") || value == "1",
                        );
                    }
                    "nozzle_diameters" if !value.is_empty() => {
                        let cleaned = dedup_csv_mm(value);
                        if !cleaned.is_empty() {
                            meta.process.insert("Nozzle".to_string(), cleaned);
                        }
                    }
                    _ => {}
                }
            }
            "object" => {
                let skipped = child
                    .attribute("skipped")
                    .is_some_and(|s| s.eq_ignore_ascii_case("true") || s == "1");
                if !skipped
                    && let Some(name) = child.attribute("name").map(str::trim)
                    && !name.is_empty()
                {
                    meta.objects.push(name.to_string());
                }
            }
            "filament" => {
                let filament_type = child
                    .attribute("type")
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let color = child
                    .attribute("color")
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let used_grams = child
                    .attribute("used_g")
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0);
                if !filament_type.is_empty() || used_grams.is_some() {
                    meta.filaments.push(FilamentUsage {
                        filament_type,
                        color,
                        used_grams,
                    });
                }
            }
            _ => {}
        }
    }

    if meta.weight_grams.is_none() {
        let sum: f32 = meta
            .filaments
            .iter()
            .filter_map(|f| f.used_grams)
            .sum();
        if sum > 0.0 {
            meta.weight_grams = Some(sum);
        }
    }
}

fn parse_project_settings_json(json_str: &str, meta: &mut Gcode3mfMetadata) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return;
    };
    let Some(obj) = val.as_object() else {
        return;
    };

    if let Some(area_val) = obj.get("printable_area") {
        let points = extract_printable_area_points(area_val);
        if let Some((w, d)) = bounds_from_bed_points(&points) {
            meta.bed_width = Some(w);
            meta.bed_depth = Some(d);
        }
    }

    if let Some(printer) = first_json_string(obj.get("printer_model")) {
        meta.process.insert("Printer".to_string(), printer);
    }

    if let Some(bed_type) = first_json_string(obj.get("curr_bed_type")) {
        meta.process.insert("Build plate".to_string(), bed_type);
    }

    let init_lh = first_json_string(obj.get("initial_layer_print_height"));
    let nom_lh = first_json_string(obj.get("layer_height"));
    match (init_lh, nom_lh) {
        (Some(init), Some(nom)) if init != nom => {
            meta.process.insert(
                "Layer heights".to_string(),
                format!("{init} mm first, {nom} mm nominal"),
            );
        }
        (_, Some(nom)) => {
            meta.process
                .insert("Layer height".to_string(), format!("{nom} mm"));
        }
        (Some(init), None) => {
            meta.process
                .insert("Layer height".to_string(), format!("{init} mm"));
        }
        (None, None) => {}
    }

    if let Some(nozzle_val) = obj.get("nozzle_diameter") {
        let nozzles = collect_json_strings(nozzle_val);
        let joined = dedup_csv_mm(&nozzles.join(","));
        if !joined.is_empty() {
            meta.process.insert("Nozzle".to_string(), joined);
        }
    }

    if let Some(walls) = first_json_string(obj.get("wall_loops")) {
        meta.process.insert("Walls".to_string(), walls);
    }

    if let Some(infill) = first_json_string(obj.get("sparse_infill_density")) {
        let pattern = first_json_string(obj.get("sparse_infill_pattern"));
        let desc = match pattern {
            Some(p) => format!("{infill} {p}"),
            None => infill,
        };
        meta.process.insert("Infill".to_string(), desc);
    }

    if meta.filaments.is_empty()
        && let Some(ftype) = first_json_string(obj.get("filament_type"))
    {
        meta.filaments.push(FilamentUsage {
            filament_type: ftype,
            color: String::new(),
            used_grams: meta.weight_grams,
        });
    }
}

fn populate_3mf_process_map(meta: &mut Gcode3mfMetadata) {
    if !meta.filaments.is_empty() && !meta.process.contains_key("Material") {
        let mut types: Vec<String> = Vec::new();
        for f in &meta.filaments {
            if !f.filament_type.is_empty() && !types.contains(&f.filament_type) {
                types.push(f.filament_type.clone());
            }
        }
        if !types.is_empty() {
            let mut label = types.join(" + ");
            if let Some(g) = meta.weight_grams {
                label.push_str(&format!(" (~{g:.1} g)"));
            }
            meta.process.insert("Material".to_string(), label);
        }
    }

    if let Some(sup) = meta.support_used {
        meta.process.insert(
            "Supports".to_string(),
            if sup { "Enabled" } else { "None" }.to_string(),
        );
    }

    if !meta.objects.is_empty() {
        meta.process
            .insert("Objects".to_string(), meta.objects.join(", "));
    }
}

fn first_json_string(val: Option<&serde_json::Value>) -> Option<String> {
    match val? {
        serde_json::Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Array(arr) => arr.first().and_then(|v| first_json_string(Some(v))),
        _ => None,
    }
}

fn collect_json_strings(val: &serde_json::Value) -> Vec<String> {
    match val {
        serde_json::Value::String(s) => vec![s.trim().to_string()],
        serde_json::Value::Number(n) => vec![n.to_string()],
        serde_json::Value::Array(arr) => arr
            .iter()
            .filter_map(|v| first_json_string(Some(v)))
            .collect(),
        _ => Vec::new(),
    }
}

fn dedup_csv_mm(csv: &str) -> String {
    let mut vals: Vec<String> = Vec::new();
    for part in csv.split(',') {
        let t = part.trim();
        if !t.is_empty() && !vals.iter().any(|v| v == t) {
            vals.push(t.to_string());
        }
    }
    if vals.is_empty() {
        String::new()
    } else {
        format!("{} mm", vals.join(" / "))
    }
}

fn extract_printable_area_points(val: &serde_json::Value) -> Vec<(f32, f32)> {
    let mut pts = Vec::new();
    match val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                if let Some(s) = item.as_str()
                    && let Some(pt) = parse_xy_pair(s)
                {
                    pts.push(pt);
                }
            }
        }
        serde_json::Value::String(s) => {
            for part in s.split(',') {
                if let Some(pt) = parse_xy_pair(part) {
                    pts.push(pt);
                }
            }
        }
        _ => {}
    }
    pts
}

fn parse_xy_pair(token: &str) -> Option<(f32, f32)> {
    let t = token.trim();
    let (xs, ys) = t.split_once('x').or_else(|| t.split_once('X'))?;
    let x = xs.trim().parse::<f32>().ok()?;
    let y = ys.trim().parse::<f32>().ok()?;
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

fn bounds_from_bed_points(pts: &[(f32, f32)]) -> Option<(f32, f32)> {
    if pts.len() < 2 {
        return None;
    }
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(x, y) in pts {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let w = max_x - min_x;
    let d = max_y - min_y;
    (w.is_finite() && d.is_finite() && w > 1.0 && d > 1.0).then_some((w, d))
}

fn parse_gcode_header_comments(gcode: &str) -> GcodeHeaderMeta {
    let mut meta = GcodeHeaderMeta::default();

    for line in gcode.lines().take(1_200) {
        parse_header_comment_line(line, &mut meta);
    }
    if meta.estimated_seconds.is_none()
        || meta.filament_grams.is_none()
        || meta.bed_width.is_none()
    {
        for line in gcode.lines().rev().take(400) {
            parse_header_comment_line(line, &mut meta);
        }
    }

    meta
}

fn parse_header_comment_line(line: &str, meta: &mut GcodeHeaderMeta) {
    let trimmed = line.trim();
    if !trimmed.starts_with(';') {
        return;
    }
    let body = trimmed[1..].trim();
    let lower = body.to_ascii_lowercase();

    if meta.estimated_seconds.is_none() {
        if let Some(idx) = lower.find("total estimated time:") {
            let rest = &body[idx + "total estimated time:".len()..];
            let slice = rest.split(';').next().unwrap_or(rest);
            if let Some(sec) = parse_duration_str(slice) {
                meta.estimated_seconds = Some(sec);
            }
        } else if let Some(idx) = lower.find("estimated printing time") {
            if let Some(eq_rel) = body[idx..].find('=') {
                let rest = &body[idx + eq_rel + 1..];
                if let Some(sec) = parse_duration_str(rest) {
                    meta.estimated_seconds = Some(sec);
                }
            }
        } else if let Some(rest) = lower.strip_prefix("time:")
            && let Ok(sec) = rest.trim().parse::<f32>()
            && sec.is_finite()
            && sec > 0.0
        {
            meta.estimated_seconds = Some(sec);
        }
    }

    if meta.filament_grams.is_none() {
        if let Some(idx) = lower.find("total filament weight [g]") {
            let rest = &body[idx + "total filament weight [g]".len()..];
            let after_sep =
                rest.trim_start_matches(|c: char| c == ':' || c == '=' || c.is_whitespace());
            if let Some(g) = sum_csv_floats(after_sep) {
                meta.filament_grams = Some(g);
            }
        } else if let Some(idx) = lower.find("filament used [g]") {
            let rest = &body[idx + "filament used [g]".len()..];
            let after_sep =
                rest.trim_start_matches(|c: char| c == ':' || c == '=' || c.is_whitespace());
            if let Some(g) = sum_csv_floats(after_sep) {
                meta.filament_grams = Some(g);
            }
        }
    }

    if meta.layers.is_none() {
        if let Some(idx) = lower.find("total layer number:") {
            let rest = &body[idx + "total layer number:".len()..];
            if let Some(tok) = rest.split_whitespace().next()
                && let Ok(n) = tok.parse::<u32>()
                && n > 0
            {
                meta.layers = Some(n);
            }
        } else if let Some(rest) = lower.strip_prefix("layer_count:")
            && let Ok(n) = rest.trim().parse::<u32>()
            && n > 0
        {
            meta.layers = Some(n);
        }
    }

    if (meta.bed_width.is_none() || meta.bed_depth.is_none())
        && (lower.starts_with("printable_area") || lower.starts_with("bed_shape"))
        && let Some((_, rhs)) = body.split_once('=')
    {
        let pts: Vec<(f32, f32)> = rhs.split(',').filter_map(parse_xy_pair).collect();
        if let Some((w, d)) = bounds_from_bed_points(&pts) {
            meta.bed_width = Some(w);
            meta.bed_depth = Some(d);
        }
    }
}

fn sum_csv_floats(s: &str) -> Option<f32> {
    let mut sum = 0.0f32;
    let mut any = false;
    for part in s.split(',') {
        let tok = part.split_whitespace().next().unwrap_or("");
        if let Ok(v) = tok.parse::<f32>()
            && v.is_finite()
            && v > 0.0
        {
            sum += v;
            any = true;
        }
    }
    any.then_some(sum)
}

/// Parse slicer duration strings like `"1d 10h 51m 38s"`, `"2h 18m"`, `"45s"`, or `"3600"`.
pub(crate) fn parse_duration_str(text: &str) -> Option<f32> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<f32>()
        && secs.is_finite()
        && secs > 0.0
    {
        return Some(secs);
    }

    let mut total = 0.0f64;
    let mut any = false;
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && !bytes[i].is_ascii_digit() {
            i += 1;
        }
        let num_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        if i == num_start {
            break;
        }
        let Ok(val) = trimmed[num_start..i].parse::<f64>() else {
            continue;
        };
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = trimmed[unit_start..i].to_ascii_lowercase();
        match unit.as_str() {
            "d" | "day" | "days" => {
                total += val * 86_400.0;
                any = true;
            }
            "h" | "hr" | "hrs" | "hour" | "hours" => {
                total += val * 3_600.0;
                any = true;
            }
            "m" | "min" | "mins" | "minute" | "minutes" => {
                total += val * 60.0;
                any = true;
            }
            "s" | "sec" | "secs" | "second" | "seconds" => {
                total += val;
                any = true;
            }
            _ => {}
        }
    }
    (any && total.is_finite() && total > 0.0).then_some(total as f32)
}

#[derive(Debug, Clone, Copy)]
struct TimedMove {
    start: [f64; 3],
    end: [f64; 3],
    duration: f64,
    speed: f32,
    layer: u32,
    feature_id: u32,
    extrusion: bool,
    deposited_after: u32,
}

fn parse_gcode_with_meta(
    gcode: &str,
    source_name: &str,
    meta: Option<&Gcode3mfMetadata>,
) -> Result<PrintPlayback> {
    let header = parse_gcode_header_comments(gcode);
    let gcode_sha256 = sha256_hex(gcode.as_bytes());

    let explicit_bed = meta
        .and_then(|m| match (m.bed_width, m.bed_depth) {
            (Some(w), Some(d)) => Some((w, d)),
            _ => None,
        })
        .or_else(|| match (header.bed_width, header.bed_depth) {
            (Some(w), Some(d)) => Some((w, d)),
            _ => None,
        });

    let predicted_seconds = meta
        .and_then(|m| m.prediction_seconds)
        .or(header.estimated_seconds);
    let filament_grams = meta
        .and_then(|m| m.weight_grams)
        .or(header.filament_grams);

    // Detect whether the file uses explicit slicer layer markers so we can cleanly
    // exclude pre-layer-1 purge/wipe sequences when markers exist, while still
    // handling minimal hand-written G-code that omits layer comments.
    let has_layer_markers = gcode.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with("; CHANGE_LAYER")
            || t.starts_with("; LAYER_CHANGE")
            || t.starts_with(";LAYER:")
            || t.starts_with("; LAYER:")
    });

    let mut features: Vec<String> = vec!["Travel".to_string()];
    let mut feature_map: HashMap<String, u32> = HashMap::new();
    feature_map.insert("Travel".to_string(), 0);

    let mut xyz_abs = true;
    let mut e_abs = false; // Default relative extrusion (Bambu Studio / OrcaSlicer)
    let mut unit_scale = 1.0f64; // mm (G21); G20 -> 25.4
    let mut pos = [0.0f64; 3];
    let mut e_pos = 0.0f64;
    let mut feed_mm_s = 60.0f64;
    let mut layer: u32 = if has_layer_markers { 0 } else { 1 };
    let mut last_extrude_z: Option<f64> = None;
    let mut layer_height = 0.20f32;
    let mut line_width = 0.42f32;
    let mut cur_feature_id: u32 = 0;
    let mut cur_kind = RoadKind::Model;
    let mut prev_dir = [0.0f64; 3];

    let mut roads: Vec<PrintRoad> = Vec::new();
    let mut moves: Vec<TimedMove> = Vec::new();

    let mut max_bed_x = 0.0f64;
    let mut max_bed_y = 0.0f64;

    let intern_feature = |name: &str,
                          features: &mut Vec<String>,
                          feature_map: &mut HashMap<String, u32>|
     -> (u32, RoadKind) {
        let clean = name.trim();
        let key = if clean.is_empty() { "Model" } else { clean };
        let id = if let Some(&existing) = feature_map.get(key) {
            existing
        } else {
            let next_id = features.len() as u32;
            features.push(key.to_string());
            feature_map.insert(key.to_string(), next_id);
            next_id
        };
        (id, road_kind_from_feature(key))
    };

    for raw_line in gcode.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(comment) = trimmed.strip_prefix(';') {
            let c = comment.trim();
            if c == "CHANGE_LAYER" || c == "LAYER_CHANGE" {
                layer = layer.saturating_add(1);
            } else if let Some(rest) = c
                .strip_prefix("LAYER:")
                .or_else(|| c.strip_prefix("LAYER "))
            {
                if let Some(tok) = rest.split_whitespace().next()
                    && let Ok(n) = tok.parse::<i32>()
                    && n >= 0
                {
                    layer = (n as u32) + 1;
                }
            } else if let Some(rest) = c.strip_prefix("Z_HEIGHT:") {
                if let Ok(z) = rest.trim().parse::<f64>()
                    && z.is_finite()
                {
                    pos[2] = z;
                }
            } else if let Some(rest) = c.strip_prefix("LAYER_HEIGHT:") {
                if let Ok(h) = rest.trim().parse::<f32>()
                    && h.is_finite()
                    && h > 0.0
                {
                    layer_height = h.clamp(0.08, 2.55);
                }
            } else if let Some(rest) = c
                .strip_prefix("LINE_WIDTH:")
                .or_else(|| c.strip_prefix("WIDTH:"))
            {
                if let Ok(w) = rest.trim().parse::<f32>()
                    && w.is_finite()
                    && w > 0.0
                {
                    line_width = w.clamp(0.10, 2.55);
                }
            } else if let Some(rest) = c
                .strip_prefix("FEATURE:")
                .or_else(|| c.strip_prefix("TYPE:"))
            {
                let (fid, kind) = intern_feature(rest, &mut features, &mut feature_map);
                cur_feature_id = fid;
                cur_kind = kind;
            }
            continue;
        }

        // Strip inline comment and optional `*checksum`.
        let code_part = trimmed
            .split(';')
            .next()
            .unwrap_or("")
            .split('*')
            .next()
            .unwrap_or("")
            .trim();
        if code_part.is_empty() {
            continue;
        }

        let parsed = parse_gcode_command(code_part);
        let Some((cmd_letter, cmd_num)) = parsed.command else {
            continue;
        };

        match (cmd_letter, cmd_num) {
            ('G', 90) => xyz_abs = true,
            ('G', 91) => xyz_abs = false,
            ('M', 82) => e_abs = true,
            ('M', 83) => e_abs = false,
            ('G', 20) => unit_scale = 25.4,
            ('G', 21) => unit_scale = 1.0,
            ('G', 28) => {
                let any_axis = parsed.x.is_some() || parsed.y.is_some() || parsed.z.is_some();
                if !any_axis || parsed.x.is_some() {
                    pos[0] = 0.0;
                }
                if !any_axis || parsed.y.is_some() {
                    pos[1] = 0.0;
                }
                if !any_axis || parsed.z.is_some() {
                    pos[2] = 0.0;
                }
            }
            ('G', 92) => {
                if let Some(x) = parsed.x {
                    pos[0] = x * unit_scale;
                }
                if let Some(y) = parsed.y {
                    pos[1] = y * unit_scale;
                }
                if let Some(z) = parsed.z {
                    pos[2] = z * unit_scale;
                }
                if let Some(e) = parsed.e {
                    e_pos = e;
                }
            }
            ('G', 0) | ('G', 1) => {
                if let Some(f) = parsed.f
                    && f > 0.0
                {
                    feed_mm_s = (f * unit_scale / 60.0).clamp(0.2, 2_000.0);
                }

                let target = [
                    apply_axis(pos[0], parsed.x, xyz_abs, unit_scale),
                    apply_axis(pos[1], parsed.y, xyz_abs, unit_scale),
                    apply_axis(pos[2], parsed.z, xyz_abs, unit_scale),
                ];
                let de = apply_extrusion(&mut e_pos, parsed.e, e_abs);

                emit_segment(
                    pos,
                    target,
                    de,
                    feed_mm_s,
                    has_layer_markers,
                    &mut layer,
                    &mut last_extrude_z,
                    line_width,
                    layer_height,
                    cur_feature_id,
                    cur_kind,
                    &mut prev_dir,
                    &mut roads,
                    &mut moves,
                    &mut max_bed_x,
                    &mut max_bed_y,
                );
                pos = target;
            }
            ('G', 2) | ('G', 3) => {
                if let Some(f) = parsed.f
                    && f > 0.0
                {
                    feed_mm_s = (f * unit_scale / 60.0).clamp(0.2, 2_000.0);
                }

                let clockwise = cmd_num == 2;
                let target = [
                    apply_axis(pos[0], parsed.x, xyz_abs, unit_scale),
                    apply_axis(pos[1], parsed.y, xyz_abs, unit_scale),
                    apply_axis(pos[2], parsed.z, xyz_abs, unit_scale),
                ];
                let de = apply_extrusion(&mut e_pos, parsed.e, e_abs);

                let center = resolve_arc_center(
                    pos,
                    target,
                    parsed.i.map(|v| v * unit_scale),
                    parsed.j.map(|v| v * unit_scale),
                    parsed.r.map(|v| v * unit_scale),
                    clockwise,
                );

                if let Some((cx, cy)) = center {
                    let dx0 = pos[0] - cx;
                    let dy0 = pos[1] - cy;
                    let r0 = dx0.hypot(dy0);
                    let dx1 = target[0] - cx;
                    let dy1 = target[1] - cy;
                    let r1 = dx1.hypot(dy1);

                    if r0 > 1e-6 && r0.is_finite() && r1.is_finite() {
                        let a0 = dy0.atan2(dx0);
                        let a1 = dy1.atan2(dx1);
                        let same_xy = (target[0] - pos[0]).hypot(target[1] - pos[1]) < 1e-5;
                        let sweep = if same_xy {
                            if clockwise { -TAU } else { TAU }
                        } else if clockwise {
                            let mut s = a1 - a0;
                            if s >= 0.0 {
                                s -= TAU;
                            }
                            s
                        } else {
                            let mut s = a1 - a0;
                            if s <= 0.0 {
                                s += TAU;
                            }
                            s
                        };

                        let arc_len = 0.5 * (r0 + r1) * sweep.abs();
                        let steps =
                            ((arc_len / MAX_ARC_CHORD_MM).ceil() as usize).clamp(1, MAX_ARC_STEPS);
                        let de_step = de / steps as f64;
                        let mut cur = pos;

                        for step in 1..=steps {
                            let next = if step == steps {
                                target
                            } else {
                                let t = step as f64 / steps as f64;
                                let ang = a0 + sweep * t;
                                let r = r0 + (r1 - r0) * t;
                                [
                                    cx + r * ang.cos(),
                                    cy + r * ang.sin(),
                                    pos[2] + (target[2] - pos[2]) * t,
                                ]
                            };
                            emit_segment(
                                cur,
                                next,
                                de_step,
                                feed_mm_s,
                                has_layer_markers,
                                &mut layer,
                                &mut last_extrude_z,
                                line_width,
                                layer_height,
                                cur_feature_id,
                                cur_kind,
                                &mut prev_dir,
                                &mut roads,
                                &mut moves,
                                &mut max_bed_x,
                                &mut max_bed_y,
                            );
                            cur = next;
                        }
                        pos = target;
                        continue;
                    }
                }

                // Degenerate arc fallback: linear move to target.
                emit_segment(
                    pos,
                    target,
                    de,
                    feed_mm_s,
                    has_layer_markers,
                    &mut layer,
                    &mut last_extrude_z,
                    line_width,
                    layer_height,
                    cur_feature_id,
                    cur_kind,
                    &mut prev_dir,
                    &mut roads,
                    &mut moves,
                    &mut max_bed_x,
                    &mut max_bed_y,
                );
                pos = target;
            }
            _ => {}
        }
    }

    let (bed_width, bed_depth) = match explicit_bed {
        Some((w, d)) => (w, d),
        None => (
            (256.0f32).max(max_bed_x.ceil() as f32),
            (256.0f32).max(max_bed_y.ceil() as f32),
        ),
    };
    let origin = [bed_width / 2.0, bed_depth / 2.0, 0.0];

    // Center all road coordinates around `origin`.
    for road in &mut roads {
        road.ax -= origin[0];
        road.ay -= origin[1];
        road.az -= origin[2];
        road.bx -= origin[0];
        road.by -= origin[1];
        road.bz -= origin[2];
    }

    // Compute raw total duration and scale to match slicer prediction if present.
    let raw_total: f64 = moves.iter().map(|m| m.duration).sum();
    let total_seconds = match predicted_seconds {
        Some(pred) if pred.is_finite() && pred > 0.0 => pred,
        _ => raw_total as f32,
    };
    let time_scale = if raw_total > 1e-6 && total_seconds > 0.0 {
        total_seconds as f64 / raw_total
    } else {
        1.0
    };

    let (track, sample_interval) =
        build_track_samples(&moves, origin, time_scale, total_seconds, roads.len() as u32);

    let (bounds_min, bounds_max) = compute_bounds(&roads, &track);

    let mut first_layer = u32::MAX;
    let mut last_layer = 0u32;
    for r in &roads {
        if r.layer > 0 {
            first_layer = first_layer.min(r.layer);
            last_layer = last_layer.max(r.layer);
        }
    }
    if last_layer == 0 {
        for s in &track {
            if s.layer > 0 {
                first_layer = first_layer.min(s.layer);
                last_layer = last_layer.max(s.layer);
            }
        }
    }
    if last_layer == 0 {
        first_layer = 0;
        last_layer = meta.and_then(|m| m.layers).or(header.layers).unwrap_or(0);
    }

    let process = meta.map(|m| m.process.clone()).unwrap_or_default();
    let clean_stem = source_name
        .strip_suffix(".gcode.3mf")
        .or_else(|| source_name.strip_suffix(".gcode"))
        .or_else(|| source_name.strip_suffix(".3mf"))
        .unwrap_or(source_name);

    Ok(PrintPlayback {
        id: clean_stem.to_string(),
        title: clean_stem.to_string(),
        source_name: source_name.to_string(),
        gcode_sha256,
        bed_width,
        bed_depth,
        origin,
        default_speed: 30.0,
        total_seconds,
        sample_interval,
        first_layer,
        last_layer,
        features,
        roads,
        track,
        bounds_min,
        bounds_max,
        filament_grams,
        process,
        resolved_project_path: None,
        resolved_slice_path: None,
        resolved_stl_paths: Vec::new(),
        archive_download_url: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn emit_segment(
    start: [f64; 3],
    end: [f64; 3],
    de: f64,
    feed_mm_s: f64,
    has_layer_markers: bool,
    layer: &mut u32,
    last_extrude_z: &mut Option<f64>,
    line_width: f32,
    layer_height: f32,
    feature_id: u32,
    kind: RoadKind,
    prev_dir: &mut [f64; 3],
    roads: &mut Vec<PrintRoad>,
    moves: &mut Vec<TimedMove>,
    max_bed_x: &mut f64,
    max_bed_y: &mut f64,
) {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let dz = end[2] - start[2];
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if dist < 1e-6 || !dist.is_finite() {
        return;
    }

    // Exclude pre-layer-1 start-G-code prime/wipe sequences when layer comments exist.
    if has_layer_markers && *layer == 0 {
        return;
    }

    let is_extrusion = de > 1e-6;
    if is_extrusion {
        if !has_layer_markers {
            match *last_extrude_z {
                Some(prev_z) if end[2] > prev_z + 0.02 => {
                    *layer = layer.saturating_add(1);
                    *last_extrude_z = Some(end[2]);
                }
                None => {
                    *last_extrude_z = Some(end[2]);
                }
                _ => {}
            }
        }
        *max_bed_x = max_bed_x.max(start[0]).max(end[0]);
        *max_bed_y = max_bed_y.max(start[1]).max(end[1]);
        roads.push(PrintRoad {
            ax: start[0] as f32,
            ay: start[1] as f32,
            az: start[2] as f32,
            bx: end[0] as f32,
            by: end[1] as f32,
            bz: end[2] as f32,
            width: line_width.max(0.10),
            height: layer_height.max(0.08),
            kind,
            layer: (*layer).max(1),
        });
    }

    let dir = [dx / dist, dy / dist, dz / dist];
    let cos_theta = (prev_dir[0] * dir[0] + prev_dir[1] * dir[1] + prev_dir[2] * dir[2])
        .clamp(0.0, 1.0);
    *prev_dir = dir;

    let accel = if dz.abs() > 0.8 * dist {
        DEFAULT_Z_ACCEL
    } else {
        DEFAULT_XY_ACCEL
    };
    let v = feed_mm_s.max(0.2);
    let v_junction = v * (0.2 + 0.8 * cos_theta);
    let dv = (v - v_junction).max(0.0);
    let ramp_dist = dv * (v + v_junction) / accel;
    let duration = if ramp_dist <= dist {
        (dist - ramp_dist) / v + 2.0 * dv / accel
    } else {
        let v_peak = (v_junction * v_junction + accel * dist).sqrt();
        2.0 * (v_peak - v_junction) / accel
    };

    moves.push(TimedMove {
        start,
        end,
        duration: duration.max(1e-6),
        speed: v as f32,
        layer: (*layer).max(1),
        feature_id: if is_extrusion { feature_id } else { 0 },
        extrusion: is_extrusion,
        deposited_after: roads.len() as u32,
    });
}

fn build_track_samples(
    moves: &[TimedMove],
    origin: [f32; 3],
    time_scale: f64,
    total_seconds: f32,
    total_roads: u32,
) -> (Vec<TrackSample>, f32) {
    if moves.is_empty() {
        return (Vec::new(), 0.0);
    }

    let mut end_times = Vec::with_capacity(moves.len());
    let mut acc = 0.0f64;
    for m in moves {
        acc += m.duration * time_scale;
        end_times.push(acc);
    }
    let duration = if total_seconds.is_finite() && total_seconds > 0.0 {
        total_seconds as f64
    } else {
        acc
    };

    let intervals = if duration > 0.0 {
        ((duration / 0.25).ceil() as usize).clamp(1, MAX_TRACK_SAMPLES - 1)
    } else {
        1
    };
    let interval = if duration > 0.0 {
        (duration / intervals as f64) as f32
    } else {
        0.0
    };

    let mut track = Vec::with_capacity(intervals + 1);
    let mut m_idx = 0usize;
    let ox = origin[0] as f64;
    let oy = origin[1] as f64;
    let oz = origin[2] as f64;

    for s in 0..=intervals {
        let t = if s == intervals {
            acc
        } else {
            (s as f64 * interval as f64).min(acc)
        };

        while m_idx + 1 < moves.len() && end_times[m_idx] < t {
            m_idx += 1;
        }

        let m = &moves[m_idx];
        let start_t = if m_idx == 0 { 0.0 } else { end_times[m_idx - 1] };
        let dt = (end_times[m_idx] - start_t).max(0.0);
        let frac = if dt > 1e-9 {
            ((t - start_t) / dt).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let x = (m.start[0] + (m.end[0] - m.start[0]) * frac - ox) as f32;
        let y = (m.start[1] + (m.end[1] - m.start[1]) * frac - oy) as f32;
        let z = (m.start[2] + (m.end[2] - m.start[2]) * frac - oz) as f32;

        let deposited = if s == intervals {
            total_roads
        } else if frac >= 1.0 {
            m.deposited_after
        } else if m_idx == 0 {
            0
        } else {
            moves[m_idx - 1].deposited_after
        };

        track.push(TrackSample {
            x,
            y,
            z,
            speed: m.speed,
            layer: m.layer,
            feature_id: if m.extrusion { m.feature_id } else { 0 },
            deposited,
        });
    }

    (track, interval)
}

fn apply_axis(cur: f64, param: Option<f64>, abs_mode: bool, unit_scale: f64) -> f64 {
    match param {
        Some(v) if v.is_finite() => {
            if abs_mode {
                v * unit_scale
            } else {
                cur + v * unit_scale
            }
        }
        _ => cur,
    }
}

fn apply_extrusion(e_pos: &mut f64, param: Option<f64>, e_abs: bool) -> f64 {
    match param {
        Some(v) if v.is_finite() => {
            if e_abs {
                let de = v - *e_pos;
                *e_pos = v;
                de
            } else {
                *e_pos += v;
                v
            }
        }
        _ => 0.0,
    }
}

fn resolve_arc_center(
    start: [f64; 3],
    end: [f64; 3],
    i_off: Option<f64>,
    j_off: Option<f64>,
    radius: Option<f64>,
    clockwise: bool,
) -> Option<(f64, f64)> {
    if i_off.is_some() || j_off.is_some() {
        let cx = start[0] + i_off.unwrap_or(0.0);
        let cy = start[1] + j_off.unwrap_or(0.0);
        return (cx.is_finite() && cy.is_finite()).then_some((cx, cy));
    }

    let r = radius?;
    if !r.is_finite() || r.abs() < 1e-6 {
        return None;
    }
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let d = dx.hypot(dy);
    if d < 1e-6 || d > 2.0 * r.abs() + 1e-5 {
        return None;
    }
    let h = (r * r - 0.25 * d * d).max(0.0).sqrt();
    let mx = start[0] + 0.5 * dx;
    let my = start[1] + 0.5 * dy;
    let nx = -dy / d;
    let ny = dx / d;
    // Standard RS274NGC: positive R picks <=180 deg arc, negative R picks >180 deg arc.
    let sign = if (!clockwise && r > 0.0) || (clockwise && r < 0.0) {
        1.0
    } else {
        -1.0
    };
    Some((mx + sign * h * nx, my + sign * h * ny))
}

#[derive(Default)]
struct ParsedGcodeLine {
    command: Option<(char, u32)>,
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    e: Option<f64>,
    f: Option<f64>,
    i: Option<f64>,
    j: Option<f64>,
    r: Option<f64>,
}

/// Fast zero-allocation ASCII scanner for a single G-code command line.
/// Handles both space-separated (`G1 X10 Y20 E0.5`) and compact (`G1X10Y20E0.5`) words.
fn parse_gcode_command(line: &str) -> ParsedGcodeLine {
    let mut out = ParsedGcodeLine::default();
    let bytes = line.as_bytes();
    let mut idx = 0;

    while idx < bytes.len() {
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        let b = bytes[idx];
        if !b.is_ascii_alphabetic() {
            idx += 1;
            continue;
        }
        let letter = b.to_ascii_uppercase() as char;
        idx += 1;

        let num_start = idx;
        if idx < bytes.len() && (bytes[idx] == b'+' || bytes[idx] == b'-') {
            idx += 1;
        }
        let mut saw_dot = false;
        let mut saw_digit = false;
        while idx < bytes.len() {
            let c = bytes[idx];
            if c.is_ascii_digit() {
                saw_digit = true;
                idx += 1;
            } else if c == b'.' && !saw_dot {
                saw_dot = true;
                idx += 1;
            } else {
                break;
            }
        }
        if !saw_digit {
            continue;
        }
        let Ok(val) = line[num_start..idx].parse::<f64>() else {
            continue;
        };
        if !val.is_finite() {
            continue;
        }

        match letter {
            'G' | 'M' if out.command.is_none() => {
                if val >= 0.0 && val <= u32::MAX as f64 {
                    out.command = Some((letter, val as u32));
                }
            }
            'N' => {} // Line number prefix
            'X' => out.x = Some(val),
            'Y' => out.y = Some(val),
            'Z' => out.z = Some(val),
            'E' => out.e = Some(val),
            'F' => out.f = Some(val),
            'I' => out.i = Some(val),
            'J' => out.j = Some(val),
            'R' => out.r = Some(val),
            _ => {}
        }
    }

    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for &b in digest.as_slice() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    #[test]
    fn parses_linear_arc_features_and_layers_from_raw_gcode() {
        let gcode = "\
; BambuStudio 02.08.02.61
; model printing time: 1m 50s; total estimated time: 2m 0s
; total layer number: 2
; total filament weight [g] : 12.5
; printable_area = 0x0,200x0,200x200,0x200
G90
M83
; FEATURE: Custom
G1 X5 Y5 Z0.2 F3000
G1 X50 Y5 E2.0 ; pre-layer-1 purge line should be excluded
; CHANGE_LAYER
; Z_HEIGHT: 0.2
; LAYER_HEIGHT: 0.2
; LINE_WIDTH: 0.45
; FEATURE: Outer wall
G0 X100 Y100 Z0.2 F9000
G1 X120 Y100 E1.0 F3000
; FEATURE: Support
G3 X120 Y110 I0 J5 E0.8 F2400
; CHANGE_LAYER
; Z_HEIGHT: 0.44
; LAYER_HEIGHT: 0.24
; FEATURE: Support interface
G1 X100 Y110 E0.9 F1800
; FEATURE: Bridge
G1 X100 Y100 E0.5 F900
; FEATURE: Internal Bridge
G1 X110 Y100 E0.5 F1800
";

        let pb = parse_gcode_str(gcode, "unit-test.gcode").unwrap();
        assert_eq!(pb.bed_width, 200.0);
        assert_eq!(pb.bed_depth, 200.0);
        assert_eq!(pb.origin, [100.0, 100.0, 0.0]);
        assert!((pb.total_seconds - 120.0).abs() < 1e-3);
        assert_eq!(pb.filament_grams, Some(12.5));
        assert_eq!(pb.first_layer, 1);
        assert_eq!(pb.last_layer, 2);

        // Verify RoadKinds present: Model, Support (arc subdivided), SupportInterface, Bridge, Model (Internal Bridge)
        let model_count = pb.roads.iter().filter(|r| r.kind == RoadKind::Model).count();
        let support_count = pb.roads.iter().filter(|r| r.kind == RoadKind::Support).count();
        let iface_count = pb
            .roads
            .iter()
            .filter(|r| r.kind == RoadKind::SupportInterface)
            .count();
        let bridge_count = pb.roads.iter().filter(|r| r.kind == RoadKind::Bridge).count();

        // Outer wall (1) + Internal Bridge (1) = 2 model roads
        assert_eq!(model_count, 2);
        // Semicircle R=5 -> arc_len = 5*pi ≈ 15.708 mm -> ceil(15.708 / 0.5) = 32 chords!
        assert_eq!(support_count, 32);
        assert_eq!(iface_count, 1);
        assert_eq!(bridge_count, 1);

        // Every subdivided arc chord must be <= 0.5 mm!
        for r in pb.roads.iter().filter(|r| r.kind == RoadKind::Support) {
            let len = ((r.bx - r.ax).powi(2) + (r.by - r.ay).powi(2)).sqrt();
            assert!(len <= 0.5001, "arc chord too long: {len}");
            assert_eq!(r.layer, 1);
        }

        // First road starts at centered (0, 0) and ends at (20, 0)
        assert!((pb.roads[0].ax - 0.0).abs() < 1e-4);
        assert!((pb.roads[0].ay - 0.0).abs() < 1e-4);
        assert!((pb.roads[0].bx - 20.0).abs() < 1e-4);
        assert!((pb.roads[0].width - 0.45).abs() < 1e-4);
        assert!((pb.roads[0].height - 0.20).abs() < 1e-4);

        // Layer 2 bridge & interface
        assert!(pb.roads.iter().any(|r| r.kind == RoadKind::Bridge && r.layer == 2));
        assert!(
            pb.roads
                .iter()
                .any(|r| r.kind == RoadKind::SupportInterface && r.layer == 2)
        );

        // Track samples match total roads at completion
        assert!(!pb.track.is_empty());
        assert_eq!(pb.track.last().unwrap().deposited as usize, pb.roads.len());
    }

    #[test]
    fn parses_gcode_3mf_zip_with_slice_info_and_project_settings() {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

            zip.start_file("Metadata/slice_info.config", opts).unwrap();
            zip.write_all(
                br##"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <plate>
    <metadata key="index" value="1"/>
    <metadata key="prediction" value="3600"/>
    <metadata key="weight" value="48.75"/>
    <metadata key="support_used" value="true"/>
    <object identify_id="1" name="valve-bracket" skipped="false"/>
    <filament id="1" type="PET-GF15" color="#161616" used_g="48.75"/>
  </plate>
</config>"##,
            )
            .unwrap();

            zip.start_file("Metadata/project_settings.config", opts)
                .unwrap();
            zip.write_all(
                br#"{
  "printable_area": ["0x0", "330x0", "330x320", "0x320"],
  "printer_model": "Bambu Lab H2C",
  "layer_height": "0.24",
  "initial_layer_print_height": "0.2",
  "curr_bed_type": "Textured PEI Plate",
  "nozzle_diameter": ["0.4", "0.4"]
}"#,
            )
            .unwrap();

            zip.start_file("Metadata/plate_1.gcode", opts).unwrap();
            zip.write_all(
                b"G90\nM83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\n; FEATURE: Outer wall\nG0 X165 Y160 Z0.2 F6000\nG1 X185 Y160 E1.2 F3000\n",
            )
            .unwrap();
            zip.finish().unwrap();
        }

        cursor.set_position(0);
        let pb = parse_gcode_3mf_reader(cursor, "valve-bracket.gcode.3mf", Some(1)).unwrap();
        assert_eq!(pb.bed_width, 330.0);
        assert_eq!(pb.bed_depth, 320.0);
        assert_eq!(pb.origin, [165.0, 160.0, 0.0]);
        assert!((pb.total_seconds - 3600.0).abs() < 1e-2);
        assert_eq!(pb.filament_grams, Some(48.75));
        assert_eq!(
            pb.process.get("Printer").map(String::as_str),
            Some("Bambu Lab H2C")
        );
        assert_eq!(
            pb.process.get("Build plate").map(String::as_str),
            Some("Textured PEI Plate")
        );
        assert_eq!(
            pb.process.get("Nozzle").map(String::as_str),
            Some("0.4 mm")
        );
        assert_eq!(
            pb.process.get("Objects").map(String::as_str),
            Some("valve-bracket")
        );
        assert_eq!(pb.roads.len(), 1);
        assert!((pb.roads[0].ax - 0.0).abs() < 1e-4);
        assert!((pb.roads[0].bx - 20.0).abs() < 1e-4);
    }

    #[test]
    fn handles_relative_xyz_and_absolute_extrusion() {
        let gcode = "G91\nM82\nG92 X0 Y0 Z0.2 E0\nG1 X10 Y0 E0.5 F1800\nG1 X0 Y10 E1.0\nG1 X-5 Y0 E0.8\n";
        let pb = parse_gcode_str(gcode, "rel.gcode").unwrap();
        // Last move retracted (E went 1.0 -> 0.8), so only 2 extrusion roads.
        assert_eq!(pb.roads.len(), 2);
        assert!((pb.roads[1].bx - pb.roads[0].ax - 10.0).abs() < 1e-4);
        assert!((pb.roads[1].by - pb.roads[0].ay - 10.0).abs() < 1e-4);
    }
}

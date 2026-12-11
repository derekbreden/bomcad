//! The streaming G-code reader: one pass over the lines, keeping the machine's modal state, the
//! slicer's comments and the planner's short window, never the file.
use crate::planner::{Limits, Planner, Segment, Timeline};
use crate::store::{Feature, Grid, Layer, Move, bead, flags};
use crate::time::Stated;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::f64::consts::{PI, TAU};
use std::io::BufRead;

/// The slicer that wrote a G-code file, as its header or comments say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dialect {
    BambuStudio,
    OrcaSlicer,
    PrusaSlicer,
    Cura,
    Unknown,
}

/// The comment that starts a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marker {
    /// Bambu Studio: `; CHANGE_LAYER`.
    ChangeLayer,
    /// PrusaSlicer and OrcaSlicer: `;LAYER_CHANGE`.
    LayerChange,
    /// Cura: `;LAYER:<n>`.
    LayerNumber,
}

/// What a G-code file states about itself in comments and configuration lines.
#[derive(Clone, Debug, Default)]
pub(crate) struct Header {
    pub slicer: Option<String>,
    pub sliced_at: Option<String>,
    pub total_seconds: Option<f64>,
    pub layers: Option<u32>,
    pub grams: Option<f64>,
    pub tool_grams: Vec<f64>,
    pub tool_millimetres: Vec<f64>,
    pub density: Vec<f64>,
    pub diameter: Vec<f64>,
    pub material: Vec<String>,
    pub colour: Vec<String>,
    pub printer: Option<String>,
    pub printer_preset: Option<String>,
    pub nozzle: Vec<f64>,
    pub bed: Option<[f64; 4]>,
    pub max_height: Option<f64>,
    pub objects: Vec<String>,
    retraction: Option<(f64, f64)>,
}

/// Everything one pass over a G-code file produces.
pub(crate) struct Pass {
    pub timeline: Timeline,
    pub start: [f64; 3],
    pub layers: Vec<Layer>,
    pub marked_layers: bool,
    pub marks: Vec<Stated>,
    pub header: Header,
    pub dialect: Dialect,
    /// Filament pushed by each tool for each feature, mm of filament.
    pub extruded: [[f64; 16]; 16],
    pub limits: Limits,
}

struct Words {
    values: [f64; 26],
    present: u32,
}

impl Words {
    fn get(&self, letter: u8) -> Option<f64> {
        let i = (letter - b'A') as u32;
        (self.present & (1 << i) != 0).then(|| self.values[i as usize])
    }
}

struct Reader {
    /// `G91`: X, Y, Z and E are all relative.
    relative: bool,
    /// `M83`: E is relative.
    relative_e: bool,
    unit: f64,
    xy_plane: bool,
    position: [f64; 3],
    offset: [f64; 3],
    e: f64,
    feed: f64,
    speed_factor: f64,
    flow_factor: f64,
    tool: u8,
    tool_changed: bool,
    feature: Feature,
    wiping: bool,
    width: f64,
    height: f64,
    width_stated: bool,
    layer: u16,
    marker: Option<Marker>,
    layers: Vec<Layer>,
    dialect: Dialect,
    planner: Planner,
    timeline: Timeline,
    pushed: u32,
    last_mark: Option<u32>,
    marks: Vec<Stated>,
    header: Header,
    extruded: [[f64; 16]; 16],
    moved: bool,
    start: Option<[f64; 3]>,
    line: u64,
}

/// Reads a whole G-code stream. `size` is its length in bytes when known, to size the store.
pub(crate) fn read(mut input: impl BufRead, size: u64) -> Result<Pass> {
    let capacity = (size / 24).min(64 << 20) as usize;
    let mut reader = Reader {
        relative: false,
        relative_e: false,
        unit: 1.0,
        xy_plane: true,
        position: [0.0; 3],
        offset: [0.0; 3],
        e: 0.0,
        feed: 0.0,
        speed_factor: 1.0,
        flow_factor: 1.0,
        tool: 0,
        tool_changed: false,
        feature: Feature::Custom,
        wiping: false,
        width: 0.0,
        height: 0.0,
        width_stated: false,
        layer: 0,
        marker: None,
        layers: Vec::new(),
        dialect: Dialect::Unknown,
        planner: Planner::new(Limits::NEUTRAL),
        timeline: Timeline { moves: Vec::with_capacity(capacity), arcs: Vec::new(), grid: Grid::new(), clock: 0.0 },
        pushed: 0,
        last_mark: None,
        marks: Vec::new(),
        header: Header::default(),
        extruded: [[0.0; 16]; 16],
        moved: false,
        start: None,
        line: 0,
    };
    let mut buffer = Vec::with_capacity(1024);
    loop {
        buffer.clear();
        if input.read_until(b'\n', &mut buffer).context("reading the G-code")? == 0 {
            break;
        }
        reader.line += 1;
        let line = trim(&buffer);
        if line.is_empty() {
            continue;
        }
        let step = if line[0] == b';' { reader.comment(trim(&line[1..])) } else { reader.command(line) };
        step.with_context(|| format!("G-code line {}", reader.line))?;
    }
    reader.planner.finish(&mut reader.timeline)?;
    let start = reader.start.unwrap_or(reader.position);
    Ok(Pass {
        start,
        marked_layers: reader.marker.is_some(),
        layers: reader.layers,
        marks: reader.marks,
        header: reader.header,
        dialect: reader.dialect,
        extruded: reader.extruded,
        limits: reader.planner.limits,
        timeline: reader.timeline,
    })
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = s {
        if first.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    while let [rest @ .., last] = s {
        if last.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// A decimal number at the start of `s` and the bytes it used: an optional sign, digits, an
/// optional point and more digits. G-code has no exponents: in `X1E2`, `E` is the next word.
fn number(s: &[u8]) -> Option<(f64, usize)> {
    let mut i = 0;
    let negative = match s.first() {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let (mut mantissa, mut digits, mut scale) = (0u64, 0u32, 0i32);
    let mut seen = false;
    while let Some(&c) = s.get(i) {
        if !c.is_ascii_digit() {
            break;
        }
        seen = true;
        if digits < 18 {
            mantissa = mantissa * 10 + (c - b'0') as u64;
            digits += u32::from(mantissa != 0);
        } else {
            scale += 1;
        }
        i += 1;
    }
    if s.get(i) == Some(&b'.') {
        i += 1;
        while let Some(&c) = s.get(i) {
            if !c.is_ascii_digit() {
                break;
            }
            seen = true;
            if digits < 18 {
                mantissa = mantissa * 10 + (c - b'0') as u64;
                digits += u32::from(mantissa != 0);
                scale -= 1;
            }
            i += 1;
        }
    }
    if !seen {
        return None;
    }
    let value = mantissa as f64 * POWERS.get((scale + 22) as usize).copied().unwrap_or_else(|| 10f64.powi(scale));
    Some((if negative { -value } else { value }, i))
}

const POWERS: [f64; 45] = [
    1e-22, 1e-21, 1e-20, 1e-19, 1e-18, 1e-17, 1e-16, 1e-15, 1e-14, 1e-13, 1e-12, 1e-11, 1e-10, 1e-9, 1e-8, 1e-7, 1e-6,
    1e-5, 1e-4, 1e-3, 1e-2, 1e-1, 1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
    1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

fn parse_number(s: &str) -> Option<f64> {
    number(s.trim().as_bytes()).map(|(v, _)| v).filter(|v| v.is_finite())
}

fn list(value: &str) -> Vec<String> {
    value.split([',', ';']).map(|v| v.trim().trim_matches('"').to_string()).collect()
}

fn numbers(value: &str) -> Vec<f64> {
    value.split([',', ';']).filter_map(parse_number).collect()
}

/// A duration as slicers write it: `1d 10h 37m 35s`, `5m 27s`, `42s`.
pub(crate) fn duration(text: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut any = false;
    for part in text.split_whitespace() {
        let (digits, unit) = part.split_at(part.find(|c: char| c.is_ascii_alphabetic())?);
        let value: f64 = digits.parse().ok()?;
        total += value
            * match unit {
                "d" => 86400.0,
                "h" => 3600.0,
                "m" => 60.0,
                "s" => 1.0,
                _ => return None,
            };
        any = true;
    }
    any.then_some(total)
}

/// `generated by <slicer> on <date> at <time> [UTC]` as an ISO 8601 time.
fn generated(text: &str) -> (String, Option<String>) {
    let Some((slicer, when)) = text.split_once(" on ") else { return (text.trim().to_string(), None) };
    let when = when.trim();
    let iso = when.split_once(" at ").map(|(date, time)| {
        let (time, utc) = match time.trim().strip_suffix("UTC") {
            Some(t) => (t.trim(), true),
            None => (time.trim(), false),
        };
        format!("{}T{}{}", date.trim(), time, if utc { "Z" } else { "" })
    });
    (slicer.trim().to_string(), iso)
}

impl Reader {
    fn comment(&mut self, text: &[u8]) -> Result<()> {
        let Ok(text) = std::str::from_utf8(text) else { return Ok(()) };
        let marker = if text == "CHANGE_LAYER" {
            Some(Marker::ChangeLayer)
        } else if text == "LAYER_CHANGE" {
            Some(Marker::LayerChange)
        } else if text.strip_prefix("LAYER:").is_some_and(|n| n.trim().parse::<i64>().is_ok()) {
            Some(Marker::LayerNumber)
        } else {
            None
        };
        if let Some(marker) = marker {
            if *self.marker.get_or_insert(marker) == marker {
                self.new_layer()?;
            }
            return Ok(());
        }
        if let Some(name) = text.strip_prefix("FEATURE:").or_else(|| text.strip_prefix("TYPE:")) {
            self.feature = Feature::named(name);
        } else if let Some(v) = text.strip_prefix("LINE_WIDTH:").or_else(|| text.strip_prefix("WIDTH:")) {
            if let Some(v) = parse_number(v) {
                self.width = v;
                self.width_stated = true;
            }
        } else if let Some(v) = text.strip_prefix("LAYER_HEIGHT:").or_else(|| text.strip_prefix("HEIGHT:")) {
            if let Some(v) = parse_number(v) {
                self.height = v;
                if let Some(layer) = self.layers.last_mut().filter(|l| l.height.is_nan()) {
                    layer.height = v as f32;
                }
            }
        } else if let Some(v) = text.strip_prefix("Z_HEIGHT:").or_else(|| text.strip_prefix("Z:")) {
            if let (Some(v), Some(layer)) = (parse_number(v), self.layers.last_mut().filter(|l| l.z.is_nan())) {
                layer.z = v as f32;
            }
        } else if text == "WIPE_START" {
            self.wiping = true;
        } else if text == "WIPE_END" {
            self.wiping = false;
        } else if let Some(v) = text.strip_prefix("TIME_ELAPSED:") {
            if let Some(seconds) = parse_number(v) {
                self.mark(|first| Stated::Elapsed { first, seconds })?;
            }
        } else {
            self.metadata(text);
        }
        Ok(())
    }

    fn metadata(&mut self, text: &str) {
        let h = &mut self.header;
        if let Some(rest) = text.strip_prefix("BambuStudio ") {
            self.dialect = Dialect::BambuStudio;
            h.slicer = Some(format!("BambuStudio {}", rest.trim()));
        } else if let Some(rest) = text.strip_prefix("generated by ") {
            let (slicer, when) = generated(rest);
            self.dialect = match () {
                _ if slicer.starts_with("BambuStudio") => Dialect::BambuStudio,
                _ if slicer.starts_with("OrcaSlicer") => Dialect::OrcaSlicer,
                _ if slicer.starts_with("PrusaSlicer") => Dialect::PrusaSlicer,
                _ => self.dialect,
            };
            h.slicer = Some(slicer);
            h.sliced_at = h.sliced_at.take().or(when);
        } else if let Some(rest) = text.strip_prefix("Generated with ") {
            self.dialect = Dialect::Cura;
            h.slicer = Some(rest.trim().to_string());
        } else if text.starts_with("FLAVOR:") {
            if self.dialect == Dialect::Unknown {
                self.dialect = Dialect::Cura;
            }
        } else if let Some((_, total)) = text.split_once("total estimated time:") {
            h.total_seconds = duration(total.trim());
        } else if let Some(total) = text.strip_prefix("estimated printing time (normal mode) =") {
            h.total_seconds = duration(total.trim());
        } else if let Some(v) = text.strip_prefix("TIME:").or_else(|| text.strip_prefix("PRINT.TIME:")) {
            h.total_seconds = parse_number(v);
        } else if let Some(v) = text
            .strip_prefix("total layer number:")
            .or_else(|| text.strip_prefix("total layers count ="))
            .or_else(|| text.strip_prefix("LAYER_COUNT:"))
        {
            h.layers = v.trim().parse().ok();
        } else if let Some(v) =
            text.strip_prefix("total filament weight [g] :").or_else(|| text.strip_prefix("total filament used [g] ="))
        {
            h.grams = parse_number(v);
        } else if let Some(v) = text.strip_prefix("filament used [g] =") {
            h.tool_grams = numbers(v);
        } else if let Some(v) = text.strip_prefix("filament used [mm] =") {
            h.tool_millimetres = numbers(v);
        } else if let Some(v) = text.strip_prefix("Filament used:") {
            h.tool_millimetres =
                v.split(',').filter_map(|m| parse_number(m.trim().trim_end_matches('m'))).map(|m| m * 1000.0).collect();
        } else if let Some(v) = text.strip_prefix("filament_density:") {
            h.density = numbers(v);
        } else if let Some(v) = text.strip_prefix("filament_diameter:") {
            h.diameter = numbers(v);
        } else if let Some(v) = text.strip_prefix("TARGET_MACHINE.NAME:") {
            h.printer = Some(v.trim().to_string());
        } else if let Some(v) = text.strip_prefix("EXTRUDER_TRAIN.").and_then(|v| v.split_once(".NOZZLE.DIAMETER:")) {
            if let (Ok(i), Some(d)) = (v.0.parse::<usize>(), parse_number(v.1)) {
                if h.nozzle.len() <= i {
                    h.nozzle.resize(i + 1, d);
                }
                h.nozzle[i] = d;
            }
        } else if let Some(v) = text.strip_prefix("printing object ") {
            let name = v.split(" id:").next().unwrap_or(v).trim();
            self.object(name);
        } else if let Some(v) = text.strip_prefix("MESH:") {
            if v != "NONMESH" {
                self.object(v.trim());
            }
        } else if let Some((key, value)) = text.split_once(" = ") {
            self.config(key.trim(), value.trim());
        }
    }

    fn object(&mut self, name: &str) {
        let objects = &mut self.header.objects;
        if !name.is_empty() && objects.len() < 1024 && !objects.iter().any(|o| o == name) {
            objects.push(name.to_string());
        }
    }

    fn config(&mut self, key: &str, value: &str) {
        let h = &mut self.header;
        match key {
            "printer_model" if !value.is_empty() => h.printer = Some(value.to_string()),
            "printer_settings_id" if !value.is_empty() => h.printer_preset = Some(value.to_string()),
            "nozzle_diameter" => h.nozzle = numbers(value),
            "filament_type" => h.material = list(value),
            "filament_colour" => h.colour = list(value),
            "filament_density" => h.density = numbers(value),
            "filament_diameter" => h.diameter = numbers(value),
            "printable_area" | "bed_shape" => {
                let points: Vec<[f64; 2]> = value
                    .split(',')
                    .filter_map(|p| p.split_once('x'))
                    .filter_map(|(x, y)| Some([parse_number(x)?, parse_number(y)?]))
                    .collect();
                if !points.is_empty() {
                    let fold =
                        |f: fn(f64, f64) -> f64, i: usize, start: f64| points.iter().fold(start, |a, p| f(a, p[i]));
                    h.bed = Some([
                        fold(f64::min, 0, f64::INFINITY),
                        fold(f64::min, 1, f64::INFINITY),
                        fold(f64::max, 0, f64::NEG_INFINITY),
                        fold(f64::max, 1, f64::NEG_INFINITY),
                    ]);
                }
            }
            "printable_height" | "max_print_height" => h.max_height = parse_number(value),
            "retraction_length" | "retract_length" => {
                let length = numbers(value).first().copied();
                h.retraction = length.map(|l| (l, h.retraction.map_or(30.0, |r| r.1)));
            }
            "retraction_speed" | "retract_speed" => {
                let speed = numbers(value).first().copied();
                h.retraction = speed.map(|s| (h.retraction.map_or(0.8, |r| r.0), s));
            }
            _ if key.starts_with("machine_max_") && !self.moved => {
                let Some(v) = numbers(value).first().copied().filter(|v| *v > 0.0) else { return };
                let limits = &mut self.planner.limits;
                let axis = |suffix: &str| ["x", "y", "z", "e"].iter().position(|a| *a == suffix);
                if let Some(axis) = key.strip_prefix("machine_max_acceleration_").and_then(axis) {
                    limits.acceleration[axis] = v;
                } else if let Some(axis) = key.strip_prefix("machine_max_speed_").and_then(axis) {
                    limits.speed[axis] = v;
                } else if let Some(axis) = key.strip_prefix("machine_max_jerk_").and_then(axis) {
                    limits.jerk[axis] = v;
                } else {
                    match key {
                        "machine_max_acceleration_extruding" => limits.extruding = v,
                        "machine_max_acceleration_travel" => limits.travel = v,
                        "machine_max_acceleration_retracting" => limits.retracting = v,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn new_layer(&mut self) -> Result<()> {
        self.layer =
            self.layer.checked_add(1).context("more than 65 535 layers; the move store numbers layers in 16 bits")?;
        self.layers.push(Layer { first: self.pushed, z: f32::NAN, height: f32::NAN });
        Ok(())
    }

    /// Records a progress mark. A mark with no move since the previous one gets a stationary
    /// record of its own, so the time between them has a move to land on.
    fn mark(&mut self, stated: impl FnOnce(u32) -> Stated) -> Result<()> {
        if self.last_mark == Some(self.pushed) {
            let still = self.still(0.0);
            self.push(still)?;
        }
        self.last_mark = Some(self.pushed);
        self.marks.push(stated(self.pushed));
        Ok(())
    }

    fn command(&mut self, line: &[u8]) -> Result<()> {
        let code = match line.iter().position(|c| *c == b';') {
            Some(i) => trim(&line[..i]),
            None => line,
        };
        let code = match code.iter().position(|c| *c == b'*') {
            Some(i) => trim(&code[..i]),
            None => code,
        };
        let mut code = code;
        if matches!(code.first(), Some(b'N' | b'n')) {
            let end = code.iter().position(|c| c.is_ascii_whitespace()).unwrap_or(code.len());
            code = trim(&code[end..]);
        }
        let Some(&letter) = code.first() else { return Ok(()) };
        let letter = letter.to_ascii_uppercase();
        if !matches!(letter, b'G' | b'M' | b'T') {
            if code.starts_with(b"SET_VELOCITY_LIMIT") {
                self.velocity_limit(code);
            } else if code.starts_with(b"EXCLUDE_OBJECT_DEFINE")
                && let Some(name) = std::str::from_utf8(code).ok().and_then(|c| c.split("NAME=").nth(1))
            {
                let name = name.split_whitespace().next().unwrap_or("").trim_matches('"').to_string();
                self.object(&name);
            }
            return Ok(());
        }
        let Some((number, used)) = number(&code[1..]) else { return Ok(()) };
        let rest = &code[1 + used..];
        let (major, minor) = (number.trunc() as i64, ((number.fract() * 10.0).round()) as i64);
        if letter == b'M' && major == 486 {
            if let Some(name) =
                std::str::from_utf8(rest).ok().and_then(|r| r.split_once('A')).map(|(_, n)| n.trim().trim_matches('"'))
            {
                let name = name.split(" id:").next().unwrap_or(name).to_string();
                self.object(&name);
            }
            return Ok(());
        }
        let words = words(rest);
        match (letter, major, minor) {
            (b'G', 0..=3, 0) => self.motion(major, &words)?,
            (b'G', 4, 0) => {
                let seconds = words.get(b'P').map(|p| p / 1000.0).or(words.get(b'S')).unwrap_or(0.0).max(0.0);
                let still = self.still(seconds);
                self.push(still)?;
            }
            (b'G', 10, 0) | (b'G', 11, 0) if words.present == 0 => self.firmware_retract(major == 10)?,
            (b'G', 17, 0) => self.xy_plane = true,
            (b'G', 18 | 19, 0) => self.xy_plane = false,
            (b'G', 20, 0) => self.unit = 25.4,
            (b'G', 21, 0) => self.unit = 1.0,
            (b'G', 28 | 29, 0) => {
                let still = self.still(0.0);
                self.push(still)?;
            }
            (b'G', 90, 0) => self.relative = false,
            (b'G', 91, 0) => self.relative = true,
            (b'G', 92, 0) => {
                for (axis, letter) in b"XYZ".iter().enumerate() {
                    if let Some(v) = words.get(*letter) {
                        let physical = self.position[axis] + self.offset[axis];
                        self.position[axis] = v * self.unit;
                        self.offset[axis] = physical - self.position[axis];
                    }
                }
                if let Some(v) = words.get(b'E') {
                    self.e = v * self.unit;
                }
            }
            (b'M', 82, 0) => self.relative_e = false,
            (b'M', 83, 0) => self.relative_e = true,
            (b'M', 73, 0) => {
                let (percent, remaining) = (words.get(b'P'), words.get(b'R'));
                if percent.is_some() || remaining.is_some() {
                    self.mark(|first| Stated::Progress { first, percent, remaining })?;
                }
            }
            (b'M', 201, 0) => self.axes(&words, |l| &mut l.acceleration),
            (b'M', 203, 0) => self.axes(&words, |l| &mut l.speed),
            (b'M', 205, 0) => self.axes(&words, |l| &mut l.jerk),
            (b'M', 204, 0) => {
                let limits = &mut self.planner.limits;
                if let Some(s) = words.get(b'S').filter(|v| *v > 0.0) {
                    limits.extruding = s;
                    limits.travel = s;
                }
                if let Some(p) = words.get(b'P').filter(|v| *v > 0.0) {
                    limits.extruding = p;
                }
                if let Some(t) = words.get(b'T').filter(|v| *v > 0.0) {
                    limits.travel = t;
                }
                if let Some(r) = words.get(b'R').filter(|v| *v > 0.0) {
                    limits.retracting = r;
                }
            }
            (b'M', 220, 0) => self.speed_factor = words.get(b'S').unwrap_or(100.0).max(0.0) / 100.0,
            (b'M', 221, 0) => self.flow_factor = words.get(b'S').unwrap_or(100.0).max(0.0) / 100.0,
            (b'M', 400, 0) => self.planner.stop(),
            (b'M', 0 | 1 | 109 | 190 | 191 | 600 | 601, 0) => {
                let still = self.still(0.0);
                self.push(still)?;
            }
            (b'T', tool, 0) if tool >= 0 => self.change_tool(tool)?,
            _ => {}
        }
        Ok(())
    }

    fn axes(&mut self, words: &Words, target: impl Fn(&mut Limits) -> &mut [f64; 4]) {
        let values = target(&mut self.planner.limits);
        for (axis, letter) in b"XYZE".iter().enumerate() {
            if let Some(v) = words.get(*letter).filter(|v| *v > 0.0) {
                values[axis] = v;
            }
        }
    }

    fn velocity_limit(&mut self, code: &[u8]) {
        let Ok(code) = std::str::from_utf8(code) else { return };
        for word in code.split_whitespace().skip(1) {
            let Some((key, value)) = word.split_once('=') else { continue };
            let Some(v) = parse_number(value).filter(|v| *v > 0.0) else { continue };
            let limits = &mut self.planner.limits;
            match key.to_ascii_uppercase().as_str() {
                "ACCEL" => {
                    limits.extruding = v;
                    limits.travel = v;
                }
                "VELOCITY" => {
                    limits.speed[0] = v;
                    limits.speed[1] = v;
                }
                _ => {}
            }
        }
    }

    fn change_tool(&mut self, tool: i64) -> Result<()> {
        if tool >= 64 {
            return Ok(());
        }
        if tool >= 16 {
            bail!("tool T{tool}: the move store holds tools T0 to T15");
        }
        if tool as u8 != self.tool {
            self.planner.stop();
            let still = self.still(0.0);
            self.push(still)?;
            self.tool = tool as u8;
            self.tool_changed = true;
        }
        Ok(())
    }

    fn physical(&self) -> [f64; 3] {
        std::array::from_fn(|a| self.position[a] + self.offset[a])
    }

    fn record(&self, feature: Feature, flags: u8) -> Move {
        Move {
            time: 0.0,
            end: [0; 3],
            layer: self.layer,
            width: 0,
            height: 0,
            kind: feature as u8 | (self.tool << 4),
            flags,
        }
    }

    /// A stationary record that takes `seconds` by itself.
    fn still(&self, seconds: f64) -> Segment {
        Segment {
            record: self.record(Feature::Custom, flags::WAIT),
            end: self.physical(),
            length: 0.0,
            cruise: 1.0,
            acceleration: 1.0,
            unit_in: [0.0; 4],
            unit_out: [0.0; 4],
            length_xy: 0.0,
            dwell: Some(seconds),
            arc: None,
        }
    }

    fn push(&mut self, mut segment: Segment) -> Result<()> {
        if self.start.is_none() {
            self.start = Some(self.physical());
        }
        if self.tool_changed {
            segment.record.flags |= flags::TOOL_CHANGE;
            self.tool_changed = false;
        }
        self.moved = true;
        self.pushed = self.pushed.checked_add(1).context("more than 4 294 967 295 moves")?;
        self.planner.push(segment, &mut self.timeline)
    }

    fn firmware_retract(&mut self, retract: bool) -> Result<()> {
        let (length, speed) = self.header.retraction.unwrap_or((0.8, 30.0));
        let mut segment = self.extruder_only(if retract { -length } else { length }, speed);
        segment.record.flags |= if retract { flags::RETRACT } else { flags::UNRETRACT };
        self.push(segment)
    }

    fn extruder_only(&self, de: f64, feed: f64) -> Segment {
        let limits = &self.planner.limits;
        let sign = de.signum();
        let feature = if self.wiping { Feature::Wipe } else { Feature::Travel };
        Segment {
            record: self.record(feature, if de < 0.0 { flags::RETRACT } else { flags::UNRETRACT }),
            end: self.physical(),
            length: de.abs(),
            cruise: feed.min(limits.speed[3]).max(1e-3),
            acceleration: limits.retracting.min(limits.acceleration[3]).max(1e-3),
            unit_in: [0.0, 0.0, 0.0, sign],
            unit_out: [0.0, 0.0, 0.0, sign],
            length_xy: 0.0,
            dwell: None,
            arc: None,
        }
    }

    fn motion(&mut self, kind: i64, words: &Words) -> Result<()> {
        if let Some(f) = words.get(b'F') {
            self.feed = f * self.unit / 60.0;
        }
        let start = self.physical();
        let mut target = self.position;
        for (axis, letter) in b"XYZ".iter().enumerate() {
            if let Some(v) = words.get(*letter) {
                target[axis] = if self.relative { self.position[axis] + v * self.unit } else { v * self.unit };
            }
        }
        let de = match words.get(b'E') {
            Some(v) => {
                let v = v * self.unit;
                if self.relative_e || self.relative {
                    self.e += v;
                    v
                } else {
                    let d = v - self.e;
                    self.e = v;
                    d
                }
            }
            None => 0.0,
        } * self.flow_factor;
        self.position = target;
        let end = self.physical();
        let arc = if kind >= 2 {
            if !self.xy_plane {
                bail!("G{kind} arcs in the XZ or YZ plane are not read; only XY-plane arcs (G17) are");
            }
            arc(start, end, words, kind == 2, self.unit)?
        } else {
            None
        };
        let (dx, dy, dz) = (end[0] - start[0], end[1] - start[1], end[2] - start[2]);
        let (length, length_xy) = match arc {
            Some((_, radius, sweep)) => {
                let xy = radius * sweep.abs();
                (xy.hypot(dz), xy)
            }
            None => {
                let xy = dx.hypot(dy);
                (xy.hypot(dz), xy)
            }
        };
        if length < 1e-9 {
            if de.abs() > 1e-12 {
                let feed = self.feed * self.speed_factor;
                let segment = self.extruder_only(de, feed);
                self.push(segment)?;
            }
            return Ok(());
        }
        if self.feed <= 0.0 {
            bail!("a move with no feed rate: no F has been given yet");
        }
        let extrudes = de > 0.0;
        let feature = if extrudes {
            self.feature
        } else if self.wiping {
            Feature::Wipe
        } else {
            Feature::Travel
        };
        let mut flag = if extrudes { flags::EXTRUDE } else { 0 };
        if de < 0.0 {
            flag |= flags::RETRACT;
        }
        let limits = &self.planner.limits;
        let mut acceleration = if extrudes { limits.extruding } else { limits.travel };
        let mut cruise = self.feed * self.speed_factor;
        let (unit_in, unit_out) = match arc {
            Some((centre, radius, sweep)) => {
                let tangent = |p: [f64; 3]| {
                    let (rx, ry) = ((p[0] - centre[0]) / radius, (p[1] - centre[1]) / radius);
                    let s = sweep.signum();
                    [-ry * s, rx * s]
                };
                let xy = length_xy / length;
                let (a, b) = (tangent(start), tangent(end));
                cruise = cruise.min((acceleration * radius).sqrt());
                ([a[0] * xy, a[1] * xy, dz / length, de / length], [b[0] * xy, b[1] * xy, dz / length, de / length])
            }
            None => {
                let u = [dx / length, dy / length, dz / length, de / length];
                (u, u)
            }
        };
        for axis in 0..4 {
            let share = if arc.is_some() && axis < 2 { length_xy / length } else { unit_in[axis].abs() };
            if share > 1e-12 {
                cruise = cruise.min(limits.speed[axis] / share);
                acceleration = acceleration.min(limits.acceleration[axis] / share);
            }
        }
        let mut record = self.record(feature, flag | if arc.is_some() { flags::ARC } else { 0 });
        if extrudes {
            if let Some(layer) = self.layers.last_mut().filter(|l| l.z.is_nan()) {
                layer.z = end[2] as f32;
            }
            let tool = &mut self.extruded[self.tool as usize];
            tool[feature as usize] += de;
            let height = if self.height > 0.0 { self.height } else { self.layer_thickness() };
            let width = if self.width_stated {
                self.width
            } else if height > 0.0 {
                let diameter = self
                    .header
                    .diameter
                    .get(self.tool as usize)
                    .or(self.header.diameter.first())
                    .copied()
                    .unwrap_or(1.75);
                de * PI * diameter * diameter / 4.0 / (length * height)
            } else {
                0.0
            };
            record.width = bead(width);
            record.height = bead(height);
        }
        self.push(Segment {
            record,
            end,
            length,
            cruise: cruise.max(1e-3),
            acceleration: acceleration.max(1e-3),
            unit_in,
            unit_out,
            length_xy,
            dwell: None,
            arc: arc.map(|(centre, _, sweep)| (centre, sweep)),
        })
    }

    fn layer_thickness(&self) -> f64 {
        let n = self.layers.len();
        match (n.checked_sub(1).map(|i| self.layers[i].z), n.checked_sub(2).map(|i| self.layers[i].z)) {
            (Some(z), Some(below)) if z.is_finite() && below.is_finite() => (z - below) as f64,
            (Some(z), None) if z.is_finite() => z as f64,
            _ => 0.0,
        }
    }
}

fn words(rest: &[u8]) -> Words {
    let mut words = Words { values: [0.0; 26], present: 0 };
    let mut i = 0;
    while i < rest.len() {
        let c = rest[i].to_ascii_uppercase();
        if c.is_ascii_uppercase()
            && let Some((v, used)) = number(&rest[i + 1..])
        {
            let slot = (c - b'A') as usize;
            words.values[slot] = v;
            words.present |= 1 << slot;
            i += 1 + used;
            continue;
        }
        i += 1;
    }
    words
}

/// An XY arc's centre, radius and signed sweep (counter-clockwise positive), from `I`/`J` or `R`.
/// Coinciding ends make full turns: `P` of them, at least one. With distinct ends, `P` adds
/// whole turns. A radius too small to matter makes the move a straight line.
fn arc(
    start: [f64; 3],
    end: [f64; 3],
    words: &Words,
    clockwise: bool,
    unit: f64,
) -> Result<Option<([f64; 2], f64, f64)>> {
    let centre = if let Some(r) = words.get(b'R').filter(|_| words.get(b'I').is_none() && words.get(b'J').is_none()) {
        let r = r * unit;
        let (dx, dy) = (end[0] - start[0], end[1] - start[1]);
        let chord = dx.hypot(dy);
        if chord < 1e-9 {
            bail!("an R-form arc whose ends coincide has no defined centre");
        }
        let h = (r * r - chord * chord / 4.0).max(0.0).sqrt();
        let side = if clockwise == (r > 0.0) { -1.0 } else { 1.0 };
        let (mx, my) = ((start[0] + end[0]) / 2.0, (start[1] + end[1]) / 2.0);
        [mx - side * h * dy / chord, my + side * h * dx / chord]
    } else {
        [start[0] + words.get(b'I').unwrap_or(0.0) * unit, start[1] + words.get(b'J').unwrap_or(0.0) * unit]
    };
    let radius = (start[0] - centre[0]).hypot(start[1] - centre[1]);
    if radius < 1e-6 {
        return Ok(None);
    }
    let first = (start[1] - centre[1]).atan2(start[0] - centre[0]);
    let last = (end[1] - centre[1]).atan2(end[0] - centre[0]);
    let turns = words.get(b'P').unwrap_or(0.0).max(0.0).round();
    let base = (last - first).rem_euclid(TAU);
    let closed = (end[0] - start[0]).hypot(end[1] - start[1]) < 5e-4 || base == 0.0;
    let sweep = match (closed, clockwise) {
        (true, _) => TAU * turns.max(1.0),
        (false, false) => base + TAU * turns,
        (false, true) => base - TAU - TAU * turns,
    };
    let sweep = if closed && clockwise { -sweep } else { sweep };
    Ok(Some((centre, radius, sweep)))
}

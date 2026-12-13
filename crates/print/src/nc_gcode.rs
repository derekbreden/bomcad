//! Pure-Rust CNC `.nc` / `.tap` / `.gcode` Haas & Fanuc milling/turning program analyzer.
//!
//! Provides CNC parity with 3D printing's `.gcode.3mf` analyzer by extracting:
//! - Program number (`O01234`) and title comment
//! - Tool list (`T1..Tn`) with header/inline tool descriptions, RPMs, feeds, min Z, and per-tool times
//! - Spindle RPM (`S`) and feed rates (`F`) across `G94` (units/min) and `G95` (units/rev)
//! - Units (`G20` inch vs `G21` mm)
//! - Work coordinate offsets (`G54..G59`, Haas `G154 P..`, Fanuc `G54.1 P..`) → setup count
//! - Exact rapid, linear cut, circular/helical arc (`G2`/`G3`), and canned cycle (`G81..G89`/`G73`) travel
//! - Estimated cycle time in minutes (cutting + rapid + tool changes + dwells)
//! - Optional CAD SHA-256 staleness verification against embedded header digests

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

const MM_PER_INCH: f64 = 25.4;

/// Programmed coordinate units (`G20` inch vs `G21` millimetre).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NcUnits {
    #[default]
    Inch,
    Millimetre,
}

impl NcUnits {
    pub const fn to_mm(self) -> f64 {
        match self {
            Self::Inch => MM_PER_INCH,
            Self::Millimetre => 1.0,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::Inch => "in",
            Self::Millimetre => "mm",
        }
    }
}

/// Detected CNC process type inferred from G-code dialect cues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NcProgramKind {
    Milling,
    Turning,
    #[default]
    Unknown,
}

/// Result of comparing an `.nc` program's embedded CAD digest to the current CAD file digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CadStalenessStatus {
    /// Embedded CAD SHA-256 matches the current CAD file digest.
    Fresh,
    /// Embedded CAD SHA-256 differs from the current CAD file digest — CAM repost required!
    Stale,
    /// The `.nc` header contains no embedded CAD SHA-256 tag.
    MissingEmbeddedDigest,
}

/// CAD-to-CAM revision staleness verification report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CadStalenessCheck {
    pub embedded_sha256: Option<String>,
    pub expected_cad_sha256: String,
    pub status: CadStalenessStatus,
}

/// Machine kinematics parameters used when estimating CNC cycle time.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NcAnalysisOptions {
    /// Rapid traverse rate (`G0`) in mm/min. Default: 25,400 mm/min (1,000 IPM, Haas VF-2).
    pub rapid_rate_mm_per_min: f64,
    /// Automatic tool changer (`M6`) swap duration in seconds. Default: 9.0 s.
    pub tool_change_seconds: f64,
    /// Units assumed before any explicit `G20` or `G21` block appears.
    pub default_units: NcUnits,
    /// Fallback cutting feed rate (mm/min) if a cutting move appears before any `F` word.
    pub fallback_feed_mm_per_min: f64,
}

impl Default for NcAnalysisOptions {
    fn default() -> Self {
        Self {
            rapid_rate_mm_per_min: 25_400.0,
            tool_change_seconds: 9.0,
            default_units: NcUnits::Inch,
            fallback_feed_mm_per_min: 254.0,
        }
    }
}

/// Per-tool summary extracted from header tool table comments and active machining blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NcToolInfo {
    pub tool_number: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub tool_changes: u32,
    pub spindle_rpms: Vec<f64>,
    pub feed_rates: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_z_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_z_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_z_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_z_in: Option<f64>,
    pub rapid_travel_mm: f64,
    pub cutting_travel_mm: f64,
    pub estimated_time_min: f64,
}

/// Complete static & kinematic summary of a CNC `.nc` / `.tap` / `.gcode` program.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NcProgramAnalysis {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_title: Option<String>,
    pub program_sha256: String,
    pub program_kind: NcProgramKind,
    pub units: NcUnits,
    pub units_switched: bool,
    pub work_offsets: Vec<String>,
    pub setup_count: usize,
    pub tools: Vec<NcToolInfo>,
    pub tool_changes: u32,
    pub spindle_rpms: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_spindle_rpm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_spindle_rpm: Option<f64>,
    pub feed_rates: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_feed_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_feed_rate: Option<f64>,
    pub coolant_used: bool,
    pub rapid_moves: u64,
    pub linear_cut_moves: u64,
    pub arc_moves: u64,
    pub canned_cycle_hits: u64,
    pub rapid_travel_mm: f64,
    pub rapid_travel_in: f64,
    pub cutting_travel_mm: f64,
    pub cutting_travel_in: f64,
    pub total_travel_mm: f64,
    pub total_travel_in: f64,
    pub estimated_cycle_time_min: f64,
    pub estimated_cycle_time_sec: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_min_mm: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_max_mm: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_min_in: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_max_in: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedded_cad_sha256: Option<String>,
    pub header_comments: Vec<String>,
    pub line_count: usize,
}

impl NcProgramAnalysis {
    /// Verifies whether this NC program matches the expected CAD SHA-256 digest.
    pub fn check_cad_staleness(&self, current_cad_sha256: &str) -> CadStalenessCheck {
        let expected = current_cad_sha256.trim().to_ascii_lowercase();
        let status = match &self.embedded_cad_sha256 {
            None => CadStalenessStatus::MissingEmbeddedDigest,
            Some(embedded) if embedded.eq_ignore_ascii_case(&expected) => CadStalenessStatus::Fresh,
            Some(_) => CadStalenessStatus::Stale,
        };
        CadStalenessCheck {
            embedded_sha256: self.embedded_cad_sha256.clone(),
            expected_cad_sha256: expected,
            status,
        }
    }

    /// Computes the SHA-256 of `cad_path` on disk and verifies this NC program's staleness.
    pub fn check_cad_file_staleness(&self, cad_path: &Path) -> Result<CadStalenessCheck> {
        let bytes = std::fs::read(cad_path)
            .with_context(|| format!("cannot read CAD file {}", cad_path.display()))?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        Ok(self.check_cad_staleness(&digest))
    }
}

/// Returns true if `path` has a recognized CNC G-code file extension.
pub fn is_nc_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "nc" | "tap" | "gcode" | "ngc" | "cnc" | "mpf"
            )
        })
}

/// Parses a CNC `.nc`/`.tap`/`.gcode` program from an in-memory string.
pub fn parse_nc_str(source: &str, options: &NcAnalysisOptions) -> Result<NcProgramAnalysis> {
    parse_nc_reader(std::io::Cursor::new(source.as_bytes()), options)
}

/// Parses a CNC `.nc`/`.tap`/`.gcode` program from disk.
pub fn parse_nc_file(path: &Path, options: &NcAnalysisOptions) -> Result<NcProgramAnalysis> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    parse_nc_reader(BufReader::new(file), options)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MotionMode {
    Rapid,
    Linear,
    ArcCw,
    ArcCcw,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Plane {
    Xy,
    Xz,
    Yz,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FeedMode {
    PerMinute, // G94
    PerRev,    // G95
    Inverse,   // G93
}

#[derive(Clone, Copy)]
struct CannedCycle {
    code: u32,
    z_mm: f64,
    r_mm: f64,
    peck_q_mm: Option<f64>,
}

struct ToolAccum {
    comment: Option<String>,
    tool_changes: u32,
    rpms: Vec<f64>,
    feeds: Vec<f64>,
    min_z_mm: Option<f64>,
    max_z_mm: Option<f64>,
    rapid_mm: f64,
    cutting_mm: f64,
    time_min: f64,
}

impl ToolAccum {
    fn new() -> Self {
        Self {
            comment: None,
            tool_changes: 0,
            rpms: Vec::new(),
            feeds: Vec::new(),
            min_z_mm: None,
            max_z_mm: None,
            rapid_mm: 0.0,
            cutting_mm: 0.0,
            time_min: 0.0,
        }
    }

    fn record_z(&mut self, z_mm: f64) {
        self.min_z_mm = Some(self.min_z_mm.map_or(z_mm, |m| m.min(z_mm)));
        self.max_z_mm = Some(self.max_z_mm.map_or(z_mm, |m| m.max(z_mm)));
    }
}

fn push_unique_f64(vec: &mut Vec<f64>, val: f64) {
    if !val.is_finite() || val <= 0.0 {
        return;
    }
    if !vec.iter().any(|&x| (x - val).abs() <= 1e-4) {
        vec.push(val);
    }
}

/// Extracts `(code_part, Vec<comment_text>)` from a single NC line, handling both `(...)` and `;...`.
fn split_comments(line: &str) -> (String, Vec<String>) {
    let mut code = String::with_capacity(line.len());
    let mut comments = Vec::new();
    let mut current_comment = String::new();
    let mut paren_depth = 0usize;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        if paren_depth > 0 {
            if ch == '(' {
                paren_depth += 1;
                current_comment.push(ch);
            } else if ch == ')' {
                paren_depth -= 1;
                if paren_depth == 0 {
                    let trimmed = current_comment.trim().to_string();
                    if !trimmed.is_empty() {
                        comments.push(trimmed);
                    }
                    current_comment.clear();
                } else {
                    current_comment.push(ch);
                }
            } else {
                current_comment.push(ch);
            }
        } else if ch == '(' {
            paren_depth = 1;
            code.push(' ');
        } else if ch == ';' {
            let rest: String = chars.collect();
            let trimmed = rest.trim().to_string();
            if !trimmed.is_empty() {
                comments.push(trimmed);
            }
            break;
        } else {
            code.push(ch);
        }
    }
    if paren_depth > 0 {
        let trimmed = current_comment.trim().to_string();
        if !trimmed.is_empty() {
            comments.push(trimmed);
        }
    }
    (code, comments)
}

/// Tokenizes G-code words `(letter_uppercase, raw_number_str, parsed_f64)` even without spaces.
fn parse_words(code: &str) -> Vec<(char, String, f64)> {
    let mut out = Vec::new();
    let bytes = code.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphabetic() {
            let letter = (b as char).to_ascii_uppercase();
            i += 1;
            // Skip optional spaces between letter and number
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let start = i;
            if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                i += 1;
            }
            let mut has_digit = false;
            let mut has_dot = false;
            while i < bytes.len() {
                let c = bytes[i];
                if c.is_ascii_digit() {
                    has_digit = true;
                    i += 1;
                } else if c == b'.' && !has_dot {
                    has_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if has_digit {
                let raw = &code[start..i];
                if let Ok(val) = raw.parse::<f64>()
                    && val.is_finite()
                {
                    out.push((letter, raw.to_string(), val));
                }
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Extracts a 64-character hex SHA-256 digest from a CAD digest comment tag.
fn extract_cad_sha256(comment: &str) -> Option<String> {
    let upper = comment.to_ascii_uppercase();
    let has_tag = upper.contains("CAD_SHA256")
        || upper.contains("CAD-SHA256")
        || upper.contains("SHA256")
        || upper.contains("SOURCE_DIGEST")
        || upper.contains("MODEL_DIGEST")
        || upper.contains("CAD_DIGEST");
    if !has_tag {
        return None;
    }
    // Find any contiguous 64-char hex token
    let bytes = comment.as_bytes();
    let mut run_start = None;
    for (idx, &b) in bytes.iter().enumerate() {
        if b.is_ascii_hexdigit() {
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else if let Some(s) = run_start.take()
            && idx - s == 64
        {
            return Some(comment[s..idx].to_ascii_lowercase());
        }
    }
    if let Some(s) = run_start
        && bytes.len() - s == 64
    {
        return Some(comment[s..].to_ascii_lowercase());
    }
    None
}

/// Detects header tool table comments like `(T1 D=0.500 CR=0. - FLAT END MILL)` or `(TOOL 2 - 1/4 DRILL)`.
fn parse_header_tool_comment(comment: &str) -> Option<(u32, String)> {
    let trimmed = comment.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let rest = if bytes[0].eq_ignore_ascii_case(&b'T') && bytes[1].is_ascii_digit() {
        &trimmed[1..]
    } else if trimmed.len() >= 5 && trimmed[..4].eq_ignore_ascii_case("TOOL") {
        trimmed[4..].trim_start_matches([' ', '#', ':', '='])
    } else {
        return None;
    };
    let digits_end = rest
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_end == 0 {
        return None;
    }
    let num: u32 = rest[..digits_end].parse().ok()?;
    if num == 0 {
        return None;
    }
    let after = &rest[digits_end..];
    // Must be followed by separator (space, colon, dash, parens, etc.) so words like `T100MM` aren't misread
    if !after.is_empty() && after.as_bytes()[0].is_ascii_alphanumeric() {
        return None;
    }
    let desc = after.trim_start_matches([' ', '-', ':', '=', '|']).trim();
    let label = if desc.is_empty() {
        trimmed.to_string()
    } else {
        desc.to_string()
    };
    Some((num, label))
}

fn arc_length_3d(
    start: [f64; 3],
    end: [f64; 3],
    ijk: [Option<f64>; 3],
    radius_r: Option<f64>,
    plane: Plane,
    clockwise: bool,
) -> f64 {
    let (a0, a1, a2) = match plane {
        Plane::Xy => (0, 1, 2),
        Plane::Xz => (0, 2, 1),
        Plane::Yz => (1, 2, 0),
    };
    let dz = end[a2] - start[a2];
    let chord_2d = (end[a0] - start[a0]).hypot(end[a1] - start[a1]);

    let arc_2d = if ijk[a0].is_some() || ijk[a1].is_some() {
        let off0 = ijk[a0].unwrap_or(0.0);
        let off1 = ijk[a1].unwrap_or(0.0);
        let cx = start[a0] + off0;
        let cy = start[a1] + off1;
        let r = off0.hypot(off1);
        if r <= 1e-9 {
            chord_2d
        } else {
            let start_ang = (start[a1] - cy).atan2(start[a0] - cx);
            let end_ang = (end[a1] - cy).atan2(end[a0] - cx);
            let mut sweep = if clockwise {
                start_ang - end_ang
            } else {
                end_ang - start_ang
            };
            // In XZ plane (+X right, +Z up, +Y into screen), CW/CCW flips handedness
            if plane == Plane::Xz {
                sweep = -sweep;
            }
            while sweep < 0.0 {
                sweep += std::f64::consts::TAU;
            }
            if sweep <= 1e-7 && chord_2d <= 1e-5 {
                // Full 360° circle
                sweep = std::f64::consts::TAU;
            }
            r * sweep
        }
    } else if let Some(r_signed) = radius_r {
        let r = r_signed.abs();
        if r <= 1e-9 || chord_2d <= 1e-9 {
            chord_2d
        } else {
            let sin_half = (chord_2d / (2.0 * r)).clamp(-1.0, 1.0);
            let mut sweep = 2.0 * sin_half.asin();
            if r_signed < 0.0 {
                sweep = std::f64::consts::TAU - sweep;
            }
            r * sweep
        }
    } else {
        chord_2d
    };

    arc_2d.hypot(dz)
}

/// Streams and parses a CNC `.nc`/`.tap`/`.gcode` program from any `BufRead`.
pub fn parse_nc_reader(
    mut reader: impl BufRead,
    options: &NcAnalysisOptions,
) -> Result<NcProgramAnalysis> {
    let mut hasher = Sha256::new();
    let mut buf = String::new();
    let mut line_count = 0usize;

    let mut program_number: Option<String> = None;
    let mut program_title: Option<String> = None;
    let mut embedded_cad_sha256: Option<String> = None;
    let mut header_comments: Vec<String> = Vec::new();
    let mut seen_first_motion = false;

    let mut units = options.default_units;
    let mut units_explicitly_set = false;
    let mut units_switched = false;
    let mut absolute_mode = true; // G90
    let mut plane = Plane::Xy; // G17
    let mut feed_mode = FeedMode::PerMinute; // G94
    let mut motion_mode = MotionMode::Rapid;
    let mut canned: Option<CannedCycle> = None;

    let mut has_milling_cues = false;
    let mut has_turning_cues = false;

    let mut pos_mm = [0.0f64; 3];
    let mut pos_initialized = [false; 3];
    let mut work_min_mm: Option<[f64; 3]> = None;
    let mut work_max_mm: Option<[f64; 3]> = None;

    let mut current_tool: Option<u32> = None;
    let mut pending_tool: Option<u32> = None;
    let mut tools: BTreeMap<u32, ToolAccum> = BTreeMap::new();
    let mut tool_changes = 0u32;

    let mut active_rpm = 0.0f64;
    let mut active_feed_program_units = 0.0f64;
    let mut active_feed_mm_per_min = 0.0f64;

    let mut all_rpms: Vec<f64> = Vec::new();
    let mut all_feeds: Vec<f64> = Vec::new();
    let mut work_offsets: Vec<String> = Vec::new();
    let mut work_offsets_set: BTreeSet<String> = BTreeSet::new();
    let mut coolant_used = false;

    let mut rapid_moves = 0u64;
    let mut linear_cut_moves = 0u64;
    let mut arc_moves = 0u64;
    let mut canned_cycle_hits = 0u64;
    let mut rapid_travel_mm = 0.0f64;
    let mut cutting_travel_mm = 0.0f64;
    let mut total_time_min = 0.0f64;

    let rapid_rate = options.rapid_rate_mm_per_min.max(1.0);
    let fallback_feed = options.fallback_feed_mm_per_min.max(1.0);
    let tool_change_min = options.tool_change_seconds.max(0.0) / 60.0;

    let mut record_work_pt = |pt: [f64; 3]| {
        work_min_mm = Some(match work_min_mm {
            None => pt,
            Some(m) => [m[0].min(pt[0]), m[1].min(pt[1]), m[2].min(pt[2])],
        });
        work_max_mm = Some(match work_max_mm {
            None => pt,
            Some(m) => [m[0].max(pt[0]), m[1].max(pt[1]), m[2].max(pt[2])],
        });
    };

    loop {
        buf.clear();
        let n = reader.read_line(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(buf.as_bytes());
        line_count += 1;

        let trimmed = buf.trim();
        if trimmed.is_empty() || trimmed == "%" {
            continue;
        }

        let (code, comments) = split_comments(trimmed);
        for c in &comments {
            if embedded_cad_sha256.is_none()
                && let Some(sha) = extract_cad_sha256(c)
            {
                embedded_cad_sha256 = Some(sha);
            }
            if !seen_first_motion {
                header_comments.push(c.clone());
                if let Some((tnum, desc)) = parse_header_tool_comment(c) {
                    let entry = tools.entry(tnum).or_insert_with(ToolAccum::new);
                    if entry.comment.is_none() {
                        entry.comment = Some(desc);
                    }
                }
            }
        }

        let words = parse_words(&code);
        if words.is_empty() {
            continue;
        }

        // Check program header line `O1234 (TITLE)`
        if program_number.is_none()
            && let Some((_, raw, _)) = words.iter().find(|(l, _, _)| *l == 'O')
        {
            program_number = Some(format!("O{raw}"));
            if program_title.is_none()
                && let Some(first_c) = comments.first()
            {
                program_title = Some(first_c.clone());
            }
        }

        // Block-level non-modal flags and parameters
        let mut is_g53_machine_coord = false;
        let mut is_g28_home = false;
        let mut is_g4_dwell = false;
        let mut is_m6 = false;
        let mut word_x: Option<f64> = None;
        let mut word_y: Option<f64> = None;
        let mut word_z: Option<f64> = None;
        let mut word_i: Option<f64> = None;
        let mut word_j: Option<f64> = None;
        let mut word_k: Option<f64> = None;
        let mut word_r: Option<f64> = None;
        let mut word_q: Option<f64> = None;
        let mut word_p: Option<(String, f64)> = None;
        let mut g_codes: Vec<(String, f64)> = Vec::new();
        let mut m_codes: Vec<u32> = Vec::new();
        let mut word_t: Option<u32> = None;
        let mut word_s: Option<f64> = None;
        let mut word_f: Option<f64> = None;

        for (letter, raw, val) in &words {
            match letter {
                'G' => g_codes.push((raw.clone(), *val)),
                'M' => m_codes.push(val.round().max(0.0) as u32),
                'T' => {
                    let tnum = val.round().max(0.0) as u32;
                    // Fanuc lathe tool format T0101 -> tool 1 offset 1
                    if raw.len() == 4 && !raw.contains('.') && tnum >= 100 {
                        has_turning_cues = true;
                        word_t = Some(tnum / 100);
                    } else if tnum > 0 {
                        word_t = Some(tnum);
                    }
                }
                'S' => word_s = Some(*val),
                'F' => word_f = Some(*val),
                'X' => word_x = Some(*val),
                'Y' => {
                    word_y = Some(*val);
                    has_milling_cues = true;
                }
                'Z' => word_z = Some(*val),
                'I' => word_i = Some(*val),
                'J' => word_j = Some(*val),
                'K' => word_k = Some(*val),
                'R' => word_r = Some(*val),
                'Q' => word_q = Some(*val),
                'P' => word_p = Some((raw.clone(), *val)),
                _ => {}
            }
        }

        // First process modal state G-codes (units, plane, positioning, work offsets, feed mode, cycles)
        let mut new_canned_code: Option<u32> = None;
        for (raw, val) in &g_codes {
            let code_int = val.trunc() as i32;
            let frac = (val - val.trunc()).abs();
            match (code_int, frac > 0.05) {
                (0, false) => {
                    motion_mode = MotionMode::Rapid;
                    canned = None;
                }
                (1, false) => {
                    motion_mode = MotionMode::Linear;
                    canned = None;
                }
                (2, false) => {
                    motion_mode = MotionMode::ArcCw;
                    canned = None;
                }
                (3, false) => {
                    motion_mode = MotionMode::ArcCcw;
                    canned = None;
                }
                (4, false) => is_g4_dwell = true,
                (17, false) => {
                    plane = Plane::Xy;
                    has_milling_cues = true;
                }
                (18, false) => plane = Plane::Xz,
                (19, false) => plane = Plane::Yz,
                (20, false) => {
                    if units_explicitly_set && units != NcUnits::Inch {
                        units_switched = true;
                    }
                    units = NcUnits::Inch;
                    units_explicitly_set = true;
                }
                (21, false) => {
                    if units_explicitly_set && units != NcUnits::Millimetre {
                        units_switched = true;
                    }
                    units = NcUnits::Millimetre;
                    units_explicitly_set = true;
                }
                (28, false) => is_g28_home = true,
                (53, false) => is_g53_machine_coord = true,
                (54..=59, false) => {
                    let label = format!("G{code_int}");
                    if work_offsets_set.insert(label.clone()) {
                        work_offsets.push(label);
                    }
                }
                (54, true) if raw.starts_with("54.1") => {
                    let p_num = word_p.as_ref().map_or(1, |(_, p)| p.round().max(1.0) as u32);
                    let label = format!("G54.1 P{p_num}");
                    if work_offsets_set.insert(label.clone()) {
                        work_offsets.push(label);
                    }
                }
                (154, false) => {
                    let p_num = word_p.as_ref().map_or(1, |(_, p)| p.round().max(1.0) as u32);
                    let label = format!("G154 P{p_num}");
                    if work_offsets_set.insert(label.clone()) {
                        work_offsets.push(label);
                    }
                }
                (73 | 74 | 76 | 81..=89, false) => {
                    new_canned_code = Some(code_int as u32);
                    has_milling_cues = true;
                }
                (80, false) => canned = None,
                (90, false) => absolute_mode = true,
                (91, false) => absolute_mode = false,
                (93, false) => feed_mode = FeedMode::Inverse,
                (94, false) => feed_mode = FeedMode::PerMinute,
                (95, false) => {
                    feed_mode = FeedMode::PerRev;
                    has_turning_cues = true;
                }
                (96, false) => has_turning_cues = true,
                _ => {}
            }
        }

        // Process M-codes
        for m in &m_codes {
            match *m {
                6 => is_m6 = true,
                7 | 8 | 88 => coolant_used = true,
                _ => {}
            }
        }

        // Process tool pre-selection and tool changes (`T1 M6` or pre-staging `T2` before next `M6`)
        if let Some(t) = word_t {
            let entry = tools.entry(t).or_insert_with(ToolAccum::new);
            if entry.comment.is_none()
                && let Some(c) = comments.first()
                && !c.to_ascii_uppercase().contains("SHA256")
            {
                entry.comment = Some(c.clone());
            }
            if is_m6 || has_turning_cues {
                current_tool = Some(t);
                pending_tool = None;
                entry.tool_changes += 1;
                tool_changes += 1;
                total_time_min += tool_change_min;
                entry.time_min += tool_change_min;
            } else {
                pending_tool = Some(t);
                // If no tool is active yet and this line has no M6, keep it pending until M6
                // (for Fanuc/Haas pre-staging). If a machine omits M6 entirely, handle below.
            }
        } else if is_m6 {
            if let Some(t) = pending_tool.take() {
                current_tool = Some(t);
                let entry = tools.entry(t).or_insert_with(ToolAccum::new);
                entry.tool_changes += 1;
                tool_changes += 1;
                total_time_min += tool_change_min;
                entry.time_min += tool_change_min;
            } else {
                tool_changes += 1;
                total_time_min += tool_change_min;
            }
        }

        // Process spindle RPM (`S`)
        if let Some(s) = word_s
            && s > 0.0
        {
            active_rpm = s;
            push_unique_f64(&mut all_rpms, s);
            if let Some(t) = current_tool.or(pending_tool) {
                push_unique_f64(&mut tools.entry(t).or_insert_with(ToolAccum::new).rpms, s);
            }
        }

        // Process feed rate (`F`)
        let scale = units.to_mm();
        if let Some(f) = word_f
            && f > 0.0
        {
            active_feed_program_units = f;
            push_unique_f64(&mut all_feeds, f);
            active_feed_mm_per_min = match feed_mode {
                FeedMode::PerMinute => f * scale,
                FeedMode::PerRev => f * scale * active_rpm.max(1.0),
                FeedMode::Inverse => fallback_feed,
            };
            if let Some(t) = current_tool.or(pending_tool) {
                push_unique_f64(&mut tools.entry(t).or_insert_with(ToolAccum::new).feeds, f);
            }
        }

        // Process G4 dwell
        if is_g4_dwell {
            if let Some((raw, p_val)) = &word_p {
                let dwell_sec = if raw.contains('.') {
                    *p_val
                } else if *p_val > 50.0 {
                    // Fanuc/Haas integer P is milliseconds (e.g. G4 P500 = 0.5 s)
                    *p_val / 1000.0
                } else {
                    *p_val
                };
                let dwell_min = dwell_sec.max(0.0) / 60.0;
                total_time_min += dwell_min;
                if let Some(t) = current_tool {
                    tools.entry(t).or_insert_with(ToolAccum::new).time_min += dwell_min;
                }
            }
            continue;
        }

        // Activate canned cycle if requested on this block
        if let Some(code) = new_canned_code {
            let z_mm = word_z.map_or(pos_mm[2], |z| {
                if absolute_mode { z * scale } else { pos_mm[2] + z * scale }
            });
            let r_mm = word_r.map_or(pos_mm[2], |r| {
                if absolute_mode { r * scale } else { pos_mm[2] + r * scale }
            });
            canned = Some(CannedCycle {
                code,
                z_mm,
                r_mm,
                peck_q_mm: word_q.map(|q| (q * scale).abs()).filter(|&q| q > 1e-6),
            });
        } else if let Some(ref mut cyc) = canned {
            if let Some(z) = word_z {
                cyc.z_mm = if absolute_mode { z * scale } else { pos_mm[2] + z * scale };
            }
            if let Some(r) = word_r {
                cyc.r_mm = if absolute_mode { r * scale } else { pos_mm[2] + r * scale };
            }
            if let Some(q) = word_q {
                let q_mm = (q * scale).abs();
                if q_mm > 1e-6 {
                    cyc.peck_q_mm = Some(q_mm);
                }
            }
        }

        let has_coord = word_x.is_some() || word_y.is_some() || word_z.is_some();
        if !has_coord && new_canned_code.is_none() {
            continue;
        }

        // Skip machine-coordinate homing retracts (G53 / G28) from workpiece envelope
        if is_g53_machine_coord || is_g28_home {
            if let Some(z) = word_z {
                let dz = if is_g28_home && !absolute_mode {
                    (z * scale).abs()
                } else {
                    (z * scale - pos_mm[2]).abs().min(500.0)
                };
                rapid_moves += 1;
                rapid_travel_mm += dz;
                let dt = dz / rapid_rate;
                total_time_min += dt;
                if let Some(t) = current_tool {
                    let e = tools.entry(t).or_insert_with(ToolAccum::new);
                    e.rapid_mm += dz;
                    e.time_min += dt;
                }
            }
            continue;
        }

        seen_first_motion = true;

        // If the program never emitted M6 but had a T word earlier, promote pending_tool
        if current_tool.is_none()
            && let Some(t) = pending_tool.take()
        {
            current_tool = Some(t);
        }

        // Compute target workpiece coordinate in mm
        let mut next_mm = pos_mm;
        for (axis, w) in [(0usize, word_x), (1, word_y), (2, word_z)] {
            if let Some(v) = w {
                let v_mm = v * scale;
                next_mm[axis] = if absolute_mode {
                    v_mm
                } else {
                    pos_mm[axis] + v_mm
                };
                pos_initialized[axis] = true;
            }
        }

        // Handle active canned drilling/tapping cycle
        if let Some(cyc) = canned {
            // Rapid in XY to hole center
            let xy_dist = (next_mm[0] - pos_mm[0]).hypot(next_mm[1] - pos_mm[1]);
            let r_drop = (pos_mm[2] - cyc.r_mm).abs();
            let depth = (cyc.r_mm - cyc.z_mm).abs();
            let feed_mm_min = effective_feed_mm_per_min(
                feed_mode,
                active_feed_program_units,
                active_feed_mm_per_min,
                active_rpm,
                scale,
                fallback_feed,
            );

            let (cut_dist, rapid_dist) = match cyc.code {
                83 | 73 => {
                    // Peck drilling: sum of peck plunges + rapid chip-break retracts
                    let peck = cyc.peck_q_mm.unwrap_or(depth.max(1.0));
                    let pecks = (depth / peck).ceil().max(1.0);
                    let extra_rapid = if cyc.code == 83 {
                        // Full retract to R plane between pecks
                        (pecks - 1.0) * depth
                    } else {
                        // Chip-break retract (~1 mm per peck)
                        (pecks - 1.0) * 2.0
                    };
                    (depth, xy_dist + r_drop + depth + extra_rapid)
                }
                84 | 74 => {
                    // Rigid tapping: feed in AND feed back out
                    (2.0 * depth, xy_dist + r_drop)
                }
                _ => {
                    // Standard G81/G82/G85 drill cycle: feed down, rapid out
                    (depth, xy_dist + r_drop + depth)
                }
            };

            let dt = (rapid_dist / rapid_rate) + (cut_dist / feed_mm_min);
            canned_cycle_hits += 1;
            rapid_travel_mm += rapid_dist;
            cutting_travel_mm += cut_dist;
            total_time_min += dt;

            let hole_bottom = [next_mm[0], next_mm[1], cyc.z_mm];
            record_work_pt(hole_bottom);
            if let Some(t) = current_tool {
                let e = tools.entry(t).or_insert_with(ToolAccum::new);
                e.rapid_mm += rapid_dist;
                e.cutting_mm += cut_dist;
                e.time_min += dt;
                e.record_z(cyc.z_mm);
            }
            pos_mm = [next_mm[0], next_mm[1], pos_mm[2].max(cyc.r_mm)];
            continue;
        }

        // Standard G0 / G1 / G2 / G3 move
        match motion_mode {
            MotionMode::Rapid => {
                let dist = if pos_initialized.iter().any(|&init| init) {
                    let dx = next_mm[0] - pos_mm[0];
                    let dy = next_mm[1] - pos_mm[1];
                    let dz = next_mm[2] - pos_mm[2];
                    (dx * dx + dy * dy + dz * dz).sqrt()
                } else {
                    0.0
                };
                let dt = dist / rapid_rate;
                rapid_moves += 1;
                rapid_travel_mm += dist;
                total_time_min += dt;
                if let Some(t) = current_tool {
                    let e = tools.entry(t).or_insert_with(ToolAccum::new);
                    e.rapid_mm += dist;
                    e.time_min += dt;
                }
            }
            MotionMode::Linear => {
                let dx = next_mm[0] - pos_mm[0];
                let dy = next_mm[1] - pos_mm[1];
                let dz = next_mm[2] - pos_mm[2];
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                let dt = if feed_mode == FeedMode::Inverse && active_feed_program_units > 0.0 {
                    1.0 / active_feed_program_units
                } else {
                    let feed_mm_min = effective_feed_mm_per_min(
                        feed_mode,
                        active_feed_program_units,
                        active_feed_mm_per_min,
                        active_rpm,
                        scale,
                        fallback_feed,
                    );
                    dist / feed_mm_min
                };
                linear_cut_moves += 1;
                cutting_travel_mm += dist;
                total_time_min += dt;
                record_work_pt(pos_mm);
                record_work_pt(next_mm);
                if let Some(t) = current_tool {
                    let e = tools.entry(t).or_insert_with(ToolAccum::new);
                    e.cutting_mm += dist;
                    e.time_min += dt;
                    e.record_z(next_mm[2]);
                }
            }
            MotionMode::ArcCw | MotionMode::ArcCcw => {
                let dist = arc_length_3d(
                    pos_mm,
                    next_mm,
                    [
                        word_i.map(|v| v * scale),
                        word_j.map(|v| v * scale),
                        word_k.map(|v| v * scale),
                    ],
                    word_r.map(|v| v * scale),
                    plane,
                    motion_mode == MotionMode::ArcCw,
                );
                let dt = if feed_mode == FeedMode::Inverse && active_feed_program_units > 0.0 {
                    1.0 / active_feed_program_units
                } else {
                    let feed_mm_min = effective_feed_mm_per_min(
                        feed_mode,
                        active_feed_program_units,
                        active_feed_mm_per_min,
                        active_rpm,
                        scale,
                        fallback_feed,
                    );
                    dist / feed_mm_min
                };
                arc_moves += 1;
                cutting_travel_mm += dist;
                total_time_min += dt;
                record_work_pt(pos_mm);
                record_work_pt(next_mm);
                if let Some(t) = current_tool {
                    let e = tools.entry(t).or_insert_with(ToolAccum::new);
                    e.cutting_mm += dist;
                    e.time_min += dt;
                    e.record_z(next_mm[2]);
                }
            }
        }
        pos_mm = next_mm;
    }

    let program_sha256 = format!("{:x}", hasher.finalize());
    let program_kind = if has_turning_cues && !has_milling_cues {
        NcProgramKind::Turning
    } else if has_milling_cues || !tools.is_empty() {
        NcProgramKind::Milling
    } else {
        NcProgramKind::Unknown
    };

    let has_any_motion =
        rapid_moves + linear_cut_moves + arc_moves + canned_cycle_hits > 0;
    let setup_count = if !work_offsets.is_empty() {
        work_offsets.len()
    } else if has_any_motion {
        1
    } else {
        0
    };

    let min_spindle_rpm = all_rpms.iter().copied().reduce(f64::min);
    let max_spindle_rpm = all_rpms.iter().copied().reduce(f64::max);
    let min_feed_rate = all_feeds.iter().copied().reduce(f64::min);
    let max_feed_rate = all_feeds.iter().copied().reduce(f64::max);

    let tool_list: Vec<NcToolInfo> = tools
        .into_iter()
        .map(|(tool_number, acc)| NcToolInfo {
            tool_number,
            comment: acc.comment,
            tool_changes: acc.tool_changes,
            spindle_rpms: acc.rpms,
            feed_rates: acc.feeds,
            min_z_mm: acc.min_z_mm,
            max_z_mm: acc.max_z_mm,
            min_z_in: acc.min_z_mm.map(|v| v / MM_PER_INCH),
            max_z_in: acc.max_z_mm.map(|v| v / MM_PER_INCH),
            rapid_travel_mm: acc.rapid_mm,
            cutting_travel_mm: acc.cutting_mm,
            estimated_time_min: acc.time_min,
        })
        .collect();

    let total_travel_mm = rapid_travel_mm + cutting_travel_mm;
    Ok(NcProgramAnalysis {
        program_number,
        program_title,
        program_sha256,
        program_kind,
        units,
        units_switched,
        work_offsets,
        setup_count,
        tools: tool_list,
        tool_changes,
        spindle_rpms: all_rpms,
        min_spindle_rpm,
        max_spindle_rpm,
        feed_rates: all_feeds,
        min_feed_rate,
        max_feed_rate,
        coolant_used,
        rapid_moves,
        linear_cut_moves,
        arc_moves,
        canned_cycle_hits,
        rapid_travel_mm,
        rapid_travel_in: rapid_travel_mm / MM_PER_INCH,
        cutting_travel_mm,
        cutting_travel_in: cutting_travel_mm / MM_PER_INCH,
        total_travel_mm,
        total_travel_in: total_travel_mm / MM_PER_INCH,
        estimated_cycle_time_min: total_time_min,
        estimated_cycle_time_sec: total_time_min * 60.0,
        work_min_mm,
        work_max_mm,
        work_min_in: work_min_mm.map(|a| a.map(|v| v / MM_PER_INCH)),
        work_max_in: work_max_mm.map(|a| a.map(|v| v / MM_PER_INCH)),
        embedded_cad_sha256,
        header_comments,
        line_count,
    })
}

fn effective_feed_mm_per_min(
    mode: FeedMode,
    feed_prog: f64,
    cached_mm_min: f64,
    rpm: f64,
    scale: f64,
    fallback: f64,
) -> f64 {
    if cached_mm_min > 0.0 {
        match mode {
            FeedMode::PerMinute => feed_prog * scale,
            FeedMode::PerRev => (feed_prog * scale * rpm.max(1.0)).max(1e-3),
            FeedMode::Inverse => fallback,
        }
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAAS_PROGRAM: &str = r#"%
O01234 (BRACKET REV B - OP10 & OP20)
(CAD_SHA256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef)
(T1 D=0.500 CR=0. - ZMIN=-0.750 - 3FL CARBIDE FLAT END MILL)
(T2 D=0.257 CR=0. TAPER=118DEG - ZMIN=-0.850 - F DRILL)
G90 G94 G17
G20
G53 G0 Z0.
(OP10 FACING & CONTOUR)
T1 M6
S8000 M3
G54
M8
G0 X0. Y0.
G43 Z1. H1
G1 Z-0.1 F20.
G1 X4.0 F40.
G2 X4.5 Y-0.5 I0. J-0.5 F30.
G1 Y-2.0 F40.
G0 Z1.
(OP20 FLIP & DRILL)
T2 M6
S3500 M3
G55
G0 X1. Y1.
G83 X1. Y1. Z-0.85 R0.1 Q0.2 F12.
X3. Y1.
G80
G53 G0 Z0.
M9
M30
%
"#;

    #[test]
    fn parses_haas_mill_program_tools_offsets_travel_time_and_staleness() {
        let report = parse_nc_str(HAAS_PROGRAM, &NcAnalysisOptions::default()).unwrap();

        assert_eq!(report.program_number.as_deref(), Some("O01234"));
        assert_eq!(report.program_title.as_deref(), Some("BRACKET REV B - OP10 & OP20"));
        assert_eq!(report.units, NcUnits::Inch);
        assert_eq!(report.program_kind, NcProgramKind::Milling);
        assert!(!report.units_switched);
        assert!(report.coolant_used);

        assert_eq!(report.work_offsets, vec!["G54", "G55"]);
        assert_eq!(report.setup_count, 2);

        assert_eq!(report.tools.len(), 2);
        assert_eq!(report.tool_changes, 2);
        assert_eq!(report.tools[0].tool_number, 1);
        assert!(
            report.tools[0]
                .comment
                .as_deref()
                .unwrap_or("")
                .contains("FLAT END MILL")
        );
        assert_eq!(report.tools[0].spindle_rpms, vec![8000.0]);
        assert_eq!(report.tools[1].tool_number, 2);
        assert!(
            report.tools[1]
                .comment
                .as_deref()
                .unwrap_or("")
                .contains("F DRILL")
        );
        assert_eq!(report.tools[1].spindle_rpms, vec![3500.0]);
        assert!((report.tools[1].min_z_in.unwrap() - (-0.85)).abs() < 1e-6);

        assert_eq!(report.min_spindle_rpm, Some(3500.0));
        assert_eq!(report.max_spindle_rpm, Some(8000.0));
        assert_eq!(report.min_feed_rate, Some(12.0));
        assert_eq!(report.max_feed_rate, Some(40.0));

        assert_eq!(report.arc_moves, 1);
        assert_eq!(report.canned_cycle_hits, 2);
        // Cutting travel: 1.1 (Z plunge) + 4.0 (X) + pi/2*0.5 (arc ~0.7854) + 1.5 (Y) + 2*0.95 (drill holes) ~= 9.2854 in
        assert!(
            (report.cutting_travel_in - (1.1 + 4.0 + std::f64::consts::FRAC_PI_2 * 0.5 + 1.5 + 1.9))
                .abs()
                < 1e-3,
            "cutting_travel_in = {}",
            report.cutting_travel_in
        );
        assert!(report.rapid_travel_in > 2.0);
        assert!(report.estimated_cycle_time_min > 0.5 && report.estimated_cycle_time_min < 10.0);

        // CAD SHA-256 staleness verification
        let fresh = report.check_cad_staleness(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
        assert_eq!(fresh.status, CadStalenessStatus::Fresh);

        let stale = report.check_cad_staleness(
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        );
        assert_eq!(stale.status, CadStalenessStatus::Stale);
    }

    #[test]
    fn parses_metric_fanuc_program_without_spaces_and_extended_offsets() {
        let gcode = "O2000\nG21G90G17\nT3M6\nS12000M3\nG54.1P12\nG0X0Y0Z10\nG1Z-2F500\nG1X100F1200\nM30\n";
        let report = parse_nc_str(gcode, &NcAnalysisOptions::default()).unwrap();
        assert_eq!(report.units, NcUnits::Millimetre);
        assert_eq!(report.work_offsets, vec!["G54.1 P12"]);
        assert_eq!(report.setup_count, 1);
        assert_eq!(report.tools.len(), 1);
        assert_eq!(report.tools[0].tool_number, 3);
        assert!((report.cutting_travel_mm - 112.0).abs() < 1e-6);
        assert_eq!(
            report.check_cad_staleness("abcd").status,
            CadStalenessStatus::MissingEmbeddedDigest
        );
    }
}

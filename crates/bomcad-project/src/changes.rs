use crate::types::{ChangeEntry, ChangeMark, ChangeView};
use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn re_id() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,119}$").unwrap())
}

fn re_file() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,119}$").unwrap())
}

fn re_stamp() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})-(\d{2})(\d{2})(?:-|$)").unwrap())
}

fn re_when() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2})(?::(\d{2}))?)?").unwrap())
}

fn re_sha() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[0-9a-f]{7,40}$").unwrap())
}

fn re_model() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_./-]*$").unwrap())
}

fn is_supported_image(file: &str) -> bool {
    let low = file.to_ascii_lowercase();
    low.ends_with(".webp")
        || low.ends_with(".png")
        || low.ends_with(".jpg")
        || low.ends_with(".jpeg")
}

/// Parses `---` YAML-lite frontmatter key-value lines matching `updates.js::parseFrontmatter`.
pub fn parse_frontmatter(src: &str) -> (HashMap<String, String>, String) {
    let mut meta = HashMap::new();
    let stripped = src
        .strip_prefix("---\r\n")
        .or_else(|| src.strip_prefix("---\n"));
    let Some(rest) = stripped else {
        return (meta, src.to_string());
    };
    let mut offset = 0usize;
    let mut found_end = None;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" {
            found_end = Some(offset + line.len());
            break;
        }
        if let Some((k, v)) = trimmed.trim().split_once(':') {
            let key = k.trim();
            if !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_')
            {
                meta.insert(key.to_string(), v.trim().to_string());
            }
        }
        offset += line.len();
    }
    match found_end {
        Some(end) => (meta, rest[end..].to_string()),
        None => {
            meta.clear();
            (meta, src.to_string())
        }
    }
}

/// Converts a calendar date/time to a sortable timestamp integer (seconds since epoch approx).
fn sortable_when(date: &str, id: &str) -> i64 {
    let parse_ymd_hm = |y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64| -> i64 {
        // Exact Howard Hinnant days-from-civil
        let y_adj = if mo <= 2 { y - 1 } else { y };
        let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
        let yoe = y_adj - era * 400;
        let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        days * 86_400 + h * 3600 + mi * 60 + s
    };

    if let Some(c) = re_when().captures(date) {
        let y: i64 = c[1].parse().unwrap_or(0);
        let mo: i64 = c[2].parse().unwrap_or(1);
        let d: i64 = c[3].parse().unwrap_or(1);
        let h: i64 = c.get(4).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let mi: i64 = c.get(5).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let s: i64 = c.get(6).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        // Handle optional timezone offset `+HH:MM` / `-HH:MM`
        let tz_offset_secs = parse_tz_offset_secs(date);
        return parse_ymd_hm(y, mo, d, h, mi, s) - tz_offset_secs;
    }
    if let Some(c) = re_stamp().captures(id) {
        let y: i64 = c[1].parse().unwrap_or(0);
        let mo: i64 = c[2].parse().unwrap_or(1);
        let d: i64 = c[3].parse().unwrap_or(1);
        let h: i64 = c[4].parse().unwrap_or(0);
        let mi: i64 = c[5].parse().unwrap_or(0);
        return parse_ymd_hm(y, mo, d, h, mi, 0);
    }
    0
}

fn parse_tz_offset_secs(date: &str) -> i64 {
    if date.len() < 16 {
        return 0;
    }
    let tail = &date[10..];
    for (sign_ch, mult) in [('+', 1i64), ('-', -1i64)] {
        if let Some(pos) = tail.rfind(sign_ch) {
            let tz = &tail[pos + 1..];
            if let Some((hh, mm)) = tz.split_once(':')
                && let (Ok(h), Ok(m)) = (hh.parse::<i64>(), mm.parse::<i64>())
            {
                return mult * (h * 3600 + m * 60);
            }
        }
    }
    0
}

fn display_date_of(date: &str, id: &str) -> String {
    let caps = re_when().captures(date).or_else(|| re_stamp().captures(id));
    let Some(c) = caps else {
        return String::new();
    };
    let month: usize = c[2].parse().unwrap_or(0);
    if !(1..=12).contains(&month) {
        return String::new();
    }
    let day: u32 = c[3].parse().unwrap_or(1);
    let year = &c[1];
    match (c.get(4), c.get(5)) {
        (Some(h), Some(m)) => format!("{} {}, {} · {}:{}", MONTHS[month - 1], day, year, h.as_str(), m.as_str()),
        _ => format!("{} {}, {}", MONTHS[month - 1], day, year),
    }
}

fn title_from_id(id: &str) -> String {
    let stripped = re_stamp().replace(id, "");
    let words = stripped.replace('-', " ").trim().to_string();
    let s = if words.is_empty() { id.to_string() } else { words };
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

fn parse_usable_view(dir: &Path, v: &serde_json::Value) -> Option<ChangeView> {
    let obj = v.as_object()?;
    let width = obj.get("width")?.as_f64()?.round();
    let height = obj.get("height")?.as_f64()?.round();
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    let before = obj.get("before")?.as_str()?;
    let after = obj.get("after")?.as_str()?;
    for f in [before, after] {
        if !re_file().is_match(f) || f.contains("..") || !is_supported_image(f) {
            return None;
        }
        if !dir.join(f).is_file() {
            return None;
        }
    }
    let mut marks = Vec::new();
    if let Some(arr) = obj.get("marks").and_then(|m| m.as_array()) {
        for m in arr {
            let Some(x) = m.get("x").and_then(|n| n.as_f64()) else {
                continue;
            };
            let Some(y) = m.get("y").and_then(|n| n.as_f64()) else {
                continue;
            };
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            let r = m
                .get("r")
                .and_then(|n| n.as_f64())
                .filter(|&rv| rv.is_finite() && rv > 0.0);
            let label = m
                .get("label")
                .and_then(|s| s.as_str())
                .map(|s| truncate_chars(s, 120))
                .unwrap_or_default();
            marks.push(ChangeMark { x, y, r, label });
        }
    }
    Some(ChangeView {
        name: obj
            .get("name")
            .and_then(|s| s.as_str())
            .map(|s| truncate_chars(s, 120))
            .unwrap_or_default(),
        caption: obj
            .get("caption")
            .and_then(|s| s.as_str())
            .map(|s| truncate_chars(s, 400))
            .unwrap_or_default(),
        before: before.to_string(),
        after: after.to_string(),
        before_path: dir.join(before).to_string_lossy().to_string(),
        after_path: dir.join(after).to_string_lossy().to_string(),
        width: width as u32,
        height: height as u32,
        marks,
    })
}

/// Reads all change entries under `<project_root>/changes`, sorted newest first.
pub fn discover_changes(project_root: &Path) -> Vec<ChangeEntry> {
    let changes_dir = project_root.join("changes");
    let Ok(entries) = fs::read_dir(&changes_dir) else {
        return Vec::new();
    };

    let mut parsed: Vec<(i64, ChangeEntry)> = Vec::new();
    for ent in entries.flatten() {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let id = ent.file_name().to_string_lossy().to_string();
        if !re_id().is_match(&id) {
            continue;
        }
        let dir = ent.path();
        let entry_path = dir.join("entry.md");
        let Ok(src) = fs::read_to_string(&entry_path) else {
            continue;
        };
        let (meta, body) = parse_frontmatter(&src);

        let mut views = Vec::new();
        if let Ok(views_text) = fs::read_to_string(dir.join("views.json"))
            && let Ok(doc) = serde_json::from_str::<serde_json::Value>(&views_text)
            && let Some(arr) = doc.get("views").and_then(|v| v.as_array())
        {
            for v in arr {
                if let Some(uv) = parse_usable_view(&dir, v) {
                    views.push(uv);
                }
            }
        }

        let date = meta.get("date").cloned().unwrap_or_default();
        let when = sortable_when(&date, &id);
        let display_date = display_date_of(&date, &id);
        let title = meta
            .get("title")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| title_from_id(&id));
        let lede = meta.get("lede").cloned().unwrap_or_default();
        let commits: Vec<String> = meta
            .get("commit")
            .map(|c| {
                c.split(|ch: char| ch.is_whitespace() || ch == ',')
                    .filter(|tok| re_sha().is_match(tok))
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let model_path = meta
            .get("model")
            .filter(|m| re_model().is_match(m) && !m.contains(".."))
            .cloned();

        parsed.push((
            when,
            ChangeEntry {
                id,
                title,
                lede,
                date,
                display_date,
                commits,
                model_path,
                body_markdown: body,
                views,
            },
        ));
    }

    parsed.sort_by(|(wa, a), (wb, b)| wb.cmp(wa).then_with(|| b.id.cmp(&a.id)));
    parsed.into_iter().map(|(_, e)| e).collect()
}

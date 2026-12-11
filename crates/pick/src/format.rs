//! Typed picks and the exact text they are written as.
use crate::math::{V3, length, sub, unit};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

/// The largest coordinate a pick may carry, in millimetres. Larger numbers are refused so
/// every writer prints them as plain decimals.
pub const LIMIT: f64 = 1e9;

/// Labels that name a line's kind and so cannot label a geometric pick.
pub const RESERVED: [&str; 6] = ["file", "solid", "view", "sources", "click", "box"];

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Via {
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub op: Option<String>,
}

/// One record of what made a face, as the viewer showed it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Source {
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub op: Option<String>,
    #[serde(default)]
    pub via: Option<Via>,
}

/// One line of pick text, typed.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Pick {
    /// A straight edge from `a` to `b`.
    Straight {
        a: V3,
        b: V3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// A circular arc from `a` to `b` about `center`, turning about `axis`.
    Arc {
        a: V3,
        b: V3,
        center: V3,
        axis: V3,
        r: f64,
        length: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// A closed circular edge.
    Circle {
        center: V3,
        d: f64,
        axis: V3,
        circumference: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// A flat face: its normal and one point on it.
    Plane {
        n: V3,
        thru: V3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// A cylindrical face: radius, a point on its axis and the axis direction.
    Cylinder {
        r: f64,
        axis: V3,
        dir: V3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// Any other face, named by one point on it.
    Curved {
        near: V3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// A point.
    Click {
        point: V3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// The face a point lies on.
    Face {
        point: V3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// The surface inside an axis-aligned box given by two opposite corners.
    Box {
        lo: V3,
        hi: V3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// The side to look from, in degrees.
    View { az: f64, el: f64 },
    /// A solid the picks lie on.
    Solid { name: String },
    /// What made the face of the pick on the line before.
    Sources { records: Vec<Option<Source>> },
}

impl Pick {
    pub fn kind(&self) -> &'static str {
        match self {
            Pick::Straight { .. } => "straight",
            Pick::Arc { .. } => "arc",
            Pick::Circle { .. } => "circle",
            Pick::Plane { .. } => "plane",
            Pick::Cylinder { .. } => "cylinder",
            Pick::Curved { .. } => "curved",
            Pick::Click { .. } => "click",
            Pick::Face { .. } => "face",
            Pick::Box { .. } => "box",
            Pick::View { .. } => "view",
            Pick::Solid { .. } => "solid",
            Pick::Sources { .. } => "sources",
        }
    }

    /// True for the kinds that point at geometry (everything but `view`, `solid`, `sources`).
    pub fn locates(&self) -> bool {
        !matches!(self, Pick::View { .. } | Pick::Solid { .. } | Pick::Sources { .. })
    }
}

/// A whole pick text: an optional file line, then one line per pick.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Compose {
    /// The file the picks were taken off, as the viewer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub picks: Vec<Pick>,
}

/// A length or coordinate: three decimals, half away from zero, never `-0.000`.
pub fn fnum(value: f64) -> String {
    let mut text = format!("{value:.3}");
    let sixteenths = value * 16.;
    if sixteenths.fract() == 0. && (sixteenths.abs() % 2.) == 1. {
        // An odd number of sixteenths is the only binary value that ends in exactly 5 at the
        // fourth decimal; `{:.3}` rounds that tie to even, the grammar rounds it away from zero.
        let exact = format!("{:.4}", value.abs());
        let digits: u64 = exact.replace('.', "").parse().unwrap_or(0);
        let rounded = digits / 10 + 1;
        let sign = if value < 0. { "-" } else { "" };
        text = format!("{sign}{}.{:03}", rounded / 1000, rounded % 1000);
    }
    if text == "-0.000" { "0.000".into() } else { text }
}

/// An angle in degrees: rounded as [`fnum`], then trailing zeros and a bare point dropped.
pub fn fdeg(value: f64) -> String {
    let text = fnum(value);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" || text.is_empty() { "0".into() } else { text.into() }
}

pub fn fpt(point: V3) -> String {
    format!("x={} y={} z={}", fnum(point[0]), fnum(point[1]), fnum(point[2]))
}

fn number(value: f64, what: &str) -> Result<()> {
    ensure!(value.is_finite(), "{what} must be a finite number");
    ensure!(value.abs() <= LIMIT, "{what} is beyond {LIMIT} mm");
    Ok(())
}

fn point(value: &V3, what: &str) -> Result<()> {
    for v in value {
        number(*v, what)?;
    }
    Ok(())
}

fn label<'a>(label: &'a Option<String>, default: &'a str) -> Result<&'a str> {
    let Some(label) = label.as_deref() else { return Ok(default) };
    ensure!(is_label(label), "label {label:?} must be a letter followed by letters, digits, - or _");
    ensure!(!RESERVED.contains(&label), "label {label:?} is reserved for its own line kind");
    Ok(label)
}

pub fn is_label(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn said(line: String, text: &Option<String>) -> Result<String> {
    let Some(text) = text.as_deref().map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(line);
    };
    ensure!(
        !text.contains(['"', '\u{201c}', '\u{201d}', '\n', '\r']),
        "the words {text:?} cannot hold a quote mark or a line break"
    );
    Ok(format!("{line} \"{text}\""))
}

fn plain(text: &str, what: &str) -> Result<()> {
    ensure!(!text.trim().is_empty(), "{what} is empty");
    ensure!(text.trim() == text, "{what} {text:?} starts or ends with a space");
    ensure!(!text.contains(['\n', '\r']), "{what} {text:?} holds a line break");
    Ok(())
}

fn record_part(text: &Option<String>, what: &str) -> Result<Option<String>> {
    let Some(text) = text.as_deref().filter(|t| !t.is_empty()) else { return Ok(None) };
    plain(text, what)?;
    ensure!(
        !text.contains('·') && !text.contains(';') && !text.contains(" at ") && !text.starts_with("via "),
        "{what} {text:?} cannot hold `·`, `;`, ` at ` or start with `via `"
    );
    ensure!(
        text != "unknown source" && text != "unknown provenance",
        "{what} {text:?} is a phrase the grammar reserves"
    );
    Ok(Some(text.to_owned()))
}

/// The text of one `sources:` record.
pub fn record(record: &Option<Source>) -> Result<String> {
    let Some(record) = record else { return Ok("unknown provenance".into()) };
    let src = |s: Option<String>| s.unwrap_or_else(|| "unknown source".into());
    let mut line = src(record_part(&record.src, "source")?);
    if let Some(op) = record_part(&record.op, "operation")? {
        line.push_str(&format!(" · {op}"));
    }
    if let Some(via) = &record.via {
        line.push_str(" · via ");
        if let Some(op) = record_part(&via.op, "via operation")? {
            line.push_str(&format!("{op} at "));
        }
        line.push_str(&src(record_part(&via.src, "via source")?));
    }
    Ok(line)
}

/// The text of one pick line.
pub fn format(pick: &Pick) -> Result<String> {
    Ok(match pick {
        Pick::Straight { a, b, label: l, text } => {
            point(a, "a")?;
            point(b, "b")?;
            said(
                format!(
                    "{}: {} → {} · len {} · straight · dir {}",
                    label(l, "edge")?,
                    fpt(*a),
                    fpt(*b),
                    fnum(length(sub(*b, *a))),
                    fpt(unit(sub(*b, *a)))
                ),
                text,
            )?
        }
        Pick::Arc { a, b, center, axis, r, length, label: l, text } => {
            point(a, "a")?;
            point(b, "b")?;
            point(center, "center")?;
            point(axis, "axis")?;
            number(*r, "r")?;
            number(*length, "length")?;
            said(
                format!(
                    "{}: {} → {} · len {} · arc r={} · center {} · axis {}",
                    label(l, "edge")?,
                    fpt(*a),
                    fpt(*b),
                    fnum(*length),
                    fnum(*r),
                    fpt(*center),
                    fpt(*axis)
                ),
                text,
            )?
        }
        Pick::Circle { center, d, axis, circumference, label: l, text } => {
            point(center, "center")?;
            point(axis, "axis")?;
            number(*d, "d")?;
            number(*circumference, "circumference")?;
            said(
                format!(
                    "{}: circle ⌀{} · center {} · circumference {} · axis {}",
                    label(l, "edge")?,
                    fnum(*d),
                    fpt(*center),
                    fnum(*circumference),
                    fpt(*axis)
                ),
                text,
            )?
        }
        Pick::Plane { n, thru, label: l, text } => {
            point(n, "n")?;
            point(thru, "thru")?;
            said(format!("{}: plane · n {} · thru {}", label(l, "face")?, fpt(*n), fpt(*thru)), text)?
        }
        Pick::Cylinder { r, axis, dir, label: l, text } => {
            number(*r, "r")?;
            point(axis, "axis")?;
            point(dir, "dir")?;
            said(
                format!(
                    "{}: cylinder · r={} · axis {} · dir {}",
                    label(l, "face")?,
                    fnum(*r),
                    fpt(*axis),
                    fpt(*dir)
                ),
                text,
            )?
        }
        Pick::Curved { near, label: l, text } => {
            point(near, "near")?;
            said(format!("{}: curved · near {}", label(l, "face")?, fpt(*near)), text)?
        }
        Pick::Click { point: p, text } => {
            point(p, "point")?;
            said(format!("click: {}", fpt(*p)), text)?
        }
        Pick::Face { point: p, text } => {
            point(p, "point")?;
            said(format!("face: {}", fpt(*p)), text)?
        }
        Pick::Box { lo, hi, text } => {
            point(lo, "lo")?;
            point(hi, "hi")?;
            said(format!("box: {} to {}", fpt(*lo), fpt(*hi)), text)?
        }
        Pick::View { az, el } => {
            number(*az, "az")?;
            number(*el, "el")?;
            format!("view: az={} el={}", fdeg(*az), fdeg(*el))
        }
        Pick::Solid { name } => {
            plain(name, "solid name")?;
            format!("solid: {name}")
        }
        Pick::Sources { records } => {
            let records = if records.is_empty() { vec![None] } else { records.clone() };
            let mut parts = Vec::new();
            for r in &records {
                parts.push(record(r)?);
            }
            format!("sources: {}", parts.join("; "))
        }
    })
}

/// Typed picks to pick text: lines joined by `\n`, no trailing newline.
pub fn compose(request: &Compose) -> Result<String> {
    let mut lines = Vec::new();
    if let Some(file) = &request.file {
        plain(file, "file")?;
        lines.push(format!("file: {file}"));
    }
    let mut after_pick = false;
    let mut views = 0;
    for (i, pick) in request.picks.iter().enumerate() {
        match pick {
            Pick::Sources { .. } if !after_pick => {
                bail!("pick {}: a sources line must follow a pick line", i + 1)
            }
            Pick::View { .. } => {
                views += 1;
                ensure!(views == 1, "pick {}: a text holds one view line at most", i + 1);
            }
            _ => {}
        }
        after_pick = pick.locates();
        lines.push(format(pick).map_err(|e| anyhow::anyhow!("pick {} ({}): {e}", i + 1, pick.kind()))?);
    }
    ensure!(!lines.is_empty(), "nothing to compose: no file and no picks");
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_is_half_away_from_zero() {
        assert_eq!(fnum(0.0625), "0.063");
        assert_eq!(fnum(-0.0625), "-0.063");
        assert_eq!(fnum(0.1875), "0.188");
        assert_eq!(fnum(1.0005), "1.000");
        assert_eq!(fnum(-0.0004), "0.000");
        assert_eq!(fnum(2.5), "2.500");
        assert_eq!(fdeg(-0.0), "0");
        assert_eq!(fdeg(12.5), "12.5");
        assert_eq!(fdeg(-70.), "-70");
    }

    #[test]
    fn nonfinite_and_huge_numbers_are_refused() {
        assert!(format(&Pick::Click { point: [f64::NAN, 0., 0.], text: None }).is_err());
        assert!(format(&Pick::View { az: 0., el: f64::INFINITY }).is_err());
        assert!(format(&Pick::Click { point: [2e9, 0., 0.], text: None }).is_err());
    }

    #[test]
    fn labels_and_words_are_checked() {
        let plane = |label: &str| Pick::Plane { n: [0., 0., 1.], thru: [0.; 3], label: Some(label.into()), text: None };
        assert!(format(&plane("faceA")).is_ok());
        assert!(format(&plane("click")).is_err());
        assert!(format(&plane("two words")).is_err());
        assert!(format(&Pick::Click { point: [0.; 3], text: Some("say \"hi\"".into()) }).is_err());
    }

    #[test]
    fn sources_follow_a_pick_and_one_view_at_most() {
        let sources = Pick::Sources { records: vec![None] };
        assert!(compose(&Compose { file: None, picks: vec![sources.clone()] }).is_err());
        let view = Pick::View { az: 0., el: 0. };
        assert!(compose(&Compose { file: None, picks: vec![view.clone(), view] }).is_err());
    }
}

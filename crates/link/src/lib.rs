//! Links that open a view of a project in the app.
//!
//! [`LINKS.md`](../LINKS.md) is the grammar. A view travels between the engine, the command line
//! and the app as a JSON object (`{"view": "3d", "name": "bracket", "highlight": ["motor"]}`);
//! [`parse`] reads a link into that object and [`format`] writes the object back as a link, in
//! canonical form. Either refuses with a reason a person can act on.
//!
//! The cases in `fixtures/links.json` hold every writer of links (this crate, the app, the web
//! viewer) to one form: each writes a case's `link` (and `direct`) from its `view` byte for byte,
//! and reads each back to the same `view`. `fixtures/accepted.json` lists other spellings a reader
//! accepts, with the view each reads to and the canonical link a writer then writes.
//! `fixtures/refused.json` lists links a reader refuses, with the reason it gives.

use serde_json::{Map, Value, json};
use std::fmt;

/// The web carrier: the form to hand to a person.
pub const WEB: &str = "https://bomcad.com/open#";
/// The direct carrier: straight to the app.
pub const DIRECT: &str = "bomcad:";
/// Other spellings a reader accepts for the web carrier.
const ALSO: [&str; 3] = ["http://bomcad.com/open#", "https://www.bomcad.com/open#", "bomcad://open#"];

/// Every view a link can name, in the order of `LINKS.md`.
pub const VIEWS: [&str; 9] = ["3d", "print", "fit", "check", "change", "guide", "cost", "build", "parts"];
const NAMED: [&str; 3] = ["3d", "print", "fit"];
const UNNAMED: [&str; 1] = ["cost"];

/// Why a link or a view was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn refuse<T>(reason: impl Into<String>) -> Result<T, Refused> {
    Err(Refused(reason.into()))
}

/// Which form a link is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carrier {
    Web,
    Direct,
}

impl Carrier {
    pub fn parse(text: &str) -> Option<Carrier> {
        match text {
            "web" => Some(Carrier::Web),
            "direct" => Some(Carrier::Direct),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    /// An absolute folder path.
    Folder,
    Text,
    /// One of these words; the default is left out.
    Choice(&'static [&'static str], Option<&'static str>),
    /// `x,y,z` in mm.
    Point,
    /// `x,y,z`, not all zero.
    Direction,
    /// A length above 0, in mm.
    Length,
    Globs,
    Section,
    Clip,
    /// `1` or `0`, with its default.
    Switch(bool),
    Picks,
    /// A whole number from 1, with its default.
    Count(Option<u64>),
    Seconds,
    /// `previous`, or the first 8 to 64 lowercase hex digits of a version's digest.
    Version,
    /// A share of the frame's width from 0 to 1, with its default.
    Share(f64),
}

struct Opt {
    key: &'static str,
    kind: Kind,
    /// The views that take it; empty for every view.
    views: &'static [&'static str],
}

const MODEL: &[&str] = &["3d", "print", "fit"];
const CAMERAS: &[&str] = &["front", "back", "left", "right", "top", "bottom", "iso"];

/// Every option, in canonical order.
const OPTIONS: &[Opt] = &[
    Opt { key: "in", kind: Kind::Folder, views: &[] },
    Opt { key: "project", kind: Kind::Text, views: &[] },
    Opt { key: "camera", kind: Kind::Choice(CAMERAS, None), views: MODEL },
    Opt { key: "cam", kind: Kind::Direction, views: MODEL },
    Opt { key: "up", kind: Kind::Direction, views: MODEL },
    Opt { key: "target", kind: Kind::Point, views: MODEL },
    Opt { key: "distance", kind: Kind::Length, views: MODEL },
    Opt { key: "span", kind: Kind::Length, views: MODEL },
    Opt { key: "only", kind: Kind::Globs, views: MODEL },
    Opt { key: "hide", kind: Kind::Globs, views: MODEL },
    Opt { key: "xray", kind: Kind::Globs, views: MODEL },
    Opt { key: "ghost", kind: Kind::Globs, views: MODEL },
    Opt { key: "highlight", kind: Kind::Globs, views: MODEL },
    Opt { key: "select", kind: Kind::Globs, views: MODEL },
    Opt { key: "section", kind: Kind::Section, views: MODEL },
    Opt { key: "clip", kind: Kind::Clip, views: MODEL },
    Opt { key: "edges", kind: Kind::Switch(true), views: MODEL },
    Opt { key: "rulers", kind: Kind::Switch(false), views: MODEL },
    Opt { key: "pick", kind: Kind::Picks, views: MODEL },
    Opt { key: "compare", kind: Kind::Choice(&["wipe", "difference", "flip"], None), views: &["3d"] },
    Opt { key: "was", kind: Kind::Version, views: &["3d"] },
    Opt { key: "wipe", kind: Kind::Share(0.5), views: &["3d"] },
    Opt { key: "component", kind: Kind::Text, views: &["print"] },
    Opt { key: "solid", kind: Kind::Text, views: &["print"] },
    Opt { key: "plate", kind: Kind::Count(Some(1)), views: &["print"] },
    Opt { key: "layer", kind: Kind::Count(None), views: &["print"] },
    Opt { key: "time", kind: Kind::Seconds, views: &["print"] },
    Opt { key: "color", kind: Kind::Choice(&["type", "height", "speed", "filament"], Some("type")), views: &["print"] },
    Opt { key: "moving", kind: Kind::Text, views: &["fit"] },
    Opt { key: "fixed", kind: Kind::Text, views: &["fit"] },
    Opt { key: "pose", kind: Kind::Choice(&["seated", "apart"], Some("seated")), views: &["fit"] },
    Opt { key: "map", kind: Kind::Switch(true), views: &["fit"] },
    Opt { key: "page", kind: Kind::Count(Some(1)), views: &["guide"] },
    Opt { key: "quantity", kind: Kind::Count(Some(1)), views: &["build"] },
];

fn option(key: &str) -> Option<&'static Opt> {
    OPTIONS.iter().find(|o| o.key == key)
}

/// Every option's key, in canonical order. A reader keeps any other key as text.
pub fn keys() -> impl Iterator<Item = &'static str> {
    OPTIONS.iter().map(|o| o.key)
}

/// The views an option belongs to, as a sentence names them.
fn owners(views: &[&str]) -> String {
    match views {
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => String::new(),
    }
}

/// Bytes a writer leaves as they are in a value.
fn plain(byte: u8, in_name: bool) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~/,:*".contains(&byte) || (in_name && byte == b'+')
}

/// Percent-encodes `text` as a writer does: a `NAME` (`in_name`) also keeps `+`.
pub fn encode(text: &str, in_name: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if plain(byte, in_name) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn decode(text: &str) -> Result<String, Refused> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).filter(|h| h.iter().all(u8::is_ascii_hexdigit));
            match hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) {
                Some(byte) => out.push(byte),
                None => {
                    let shown: String = text[i..].chars().take(3).collect();
                    return refuse(format!("bad percent-encoding at {shown:?}"));
                }
            }
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).or_else(|_| refuse(format!("{text:?} does not decode to UTF-8 text")))
}

/// A number as JSON: whole numbers as integers, so `0` reads back as `0`.
pub fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// A number with at most `places` decimals and no trailing zeros.
pub fn fixed(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text };
    if text == "-0" { "0".into() } else { text }
}

fn decimal(text: &str) -> Result<f64, Refused> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let ok = !(whole.is_empty() && frac.is_empty())
        && whole.bytes().all(|b| b.is_ascii_digit())
        && frac.bytes().all(|b| b.is_ascii_digit());
    match text.parse::<f64>() {
        Ok(value) if ok && value.is_finite() => Ok(value),
        _ => refuse(format!("{text:?} is not a plain decimal number")),
    }
}

fn numbers<const N: usize>(text: &str, key: &str, shape: &str) -> Result<[f64; N], Refused> {
    let parts: Vec<&str> = text.split(',').collect();
    if parts.len() != N {
        return refuse(format!("{key} must be {shape}"));
    }
    let mut out = [0.0; N];
    for (slot, part) in out.iter_mut().zip(parts) {
        *slot = decimal(part)?;
    }
    Ok(out)
}

fn version(text: &str, key: &str) -> Result<String, Refused> {
    let digits = (8..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if text == "previous" || digits {
        Ok(text.to_owned())
    } else {
        refuse(format!("{key} must be previous, or 8 to 64 lowercase hex digits of a version's digest"))
    }
}

fn share(v: f64, key: &str) -> Result<f64, Refused> {
    if (0.0..=1.0).contains(&v) { Ok(v) } else { refuse(format!("{key} must be from 0 to 1")) }
}

/// Against the version before is what `compare` means by itself, so `was=previous` beside it
/// is left out.
fn was_default(object: &Map<String, Value>) -> bool {
    object.contains_key("compare") && object.get("was").and_then(Value::as_str) == Some("previous")
}

fn count(text: &str, key: &str) -> Result<u64, Refused> {
    match text.parse::<u64>() {
        Ok(n) if n >= 1 && text.bytes().all(|b| b.is_ascii_digit()) => Ok(n),
        _ => refuse(format!("{key} must be a whole number from 1")),
    }
}

fn nonzero(v: [f64; 3], key: &str) -> Result<[f64; 3], Refused> {
    if v.iter().all(|c| *c == 0.0) {
        return refuse(format!("{key} 0,0,0 points nowhere"));
    }
    Ok(v)
}

fn triple(v: [f64; 3]) -> Value {
    Value::Array(v.iter().map(|c| number(*c)).collect())
}

/// A link's value for `opt` as the view object holds it; `None` when it is the default.
fn read_value(opt: &Opt, text: &str) -> Result<Option<Value>, Refused> {
    let key = opt.key;
    Ok(Some(match opt.kind {
        Kind::Folder => {
            if !text.starts_with('/') {
                return refuse(format!("{key} must be an absolute folder path"));
            }
            json!(text)
        }
        Kind::Text => json!(text),
        Kind::Choice(words, default) => {
            if !words.contains(&text) {
                return refuse(format!("{key} must be one of {}", words.join(", ")));
            }
            if Some(text) == default {
                return Ok(None);
            }
            json!(text)
        }
        Kind::Point => triple(numbers::<3>(text, key, "three numbers x,y,z")?),
        Kind::Direction => triple(nonzero(numbers::<3>(text, key, "three numbers x,y,z")?, key)?),
        Kind::Length => {
            let v = decimal(text)?;
            if v <= 0.0 {
                return refuse(format!("{key} must be above 0"));
            }
            number(v)
        }
        Kind::Globs => {
            let globs: Vec<&str> = text.split(',').collect();
            if globs.iter().any(|g| g.is_empty()) {
                return refuse(format!("{key} holds an empty glob"));
            }
            json!(globs)
        }
        Kind::Section => {
            let Some((at, normal)) = text.split_once(':') else { return refuse(format!("{key} must be x,y,z:nx,ny,nz")) };
            let at = numbers::<3>(at, key, "x,y,z:nx,ny,nz")?;
            let normal = nonzero(numbers::<3>(normal, key, "x,y,z:nx,ny,nz")?, "the section's normal")?;
            json!({ "at": triple(at), "normal": triple(normal) })
        }
        Kind::Clip => {
            let shape = || refuse(format!("{key} must be a:lo,hi with a one of x, y, z"));
            let Some((axis, band)) = text.split_once(':') else { return shape() };
            if !["x", "y", "z"].contains(&axis) {
                return shape();
            }
            let [lo, hi] = numbers::<2>(band, key, "a:lo,hi with a one of x, y, z")?;
            if lo >= hi {
                return refuse(format!("{key} needs lo below hi"));
            }
            json!({ "axis": axis, "lo": number(lo), "hi": number(hi) })
        }
        Kind::Switch(default) => {
            let on = match text {
                "1" => true,
                "0" => false,
                _ => return refuse(format!("{key} must be 1 or 0")),
            };
            if on == default {
                return Ok(None);
            }
            json!(on)
        }
        Kind::Picks => json!(text),
        Kind::Count(default) => {
            let n = count(text, key)?;
            if Some(n) == default {
                return Ok(None);
            }
            json!(n)
        }
        Kind::Seconds => {
            let v = decimal(text)?;
            if v < 0.0 {
                return refuse(format!("{key} must be 0 or more seconds"));
            }
            number(v)
        }
        Kind::Version => json!(version(text, key)?),
        Kind::Share(default) => {
            let v = share(decimal(text)?, key)?;
            if v == default {
                return Ok(None);
            }
            number(v)
        }
    }))
}

fn json_number(value: &Value, key: &str) -> Result<f64, Refused> {
    value.as_f64().filter(|v| v.is_finite()).map_or_else(|| refuse(format!("{key} must be a number")), Ok)
}

fn json_triple(value: &Value, key: &str) -> Result<[f64; 3], Refused> {
    let shape = || refuse(format!("{key} must be three numbers [x, y, z]"));
    let Some(items) = value.as_array().filter(|a| a.len() == 3) else { return shape() };
    let mut out = [0.0; 3];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = match item.as_f64().filter(|v| v.is_finite()) {
            Some(v) => v,
            None => return shape(),
        };
    }
    Ok(out)
}

fn joined(v: [f64; 3], places: usize) -> String {
    v.iter().map(|c| fixed(*c, places)).collect::<Vec<_>>().join(",")
}

fn exact_keys(value: &Value, keys: &[&str], key: &str, shape: &str) -> Result<(), Refused> {
    match value.as_object() {
        Some(object) if object.len() == keys.len() && keys.iter().all(|k| object.contains_key(*k)) => Ok(()),
        _ => refuse(format!("{key} must be {shape}")),
    }
}

/// A view object's value for `opt` as link text; `None` when it is the default.
fn write_value(opt: &Opt, value: &Value) -> Result<Option<String>, Refused> {
    let key = opt.key;
    let text = |what: &str| value.as_str().filter(|s| !s.is_empty()).map_or_else(|| refuse(format!("{key} must be {what}")), Ok);
    Ok(Some(match opt.kind {
        Kind::Folder => {
            let path = text("an absolute folder path")?;
            if !path.starts_with('/') {
                return refuse(format!("{key} must be an absolute folder path"));
            }
            encode(path, false)
        }
        Kind::Text => encode(text("text")?, false),
        Kind::Choice(words, default) => {
            let word = text(&format!("one of {}", words.join(", ")))?;
            if !words.contains(&word) {
                return refuse(format!("{key} must be one of {}", words.join(", ")));
            }
            if Some(word) == default {
                return Ok(None);
            }
            word.to_owned()
        }
        Kind::Point => joined(json_triple(value, key)?, 3),
        Kind::Direction => joined(nonzero(json_triple(value, key)?, key)?, 4),
        Kind::Length => {
            let v = json_number(value, key)?;
            if v <= 0.0 {
                return refuse(format!("{key} must be above 0"));
            }
            fixed(v, 3)
        }
        Kind::Globs => {
            let shape = || refuse(format!("{key} must be a list of globs"));
            let Some(items) = value.as_array().filter(|a| !a.is_empty()) else { return shape() };
            let mut globs = Vec::new();
            for item in items {
                match item.as_str() {
                    Some(glob) if !glob.is_empty() && !glob.contains(',') => globs.push(encode(glob, false)),
                    _ => return shape(),
                }
            }
            globs.join(",")
        }
        Kind::Section => {
            let shape = "{\"at\": [x, y, z], \"normal\": [x, y, z]}";
            exact_keys(value, &["at", "normal"], key, shape)?;
            let at = json_triple(&value["at"], "the section's point")?;
            let normal = nonzero(json_triple(&value["normal"], "the section's normal")?, "the section's normal")?;
            format!("{}:{}", joined(at, 3), joined(normal, 4))
        }
        Kind::Clip => {
            exact_keys(value, &["axis", "lo", "hi"], key, "{\"axis\", \"lo\", \"hi\"}")?;
            let axis = value["axis"].as_str().filter(|a| ["x", "y", "z"].contains(a));
            let Some(axis) = axis else { return refuse(format!("{key} axis must be x, y or z")) };
            let (lo, hi) = (json_number(&value["lo"], key)?, json_number(&value["hi"], key)?);
            if lo >= hi {
                return refuse(format!("{key} needs lo below hi"));
            }
            format!("{axis}:{},{}", fixed(lo, 3), fixed(hi, 3))
        }
        Kind::Switch(default) => {
            let Some(on) = value.as_bool() else { return refuse(format!("{key} must be true or false")) };
            if on == default {
                return Ok(None);
            }
            (if on { "1" } else { "0" }).to_owned()
        }
        Kind::Picks => unreachable!("picks are written one value each"),
        Kind::Count(default) => {
            let Some(n) = value.as_u64().filter(|n| *n >= 1) else {
                return refuse(format!("{key} must be a whole number from 1"));
            };
            if Some(n) == default {
                return Ok(None);
            }
            n.to_string()
        }
        Kind::Seconds => {
            let v = json_number(value, key)?;
            if v < 0.0 {
                return refuse(format!("{key} must be 0 or more seconds"));
            }
            fixed(v, 3)
        }
        Kind::Version => version(text("previous, or hex digits of a version's digest")?, key)?,
        Kind::Share(default) => {
            let v = share(json_number(value, key)?, key)?;
            if v == default {
                return Ok(None);
            }
            fixed(v, 3)
        }
    }))
}

fn check_picks(lines: &[String]) -> Result<(), Refused> {
    if let Some(line) = lines.iter().find(|l| l.contains(['\n', '\r'])) {
        return refuse(format!("a pick value is one line of pick text, not {line:?}"));
    }
    bomcad_pick::parse_lines(&lines.join("\n")).map(|_| ()).map_err(|e| Refused(format!("pick is not pick text: {e}")))
}

fn check_key(key: &str) -> Result<(), Refused> {
    if key == "view" {
        return refuse("\"view\" is not an option: the named camera is camera");
    }
    if key == "name" {
        return refuse("\"name\" is not an option: the name follows the view, as VIEW/NAME");
    }
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
        return refuse(format!("option name {key:?} is not made of a-z, 0-9, - and _"));
    }
    Ok(())
}

fn check_name(view: &str, name: Option<&str>) -> Result<(), Refused> {
    match name {
        None if NAMED.contains(&view) => refuse(format!("a {view} view needs a name")),
        Some(_) if UNNAMED.contains(&view) => refuse(format!("a {view} view takes no name")),
        Some("") => refuse("the name is empty"),
        Some(name) if view == "fit" && name.contains('+') => {
            let sides: Vec<&str> = name.split('+').collect();
            if sides.len() != 2 || sides.iter().any(|s| s.is_empty()) {
                return refuse("a fit between two solids is named A+B");
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_view(view: &str) -> Result<(), Refused> {
    if view.is_empty() {
        return refuse("the link names no view");
    }
    if !VIEWS.contains(&view) {
        return refuse(format!("no view named {view:?}; the views are {}", VIEWS.join(", ")));
    }
    Ok(())
}

fn check_owner(opt: &Opt, view: &str) -> Result<(), Refused> {
    if !opt.views.is_empty() && !opt.views.contains(&view) {
        return refuse(format!("{} is an option of {} views, not {view}", opt.key, owners(opt.views)));
    }
    Ok(())
}

/// The body of a link, after its carrier.
fn body(link: &str) -> Result<&str, Refused> {
    let link = link.trim();
    for prefix in [WEB].iter().chain(ALSO.iter()).chain([DIRECT].iter()) {
        if let Some(rest) = link.strip_prefix(prefix) {
            return Ok(rest);
        }
    }
    refuse(format!("not a bomcad link: it starts with neither {WEB} nor {DIRECT}"))
}

/// Reads a link, in either carrier, into a view object.
pub fn parse(link: &str) -> Result<Value, Refused> {
    let body = body(link)?;
    if body.contains('#') {
        return refuse("a link holds one #");
    }
    let (target, query) = match body.split_once('?') {
        Some((target, query)) => (target, Some(query)),
        None => (body, None),
    };
    let (view, name) = match target.split_once('/') {
        Some((view, name)) => (view, Some(decode(name)?)),
        None => (target, None),
    };
    check_view(view)?;
    check_name(view, name.as_deref())?;
    let mut out = Map::new();
    out.insert("view".into(), json!(view));
    if let Some(name) = name {
        out.insert("name".into(), json!(name));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut picks = Vec::new();
    for pair in query.map(|q| q.split('&').collect::<Vec<_>>()).unwrap_or_default() {
        if pair.is_empty() {
            return refuse("an option is empty");
        }
        let Some((key, raw)) = pair.split_once('=') else {
            return refuse(format!("option {pair:?} has no value"));
        };
        check_key(key)?;
        let value = decode(raw)?;
        if value.is_empty() {
            return refuse(format!("option {key:?} has no value"));
        }
        if key != "pick" {
            if seen.iter().any(|k| k == key) {
                return refuse(format!("option {key:?} appears twice"));
            }
            seen.push(key.to_owned());
        }
        match option(key) {
            Some(opt) => {
                check_owner(opt, view)?;
                if matches!(opt.kind, Kind::Picks) {
                    picks.push(value);
                } else if let Some(v) = read_value(opt, &value)? {
                    out.insert(key.to_owned(), v);
                }
            }
            None => {
                out.insert(key.to_owned(), json!(value));
            }
        }
    }
    if !picks.is_empty() {
        check_picks(&picks)?;
        out.insert("pick".into(), json!(picks));
    }
    if was_default(&out) {
        out.remove("was");
    }
    Ok(Value::Object(out))
}

/// Writes a view object as a link in canonical form.
pub fn format(view: &Value, carrier: Carrier) -> Result<String, Refused> {
    let Some(object) = view.as_object() else {
        return refuse("a view is a JSON object with \"view\"");
    };
    let Some(kind) = object.get("view").and_then(Value::as_str) else {
        return refuse("a view needs \"view\": one of 3d, print, fit, check, change, guide, cost, build, parts");
    };
    check_view(kind)?;
    let name = match object.get("name") {
        None => None,
        Some(Value::String(name)) => Some(name.as_str()),
        Some(_) => return refuse("name must be text"),
    };
    check_name(kind, name)?;
    let mut body = kind.to_owned();
    if let Some(name) = name {
        body.push('/');
        body.push_str(&encode(name, true));
    }
    let mut options = Vec::new();
    for opt in OPTIONS {
        let Some(value) = object.get(opt.key) else { continue };
        check_owner(opt, kind)?;
        if opt.key == "was" && was_default(object) {
            continue;
        }
        if let Kind::Picks = opt.kind {
            let lines: Option<Vec<String>> = value.as_array().filter(|a| !a.is_empty()).and_then(|a| a.iter().map(|l| l.as_str().map(str::to_owned)).collect());
            let Some(lines) = lines else { return refuse("pick must be a list of pick lines") };
            check_picks(&lines)?;
            options.extend(lines.iter().map(|line| format!("pick={}", encode(line, false))));
        } else if let Some(text) = write_value(opt, value)? {
            options.push(format!("{}={text}", opt.key));
        }
    }
    for (key, value) in object {
        if key == "view" || key == "name" || option(key).is_some() {
            continue;
        }
        check_key(key)?;
        match value.as_str().filter(|v| !v.is_empty()) {
            Some(text) => options.push(format!("{key}={}", encode(text, false))),
            None => return refuse(format!("option {key:?} is not one bomcad knows, so its value must be text")),
        }
    }
    if !options.is_empty() {
        body.push('?');
        body.push_str(&options.join("&"));
    }
    Ok(match carrier {
        Carrier::Web => format!("{WEB}{body}"),
        Carrier::Direct => format!("{DIRECT}{body}"),
    })
}

/// View identity includes the selected print component or pair of solids.
pub fn same_thing(a: &Value, b: &Value) -> bool {
    let matches = |k: &str| a.get(k) == b.get(k);
    ["view", "name", "project"].into_iter().all(matches)
        && match a["view"].as_str() {
            Some("fit") => matches("moving") && matches("fixed"),
            Some("print") => matches("component") && matches("solid"),
            _ => true,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_pair_is_a_different_view_of_the_same_model() {
        let first = parse("bomcad:fit/part?moving=pin&fixed=base").unwrap();
        let apart = parse("bomcad:fit/part?moving=pin&fixed=base&pose=apart").unwrap();
        let other = parse("bomcad:fit/part?moving=pin&fixed=cover").unwrap();
        assert!(same_thing(&first, &apart));
        assert!(!same_thing(&first, &other));
    }

    #[test]
    fn numbers_are_written_short() {
        assert_eq!(fixed(12.5, 3), "12.5");
        assert_eq!(fixed(0.0, 3), "0");
        assert_eq!(fixed(-0.0001, 3), "0");
        assert_eq!(fixed(-3.125, 3), "-3.125");
        assert_eq!(fixed(0.70710678, 4), "0.7071");
        assert_eq!(fixed(100.0, 4), "100");
    }

    #[test]
    fn plain_decimals_only() {
        assert_eq!(decimal("12.5"), Ok(12.5));
        assert_eq!(decimal("-.5"), Ok(-0.5));
        assert_eq!(decimal("3."), Ok(3.0));
        for bad in ["1e3", "inf", "nan", "", "-", ".", "+1", "0x10", "1.2.3"] {
            assert!(decimal(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn encoding_keeps_the_safe_set() {
        assert_eq!(encode("cad/a b.step", true), "cad/a%20b.step");
        assert_eq!(encode("a+b", true), "a+b");
        assert_eq!(encode("a+b", false), "a%2Bb");
        assert_eq!(encode("é", false), "%C3%A9");
        assert_eq!(decode("%c3%A9").unwrap(), "é");
        assert!(decode("%FF").is_err());
        assert!(decode("%G1").is_err());
        assert!(decode("%2").is_err());
    }
}

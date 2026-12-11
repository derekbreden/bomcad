//! Pick text back to typed picks. Every line is either understood or refused by number.
use crate::format::{Compose, Pick, Source, Via, is_label};
use crate::math::{V3, length, sub, unit};
use anyhow::{Result, anyhow, bail, ensure};

/// One understood line.
#[derive(Clone, Debug)]
pub struct Line {
    /// 1-based line number in the text as given.
    pub number: usize,
    /// The line as written, trimmed.
    pub text: String,
    pub pick: Pick,
}

/// Pick text, line by line.
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub file: Option<String>,
    pub lines: Vec<Line>,
}

impl Parsed {
    pub fn compose(&self) -> Compose {
        Compose { file: self.file.clone(), picks: self.lines.iter().map(|l| l.pick.clone()).collect() }
    }
}

/// Pick text to typed picks.
pub fn parse(text: &str) -> Result<Compose> {
    Ok(parse_lines(text)?.compose())
}

/// Pick text to typed picks, keeping each line's number and text.
pub fn parse_lines(text: &str) -> Result<Parsed> {
    let mut parsed = Parsed::default();
    let mut seen_content = false;
    let mut after_pick = false;
    let mut views = 0;
    for (index, raw) in text.split('\n').enumerate() {
        let number = index + 1;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let fail = |reason: String| anyhow!("line {number}: {reason}: {line}");
        let (label, rest) = line
            .split_once(':')
            .filter(|(label, _)| is_label(label))
            .ok_or_else(|| fail("not a pick line (a pick line starts with `label:`)".into()))?;
        let rest = rest.trim();
        if label == "file" {
            if seen_content {
                return Err(fail("the file line must be the first line".into()));
            }
            if rest.is_empty() {
                return Err(fail("the file line names no file".into()));
            }
            parsed.file = Some(rest.to_owned());
            seen_content = true;
            continue;
        }
        seen_content = true;
        let pick = line_pick(label, rest).map_err(|e| fail(e.to_string()))?;
        match &pick {
            Pick::Sources { .. } if !after_pick => {
                return Err(fail("a sources line must follow a pick line".into()));
            }
            Pick::View { .. } => {
                views += 1;
                if views > 1 {
                    return Err(fail("a text holds one view line at most".into()));
                }
            }
            _ => {}
        }
        after_pick = pick.locates();
        parsed.lines.push(Line { number, text: line.to_owned(), pick });
    }
    ensure!(seen_content, "the text holds no pick lines");
    Ok(parsed)
}

/// Splits closing quoted words off a pick body.
fn words(body: &str) -> Result<(&str, Option<String>)> {
    let trimmed = body.trim_end();
    let Some(close) = trimmed.chars().last().filter(|c| *c == '"' || *c == '\u{201d}') else {
        ensure!(!body.contains(['"', '\u{201c}', '\u{201d}']), "quoted words must close the line");
        return Ok((body, None));
    };
    let inner = &trimmed[..trimmed.len() - close.len_utf8()];
    let (open, mark) = inner.char_indices().rfind(|(_, c)| *c == '"' || *c == '\u{201c}').ok_or_else(|| anyhow!("unopened quote"))?;
    let head = &inner[..open];
    let said = inner[open + mark.len_utf8()..].trim();
    ensure!(!head.contains(['"', '\u{201c}', '\u{201d}']), "quoted words must close the line");
    ensure!(head.ends_with(' ') || head.is_empty(), "quoted words need a space before them");
    Ok((head.trim_end(), (!said.is_empty()).then(|| said.to_owned())))
}

fn num(token: &str, what: &str) -> Result<f64> {
    let digits = token.strip_prefix(['-', '+']).unwrap_or(token);
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, "0"));
    ensure!(
        !whole.is_empty()
            && !frac.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && frac.bytes().all(|b| b.is_ascii_digit()),
        "{what} {token:?} is not a decimal number"
    );
    let value: f64 = token.parse().map_err(|_| anyhow!("{what} {token:?} is not a decimal number"))?;
    ensure!(value.abs() <= crate::format::LIMIT, "{what} {token} is beyond {} mm", crate::format::LIMIT);
    Ok(value)
}

fn keyed(token: &str, key: &str, what: &str) -> Result<f64> {
    let value = token
        .strip_prefix(key)
        .and_then(|t| t.strip_prefix('='))
        .ok_or_else(|| anyhow!("expected {key}= in {what}, found {token:?}"))?;
    num(value, what)
}

/// `x=N y=N z=N`.
fn pt(text: &str, what: &str) -> Result<V3> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    ensure!(tokens.len() == 3, "{what} must be `x=… y=… z=…`, found {:?}", text.trim());
    Ok([keyed(tokens[0], "x", what)?, keyed(tokens[1], "y", what)?, keyed(tokens[2], "z", what)?])
}

/// `WORD x=N y=N z=N`.
fn named_pt(segment: &str, name: &str) -> Result<V3> {
    let rest = segment
        .strip_prefix(name)
        .filter(|r| r.starts_with(' '))
        .ok_or_else(|| anyhow!("expected `{name} x=… y=… z=…`, found {segment:?}"))?;
    pt(rest, name)
}

/// `WORD N`.
fn named_num(segment: &str, name: &str) -> Result<f64> {
    let rest = segment
        .strip_prefix(name)
        .filter(|r| r.starts_with(' '))
        .ok_or_else(|| anyhow!("expected `{name} N`, found {segment:?}"))?;
    num(rest.trim(), name)
}

fn segments(body: &str) -> Vec<&str> {
    body.split('·').map(str::trim).collect()
}

fn count(parts: &[&str], n: usize, shape: &str) -> Result<()> {
    ensure!(parts.len() == n, "expected `{shape}`");
    Ok(())
}

fn custom(label: &str, default: &str) -> Option<String> {
    (label != default).then(|| label.to_owned())
}

fn line_pick(label: &str, rest: &str) -> Result<Pick> {
    match label {
        "solid" => {
            ensure!(!rest.is_empty(), "the solid line names no solid");
            ensure!(!rest.contains(['"', '\u{201c}', '\u{201d}']), "a solid line carries no quoted words");
            return Ok(Pick::Solid { name: rest.to_owned() });
        }
        "view" => {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            ensure!(tokens.len() == 2, "expected `view: az=… el=…`");
            return Ok(Pick::View { az: keyed(tokens[0], "az", "view")?, el: keyed(tokens[1], "el", "view")? });
        }
        "sources" => return sources(rest),
        _ => {}
    }
    let (body, text) = words(rest)?;
    match label {
        "click" => return Ok(Pick::Click { point: pt(body, "click")?, text }),
        "box" => {
            let (lo, hi) = body.split_once(" to ").ok_or_else(|| anyhow!("expected `box: x=… y=… z=… to x=… y=… z=…`"))?;
            return Ok(Pick::Box { lo: pt(lo, "box corner")?, hi: pt(hi, "box corner")?, text });
        }
        "face" if body.starts_with("x=") => return Ok(Pick::Face { point: pt(body, "face")?, text }),
        _ => {}
    }
    let parts = segments(body);
    let head = parts[0];
    if let Some(d) = head.strip_prefix("circle ⌀") {
        count(&parts, 4, "circle ⌀N · center P · circumference N · axis P")?;
        return Ok(Pick::Circle {
            d: num(d.trim(), "⌀")?,
            center: named_pt(parts[1], "center")?,
            circumference: named_num(parts[2], "circumference")?,
            axis: named_pt(parts[3], "axis")?,
            label: custom(label, "edge"),
            text,
        });
    }
    if let Some((a, b)) = head.split_once('→') {
        let a = pt(a, "start")?;
        let b = pt(b, "end")?;
        let len = named_num(parts.get(1).copied().unwrap_or(""), "len")?;
        let kind = parts.get(2).copied().unwrap_or("");
        if kind == "straight" {
            count(&parts, 4, "P → P · len N · straight · dir P")?;
            let dir = named_pt(parts[3], "dir")?;
            let span = length(sub(b, a));
            ensure!(
                (span - len).abs() <= 0.005,
                "len {len} does not match its endpoints, which are {span:.3} apart"
            );
            if span > 1e-6 {
                let off = length(sub(dir, unit(sub(b, a))));
                ensure!(off <= 0.002 + 0.005 / span, "dir does not point from the start to the end");
            }
            return Ok(Pick::Straight { a, b, label: custom(label, "edge"), text });
        }
        if let Some(r) = kind.strip_prefix("arc r=") {
            count(&parts, 5, "P → P · len N · arc r=N · center P · axis P")?;
            return Ok(Pick::Arc {
                a,
                b,
                r: num(r, "r")?,
                length: len,
                center: named_pt(parts[3], "center")?,
                axis: named_pt(parts[4], "axis")?,
                label: custom(label, "edge"),
                text,
            });
        }
        bail!("an edge is `straight` or `arc r=…`, found {kind:?}");
    }
    match head {
        "plane" => {
            count(&parts, 3, "plane · n P · thru P")?;
            Ok(Pick::Plane {
                n: named_pt(parts[1], "n")?,
                thru: named_pt(parts[2], "thru")?,
                label: custom(label, "face"),
                text,
            })
        }
        "cylinder" => {
            count(&parts, 4, "cylinder · r=N · axis P · dir P")?;
            let r = parts[1].strip_prefix("r=").ok_or_else(|| anyhow!("expected `r=N`, found {:?}", parts[1]))?;
            Ok(Pick::Cylinder {
                r: num(r, "r")?,
                axis: named_pt(parts[2], "axis")?,
                dir: named_pt(parts[3], "dir")?,
                label: custom(label, "face"),
                text,
            })
        }
        "curved" => {
            count(&parts, 2, "curved · near P")?;
            Ok(Pick::Curved { near: named_pt(parts[1], "near")?, label: custom(label, "face"), text })
        }
        _ => bail!("no pick kind reads this line"),
    }
}

fn sources(rest: &str) -> Result<Pick> {
    ensure!(!rest.is_empty(), "the sources line holds no record");
    let mut records = Vec::new();
    for record in rest.split(';').map(str::trim) {
        if record == "unknown provenance" {
            records.push(None);
            continue;
        }
        let parts = segments(record);
        let known = |s: &str| -> Result<Option<String>> {
            ensure!(!s.is_empty(), "an empty part in source record {record:?}");
            Ok((s != "unknown source").then(|| s.to_owned()))
        };
        let mut source = Source { src: known(parts[0])?, ..Source::default() };
        let mut rest = &parts[1..];
        if let Some(op) = rest.first().filter(|p| !p.starts_with("via ")) {
            source.op = Some(op.to_string());
            rest = &rest[1..];
        }
        if let Some(via) = rest.first() {
            let via = via.strip_prefix("via ").ok_or_else(|| anyhow!("unread part {via:?} in source record"))?;
            source.via = Some(match via.split_once(" at ") {
                Some((op, src)) => Via { op: Some(op.to_owned()), src: known(src)? },
                None => Via { op: None, src: known(via)? },
            });
            rest = &rest[1..];
        }
        ensure!(rest.is_empty(), "unread parts {rest:?} in source record {record:?}");
        records.push(Some(source));
    }
    Ok(Pick::Sources { records })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> String {
        format!("{:#}", parse(text).unwrap_err())
    }

    #[test]
    fn errors_name_the_line() {
        let e = refused("click: x=1 y=2 z=3\nsurface: a mesh\n");
        assert!(e.starts_with("line 2:") && e.ends_with("surface: a mesh"), "{e}");
        let e = refused("\n\nAnd so 14.3 - 10.682 = 3.618");
        assert!(e.starts_with("line 3:"), "{e}");
    }

    #[test]
    fn curly_quotes_read_as_words() {
        let c = parse("click: x=1 y=2 z=3 \u{201c}the lip\u{201d}").unwrap();
        assert_eq!(c.picks[0], Pick::Click { point: [1., 2., 3.], text: Some("the lip".into()) });
    }

    #[test]
    fn hand_written_numbers_read() {
        let c = parse("click: x=1 y=-2.5 z=+3").unwrap();
        assert_eq!(c.picks[0], Pick::Click { point: [1., -2.5, 3.], text: None });
        assert!(parse("click: x=1e3 y=0 z=0").is_err());
        assert!(parse("click: x=inf y=0 z=0").is_err());
        assert!(parse("click: x=. y=0 z=0").is_err());
    }
}

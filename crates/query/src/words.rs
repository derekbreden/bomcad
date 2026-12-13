//! Numbers, directions and name patterns as a person writes them.

/// `v` with `decimals` places, never `-0.000`: a value that rounds to zero is written unsigned.
pub fn fixed(v: f64, decimals: usize) -> String {
    let text = format!("{v:.decimals$}");
    match text.strip_prefix('-') {
        Some(rest) if rest.chars().all(|c| c == '0' || c == '.') => rest.to_owned(),
        _ => text,
    }
}

/// A direction in words: `up (+Z)`, `down (-Z)`, `+X`, `-Y` within about a degree of an axis,
/// else its unit vector, `0.707 0 0.707`. `None` for a zero or non-finite vector.
pub fn direction(d: [f64; 3]) -> Option<String> {
    let length = d.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !(length.is_finite() && length > 0.0) {
        return None;
    }
    let u = d.map(|v| v / length);
    for (k, axis) in ["X", "Y", "Z"].iter().enumerate() {
        if u[k].abs() >= 0.9998 {
            return Some(match (k, u[k] > 0.0) {
                (2, true) => "up (+Z)".to_owned(),
                (2, false) => "down (-Z)".to_owned(),
                (_, true) => format!("+{axis}"),
                (_, false) => format!("-{axis}"),
            });
        }
    }
    Some(
        u.iter()
            .map(|v| {
                let t = fixed(*v, 3);
                let t = t.trim_end_matches('0').trim_end_matches('.');
                if t.is_empty() { "0".to_owned() } else { t.to_owned() }
            })
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// Whether a selector is a glob: it holds `*` or `?`.
pub fn is_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// `*` matches any run of characters and `?` one character, ignoring case, over a whole name:
/// the globs a rules file writes.
pub fn glob(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some(('?', rest)) => !n.is_empty() && go(rest, &n[1..]),
            Some((c, rest)) => n.first().is_some_and(|m| m.to_lowercase().eq(c.to_lowercase())) && go(rest, &n[1..]),
        }
    }
    go(&pattern.chars().collect::<Vec<_>>(), &name.chars().collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_negative_zero_and_directions_in_words() {
        assert_eq!(fixed(-0.0, 3), "0.000");
        assert_eq!(fixed(-0.0001, 3), "0.000");
        assert_eq!(fixed(-0.5, 2), "-0.50");
        assert_eq!(direction([0.0, -0.0, -1.0]).unwrap(), "down (-Z)");
        assert_eq!(direction([0.0, 0.0, 3.0]).unwrap(), "up (+Z)");
        assert_eq!(direction([-1.0, 1e-9, 0.0]).unwrap(), "-X");
        assert_eq!(direction([1.0, 0.0, 1.0]).unwrap(), "0.707 0 0.707");
        assert_eq!(direction([1.0, -1e-7, 1.0]).unwrap(), "0.707 0 0.707");
        assert!(direction([0.0; 3]).is_none());
        assert!(glob("screw_*", "SCREW_1") && !glob("screw_?", "screw_12") && glob("*", "x"));
    }
}

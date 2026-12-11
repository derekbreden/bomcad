//! Lines of keys in a TOML text, so a problem found after parsing can name its line.

/// Where a key sits: the table it is in (`""` for the top, `"fit"` for `[[fit]]`), which entry
/// of an array of tables (from 0), and the key (`None` for the table's header).
pub struct Place<'a> {
    pub table: &'a str,
    pub entry: usize,
    pub key: Option<&'a str>,
}

fn header(line: &str) -> Option<(&str, bool)> {
    let line = line.trim();
    if let Some(inner) = line.strip_prefix("[[") {
        return Some((inner.split("]]").next()?.trim(), true));
    }
    let inner = line.strip_prefix('[')?;
    Some((inner.split(']').next()?.trim(), false))
}

fn defines(line: &str, key: &str) -> bool {
    let line = line.trim_start();
    let rest = line
        .strip_prefix(key)
        .or_else(|| line.strip_prefix(&format!("\"{key}\"")))
        .or_else(|| line.strip_prefix(&format!("'{key}'")));
    rest.is_some_and(|r| r.trim_start().starts_with(['=', '.']))
}

/// The line (from 1) of `place` in `text`, or of the nearest header above it.
pub fn line_of(text: &str, place: &Place) -> Option<u32> {
    let mut table = "";
    let mut seen: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut entry = 0;
    let mut header_line = None;
    for (index, line) in text.lines().enumerate() {
        let number = index as u32 + 1;
        if let Some((name, array)) = header(line) {
            table = name;
            entry = if array {
                let n = seen.entry(name).or_insert(0);
                *n += 1;
                *n - 1
            } else {
                0
            };
            if table == place.table && entry == place.entry {
                header_line = Some(number);
                if place.key.is_none() {
                    return header_line;
                }
            }
            continue;
        }
        let Some(key) = place.key else { continue };
        if table == place.table && entry == place.entry && defines(line, key) {
            return Some(number);
        }
        if table.is_empty() && !place.table.is_empty() && defines(line, &format!("{}.{key}", place.table)) {
            return Some(number);
        }
    }
    if header_line.is_none() {
        if let Some((parent, last)) = place.table.rsplit_once('.') {
            return line_of(text, &Place { table: parent, entry: 0, key: Some(last) });
        }
    }
    if place.table.is_empty() && place.key.is_some() {
        let key = place.key?;
        return text.lines().position(|l| header(l).is_some_and(|(name, _)| name == key || name.starts_with(&format!("{key}.")))).map(|i| i as u32 + 1);
    }
    header_line
}

/// The line (from 1) of a byte offset.
pub fn line_at(text: &str, offset: usize) -> u32 {
    text.as_bytes()[..offset.min(text.len())].iter().filter(|b| **b == b'\n').count() as u32 + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_found_in_their_tables() {
        let text = "name = \"x\"\n\n[parts]\nfile = \"p.json\"\n\n[[fit]]\nid = \"a\"\n\n[[fit]]\nid = \"b\"\ngap = [1, 2]\n";
        let at = |table, entry, key| line_of(text, &Place { table, entry, key });
        assert_eq!(at("", 0, Some("name")), Some(1));
        assert_eq!(at("parts", 0, Some("file")), Some(4));
        assert_eq!(at("fit", 1, Some("gap")), Some(11));
        assert_eq!(at("fit", 1, None), Some(9));
        assert_eq!(at("fit", 0, Some("id")), Some(7));
        assert_eq!(at("", 0, Some("parts")), Some(3));
        assert_eq!(at("fit", 0, Some("missing")), Some(6));
        assert_eq!(line_at(text, 11), 2);
        assert_eq!(line_at(text, 12), 3);
    }
}

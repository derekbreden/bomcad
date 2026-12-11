//! Pick text to a viewer URL that lights the picks.
use crate::parse::parse_lines;
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};

/// Percent-encodes every byte but `A-Z a-z 0-9 - . _ ~`.
pub fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `<base>?find=<text>`, or `<base>&find=<text>` when the base already holds a query. The text
/// is checked against the grammar first, and travels as its trimmed, non-empty lines.
pub fn link(base: &str, text: &str) -> Result<String> {
    let base = base.trim();
    ensure!(!base.is_empty(), "the viewer base is empty");
    ensure!(!base.contains(char::is_whitespace), "the viewer base {base:?} holds a space");
    let parsed = parse_lines(text)?;
    let mut lines: Vec<String> = parsed.file.iter().map(|f| format!("file: {f}")).collect();
    lines.extend(parsed.lines.iter().map(|l| l.text.clone()));
    let join = if base.contains('?') { '&' } else { '?' };
    Ok(format!("{base}{join}find={}", encode(&lines.join("\n"))))
}

/// The `viewer` base from the first `bomcad.toml` in `start` or a folder above it.
pub fn configured_base(start: &Path) -> Result<Option<(PathBuf, String)>> {
    for dir in start.ancestors() {
        let path = dir.join("bomcad.toml");
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("{}", path.display()))?;
        let table: toml::Table = text.parse().with_context(|| format!("{}", path.display()))?;
        return match table.get("viewer") {
            None => Ok(None),
            Some(toml::Value::String(base)) => Ok(Some((path, base.clone()))),
            Some(_) => bail!("{}: viewer must be a string URL", path.display()),
        };
    }
    Ok(None)
}

/// The base from `--base`, else from `bomcad.toml`; an error naming both when neither says.
pub fn base(flag: Option<&str>) -> Result<String> {
    if let Some(base) = flag {
        return Ok(base.to_owned());
    }
    let cwd = std::env::current_dir()?;
    match configured_base(&cwd)? {
        Some((_, base)) => Ok(base),
        None => bail!("no viewer to link to: pass --base URL, or set viewer = \"URL\" in bomcad.toml"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_carry_the_text_and_the_view() {
        assert_eq!(
            link("http://localhost:8080/view", "click: x=1 y=2 z=3\r\n\nview: az=-70 el=25\n").unwrap(),
            "http://localhost:8080/view?find=click%3A%20x%3D1%20y%3D2%20z%3D3%0Aview%3A%20az%3D-70%20el%3D25"
        );
        assert!(link("http://h/v?model=a", "click: x=1 y=2 z=3").unwrap().starts_with("http://h/v?model=a&find="));
        assert!(link("http://h/v", "not a pick").is_err());
        assert!(link("", "click: x=1 y=2 z=3").is_err());
    }

    #[test]
    fn bomcad_toml_names_the_viewer() {
        let dir = std::env::temp_dir().join(format!("bomcad-pick-toml-{}", std::process::id()));
        let inner = dir.join("a/b");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(dir.join("bomcad.toml"), "viewer = \"http://localhost:5173/\"\n").unwrap();
        let found = configured_base(&inner).unwrap().unwrap();
        assert_eq!(found.1, "http://localhost:5173/");
        std::fs::write(dir.join("bomcad.toml"), "viewer = 3\n").unwrap();
        assert!(configured_base(&inner).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

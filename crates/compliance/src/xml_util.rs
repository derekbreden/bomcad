//! Shared XML serialization, decimal formatting, OpenSSL resolution, and offline `xmllint`
//! schema / DTD / Schematron validation utilities.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use bomcad_erp_core::{ErpError, ErpResult};
use rust_decimal::{Decimal, RoundingStrategy};

/// Outcome of a single `xmllint` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlLintOutcome {
    pub valid: bool,
    pub errors: Vec<String>,
}

/// Returns the vendored `crates/compliance/schemas` directory path.
pub fn schemas_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schemas")
}

/// Escapes special characters for XML element text and double-quoted attribute values,
/// stripping characters that are illegal in XML 1.0 (control chars outside TAB/LF/CR and
/// Unicode noncharacters `U+FFFE`/`U+FFFF`).
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if matches!(
                c as u32,
                0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0xFFFE | 0xFFFF
            ) => {}
            c => out.push(c),
        }
    }
    out
}

/// Rounds a `Decimal` using banker's rounding (half-to-even) and formats it with exactly `dp`
/// fractional digits (e.g., `format_fixed(dec!(16), 2) == "16.00"`).
pub fn format_fixed(value: Decimal, dp: u32) -> String {
    let mut rounded = value.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    rounded.rescale(dp);
    rounded.to_string()
}

/// Rounds a `Decimal` using half-away-from-zero (standard tax/invoice rounding) to `dp` places.
pub fn round_tax(value: Decimal, dp: u32) -> Decimal {
    let mut rounded = value.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero);
    rounded.rescale(dp);
    rounded
}

/// Formats a `Decimal` with exact `dp` digits using half-away-from-zero rounding.
pub fn format_tax_fixed(value: Decimal, dp: u32) -> String {
    round_tax(value, dp).to_string()
}

/// Formats a unit price with adaptive precision: at least `min_dp` and up to `max_dp`
/// fractional digits (half-away-from-zero rounding), preserving sub-cent precision
/// (e.g. `0.0025` -> `"0.0025"`, `12.5` -> `"12.50"`).
pub fn format_unit_price_fixed(value: Decimal, min_dp: u32, max_dp: u32) -> String {
    let rounded = round_tax(value, max_dp).normalize();
    let dp = rounded.scale().clamp(min_dp, max_dp);
    format_tax_fixed(rounded, dp)
}

/// Resolves the OpenSSL binary path, preferring Homebrew OpenSSL 3 on macOS.
pub fn openssl_bin() -> &'static str {
    const HOMEBREW_OPENSSL: &str = "/opt/homebrew/bin/openssl";
    if Path::new(HOMEBREW_OPENSSL).exists() {
        HOMEBREW_OPENSSL
    } else {
        "openssl"
    }
}

const GOBD_ALLOWED_DOCTYPE_INNER: &str = "DataSet SYSTEM \"gdpdu-01-08-2002.dtd\"";

/// Rejects unsafe XML declarations (`<!DOCTYPE`, `<!ENTITY`, internal DTD subsets, NUL bytes,
/// invalid UTF-8, or non-ASCII-compatible encodings) BEFORE invoking `xmllint`.
///
/// When `allowed_external_doctype` is `Some(expected_inner)` (DE GoBD `index.xml` DTD validation
/// only), a single `<!DOCTYPE <expected_inner>>` with no internal subset (`[`) and no `<!ENTITY`
/// declarations is permitted.
pub fn reject_unsafe_xml_declarations(
    xml: &[u8],
    allowed_external_doctype: Option<&str>,
) -> Result<(), String> {
    if xml.contains(&0) {
        return Err(
            "[XML-Security] NUL bytes are forbidden in XML documents (XXE/encoding protection)"
                .into(),
        );
    }
    let text = std::str::from_utf8(xml).map_err(|_| {
        "[XML-Security] XML document must be valid UTF-8 (XXE/encoding protection)".to_string()
    })?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);

    // Lexical pre-scan (case-insensitive) so malformed syntax that aborts quick-xml before
    // emitting Event::DocType can never smuggle <!DOCTYPE or <!ENTITY into xmllint.
    let upper = text.to_ascii_uppercase();
    if upper.contains("<!ENTITY") {
        return Err(
            "[XML-Security] <!ENTITY> declarations are forbidden (XXE/entity-expansion protection)"
                .into(),
        );
    }

    let expected_full = allowed_external_doctype.map(|inner| format!("<!DOCTYPE {inner}>"));
    let mut search_from = 0usize;
    let mut raw_doctype_count = 0usize;
    while let Some(rel) = upper[search_from..].find("<!DOCTYPE") {
        let pos = search_from + rel;
        raw_doctype_count += 1;
        match expected_full.as_deref() {
            None => {
                return Err(
                    "[XML-Security] <!DOCTYPE> declarations are forbidden (XXE/entity-expansion protection)"
                        .into(),
                );
            }
            Some(expected) => {
                if raw_doctype_count > 1 {
                    return Err(
                        "[XML-Security] multiple <!DOCTYPE> declarations are forbidden".into(),
                    );
                }
                let rest = &text[pos..];
                if !rest.starts_with(expected) {
                    return Err(format!(
                        "[XML-Security] forbidden <!DOCTYPE> declaration; only exact `{expected}` without internal subset is allowed"
                    ));
                }
                search_from = pos + expected.len();
            }
        }
    }

    // Structured quick_xml token scan (catches Event::DocType and non-ASCII-compatible encoding decls).
    let mut reader = quick_xml::Reader::from_str(text);
    let mut doctype_events = 0usize;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Eof) => break,
            Ok(quick_xml::events::Event::Decl(decl)) => {
                if let Some(enc_res) = decl.encoding() {
                    let enc_bytes = enc_res
                        .map_err(|_| "[XML-Security] invalid XML encoding declaration".to_string())?;
                    let enc = String::from_utf8_lossy(&enc_bytes).trim().to_ascii_lowercase();
                    if !matches!(
                        enc.as_str(),
                        "utf-8" | "utf8" | "us-ascii" | "ascii" | "iso-8859-1"
                    ) {
                        return Err(format!(
                            "[XML-Security] unsupported XML encoding '{enc}'; only UTF-8/ASCII/ISO-8859-1 is permitted"
                        ));
                    }
                }
            }
            Ok(quick_xml::events::Event::DocType(dt)) => {
                doctype_events += 1;
                let inner = String::from_utf8_lossy(dt.as_ref());
                let trimmed = inner.trim();
                match allowed_external_doctype {
                    None => {
                        return Err(
                            "[XML-Security] <!DOCTYPE> declarations are forbidden (XXE/entity-expansion protection)"
                                .into(),
                        );
                    }
                    Some(expected) => {
                        if doctype_events > 1
                            || trimmed.contains('[')
                            || trimmed.contains(']')
                            || trimmed.to_ascii_uppercase().contains("<!ENTITY")
                            || trimmed != expected
                        {
                            return Err(format!(
                                "[XML-Security] forbidden <!DOCTYPE> declaration; only exact `<!DOCTYPE {expected}>` without internal subset is allowed"
                            ));
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(_) => {
                // Malformed XML with no <!DOCTYPE>/<!ENTITY> (already verified above):
                // let xmllint report normal syntax errors.
                break;
            }
        }
    }

    Ok(())
}

/// Validates XML well-formedness offline (`xmllint --nonet --noout -`).
pub fn validate_well_formed_xml(xml: &[u8]) -> ErpResult<XmlLintOutcome> {
    run_xmllint(xml, &["--nonet", "--noout", "-"], None, None)
}

/// Canonicalizes an XML document or fragment using W3C Canonical XML 1.0 (`xmllint --nonet --c14n -`).
pub fn canonicalize_xml_c14n(xml_fragment: &str) -> ErpResult<Vec<u8>> {
    if let Err(msg) = reject_unsafe_xml_declarations(xml_fragment.as_bytes(), None) {
        return Err(ErpError::Validation(msg));
    }
    let mut child = Command::new("xmllint")
        .args(["--nonet", "--c14n", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ErpError::Storage(format!("failed to spawn xmllint --c14n: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(xml_fragment.as_bytes())
            .map_err(ErpError::Io)?;
    }

    let output = child.wait_with_output().map_err(ErpError::Io)?;
    if !output.status.success() {
        return Err(ErpError::Validation(format!(
            "xmllint --c14n failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output.stdout)
}

/// Validates an XML document offline (`--nonet`) against an XSD schema using a local XML catalog.
pub fn validate_xsd(xml: &[u8], xsd_path: &Path, catalog_path: &Path) -> ErpResult<XmlLintOutcome> {
    if !xsd_path.exists() {
        return Err(ErpError::Storage(format!(
            "XSD schema file not found: {}",
            xsd_path.display()
        )));
    }
    if !catalog_path.exists() {
        return Err(ErpError::Storage(format!(
            "XML catalog file not found: {}",
            catalog_path.display()
        )));
    }
    run_xmllint(
        xml,
        &["--nonet", "--noout", "--schema", &xsd_path.to_string_lossy(), "-"],
        Some(catalog_path),
        None,
    )
}

/// Validates an XML document offline (`--nonet`) against a DTD using a local XML catalog.
pub fn validate_dtd(xml: &[u8], dtd_path: &Path, catalog_path: &Path) -> ErpResult<XmlLintOutcome> {
    if !dtd_path.exists() {
        return Err(ErpError::Storage(format!(
            "DTD file not found: {}",
            dtd_path.display()
        )));
    }
    if !catalog_path.exists() {
        return Err(ErpError::Storage(format!(
            "XML catalog file not found: {}",
            catalog_path.display()
        )));
    }
    run_xmllint(
        xml,
        &[
            "--nonet",
            "--noout",
            "--dtdvalid",
            &dtd_path.to_string_lossy(),
            "-",
        ],
        Some(catalog_path),
        Some(GOBD_ALLOWED_DOCTYPE_INNER),
    )
}

/// Validates an XML document offline (`--nonet`) against an ISO Schematron ruleset via `xmllint`.
pub fn validate_schematron(
    xml: &[u8],
    sch_path: &Path,
    catalog_path: &Path,
) -> ErpResult<XmlLintOutcome> {
    if !sch_path.exists() {
        return Err(ErpError::Storage(format!(
            "Schematron file not found: {}",
            sch_path.display()
        )));
    }
    run_xmllint(
        xml,
        &[
            "--nonet",
            "--noout",
            "--schematron",
            &sch_path.to_string_lossy(),
            "-",
        ],
        Some(catalog_path),
        None,
    )
}

fn run_xmllint(
    xml: &[u8],
    args: &[&str],
    catalog_path: Option<&Path>,
    allowed_external_doctype: Option<&str>,
) -> ErpResult<XmlLintOutcome> {
    if let Err(msg) = reject_unsafe_xml_declarations(xml, allowed_external_doctype) {
        return Ok(XmlLintOutcome {
            valid: false,
            errors: vec![msg],
        });
    }
    let mut cmd = Command::new("xmllint");
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(cat) = catalog_path {
        cmd.env("XML_CATALOG_FILES", cat);
    }

    let mut child = cmd.spawn().map_err(|e| {
        ErpError::Storage(format!(
            "failed to spawn xmllint (is libxml2 installed?): {e}"
        ))
    })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(xml).map_err(ErpError::Io)?;
    }

    let output = child.wait_with_output().map_err(ErpError::Io)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);

    if output.status.success() {
        return Ok(XmlLintOutcome {
            valid: true,
            errors: Vec::new(),
        });
    }

    let mut errors: Vec<String> = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && *line != "- fails to validate"
                && !line.starts_with("Document - does not validate against")
        })
        .map(ToOwned::to_owned)
        .collect();

    if errors.is_empty() {
        errors.push(format!(
            "xmllint exited with status {}",
            output.status.code().unwrap_or(-1)
        ));
    }

    Ok(XmlLintOutcome {
        valid: false,
        errors,
    })
}

/// Checked `Decimal` summation over an iterator using `try_fold`, recording a structured
/// `[<tag>] <context>: numeric overflow` validation error instead of panicking on overflow.
pub(crate) fn checked_sum_dec<I: IntoIterator<Item = Decimal>>(
    iter: I,
    tag: &str,
    context: &str,
    errors: &mut Vec<String>,
) -> Option<Decimal> {
    match iter
        .into_iter()
        .try_fold(Decimal::ZERO, |acc, v| acc.checked_add(v))
    {
        Some(v) => Some(v),
        None => {
            errors.push(format!("[{tag}] {context}: numeric overflow"));
            None
        }
    }
}

pub(crate) fn checked_add_assign_opt(
    slot: &mut Option<Decimal>,
    rhs: Decimal,
    tag: &str,
    context: &str,
    errors: &mut Vec<String>,
) {
    if let Some(cur) = *slot {
        match cur.checked_add(rhs) {
            Some(next) => *slot = Some(next),
            None => {
                errors.push(format!("[{tag}] {context}: numeric overflow"));
                *slot = None;
            }
        }
    }
}

pub(crate) fn checked_sub_assign_opt(
    slot: &mut Option<Decimal>,
    rhs: Decimal,
    tag: &str,
    context: &str,
    errors: &mut Vec<String>,
) {
    if let Some(cur) = *slot {
        match cur.checked_sub(rhs) {
            Some(next) => *slot = Some(next),
            None => {
                errors.push(format!("[{tag}] {context}: numeric overflow"));
                *slot = None;
            }
        }
    }
}

pub(crate) fn checked_add_dec(
    a: Decimal,
    b: Decimal,
    tag: &str,
    context: &str,
    errors: &mut Vec<String>,
) -> Option<Decimal> {
    match a.checked_add(b) {
        Some(v) => Some(v),
        None => {
            errors.push(format!("[{tag}] {context}: numeric overflow"));
            None
        }
    }
}

pub(crate) fn checked_sub_dec(
    a: Decimal,
    b: Decimal,
    tag: &str,
    context: &str,
    errors: &mut Vec<String>,
) -> Option<Decimal> {
    match a.checked_sub(b) {
        Some(v) => Some(v),
        None => {
            errors.push(format!("[{tag}] {context}: numeric overflow"));
            None
        }
    }
}

pub(crate) fn checked_mul_dec(
    a: Decimal,
    b: Decimal,
    tag: &str,
    context: &str,
    errors: &mut Vec<String>,
) -> Option<Decimal> {
    match a.checked_mul(b) {
        Some(v) => Some(v),
        None => {
            errors.push(format!("[{tag}] {context}: numeric overflow"));
            None
        }
    }
}

pub(crate) fn checked_div_dec(
    a: Decimal,
    b: Decimal,
    tag: &str,
    context: &str,
    errors: &mut Vec<String>,
) -> Option<Decimal> {
    match a.checked_div(b) {
        Some(v) => Some(v),
        None => {
            errors.push(format!("[{tag}] {context}: numeric overflow"));
            None
        }
    }
}

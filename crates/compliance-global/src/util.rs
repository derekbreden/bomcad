//! Shared XML serialization, W3C C14N 1.0 canonicalization, offline `xmllint` XSD validation,
//! decimal tax rounding, and real OpenSSL RSA-2048 X.509 signing/verification utilities.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD as BASE64URL};
use bomcad_erp_core::{ErpError, ErpResult};
use rust_decimal::{Decimal, RoundingStrategy};
use tempfile::NamedTempFile;

/// Outcome of a single `xmllint` validation run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlLintOutcome {
    pub valid: bool,
    pub errors: Vec<String>,
}

/// Digest algorithm for OpenSSL hashing, signing, and verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestAlgorithm {
    Sha1,
    Sha256,
}

impl DigestAlgorithm {
    fn openssl_flag(self) -> &'static str {
        match self {
            Self::Sha1 => "-sha1",
            Self::Sha256 => "-sha256",
        }
    }
}

/// Real X.509 RSA-2048 certificate and private key pair generated via OpenSSL (`-sha256`).
#[derive(Debug, Clone)]
pub struct RsaX509Credentials {
    pub subject_cn: String,
    pub cert_pem: Vec<u8>,
    pub cert_der_b64: String,
    pub public_key_pem: Vec<u8>,
    pub private_key_pem: Vec<u8>,
}

impl RsaX509Credentials {
    /// Generates a real RSA-2048 self-signed X.509 certificate signed with SHA-256 via OpenSSL.
    pub fn generate_rsa2048(
        subject_cn: &str,
        org: &str,
        country_iso2: &str,
        serial_hex: Option<&str>,
    ) -> ErpResult<Self> {
        let key_file = NamedTempFile::new().map_err(ErpError::Io)?;
        let cert_file = NamedTempFile::new().map_err(ErpError::Io)?;
        let der_file = NamedTempFile::new().map_err(ErpError::Io)?;

        let subj = format!("/CN={subject_cn}/O={org}/C={country_iso2}");
        let mut args = vec![
            "req".to_string(),
            "-x509".to_string(),
            "-newkey".to_string(),
            "rsa:2048".to_string(),
            "-nodes".to_string(),
            "-sha256".to_string(),
            "-days".to_string(),
            "365".to_string(),
            "-subj".to_string(),
            subj,
        ];
        if let Some(serial) = serial_hex {
            args.push("-set_serial".to_string());
            args.push(serial.to_string());
        }
        args.push("-keyout".to_string());
        args.push(key_file.path().to_string_lossy().into_owned());
        args.push("-out".to_string());
        args.push(cert_file.path().to_string_lossy().into_owned());

        let req_out = Command::new(openssl_bin())
            .args(&args)
            .output()
            .map_err(|e| ErpError::Storage(format!("failed to execute openssl req: {e}")))?;

        if !req_out.status.success() {
            return Err(ErpError::Storage(format!(
                "openssl req failed: {}",
                String::from_utf8_lossy(&req_out.stderr)
            )));
        }

        let der_out = Command::new(openssl_bin())
            .args([
                "x509",
                "-in",
                &cert_file.path().to_string_lossy(),
                "-outform",
                "DER",
                "-out",
                &der_file.path().to_string_lossy(),
            ])
            .output()
            .map_err(|e| ErpError::Storage(format!("failed to execute openssl x509 -outform DER: {e}")))?;

        if !der_out.status.success() {
            return Err(ErpError::Storage(format!(
                "openssl x509 DER export failed: {}",
                String::from_utf8_lossy(&der_out.stderr)
            )));
        }

        let pubkey_out = Command::new(openssl_bin())
            .args([
                "x509",
                "-in",
                &cert_file.path().to_string_lossy(),
                "-pubkey",
                "-noout",
            ])
            .output()
            .map_err(|e| ErpError::Storage(format!("failed to execute openssl x509 -pubkey: {e}")))?;

        if !pubkey_out.status.success() {
            return Err(ErpError::Storage(format!(
                "openssl x509 pubkey export failed: {}",
                String::from_utf8_lossy(&pubkey_out.stderr)
            )));
        }

        let cert_pem = std::fs::read(cert_file.path()).map_err(ErpError::Io)?;
        let private_key_pem = std::fs::read(key_file.path()).map_err(ErpError::Io)?;
        let cert_der = std::fs::read(der_file.path()).map_err(ErpError::Io)?;
        let cert_der_b64 = BASE64.encode(cert_der);

        Ok(Self {
            subject_cn: subject_cn.to_string(),
            cert_pem,
            cert_der_b64,
            public_key_pem: pubkey_out.stdout,
            private_key_pem,
        })
    }

    /// Signs arbitrary bytes using this private key and the requested digest algorithm.
    pub fn sign_raw(&self, payload: &[u8], alg: DigestAlgorithm) -> ErpResult<Vec<u8>> {
        let mut key_file = NamedTempFile::new().map_err(ErpError::Io)?;
        key_file
            .write_all(&self.private_key_pem)
            .map_err(ErpError::Io)?;
        key_file.flush().map_err(ErpError::Io)?;

        let mut child = Command::new(openssl_bin())
            .args([
                "dgst",
                alg.openssl_flag(),
                "-sign",
                &key_file.path().to_string_lossy(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| ErpError::Storage(format!("failed to spawn openssl dgst -sign: {e}")))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(payload).map_err(ErpError::Io)?;
        }

        let out = child.wait_with_output().map_err(ErpError::Io)?;
        if !out.status.success() {
            return Err(ErpError::Storage(format!(
                "openssl dgst {} -sign failed: {}",
                alg.openssl_flag(),
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(out.stdout)
    }

    /// Signs arbitrary bytes and encodes the signature with standard Base64.
    pub fn sign_base64(&self, payload: &[u8], alg: DigestAlgorithm) -> ErpResult<String> {
        Ok(BASE64.encode(self.sign_raw(payload, alg)?))
    }

    /// Signs arbitrary bytes with RS256 (RSA-SHA256) and encodes with Base64URL (no padding) for JWTs.
    pub fn sign_rs256_base64url(&self, signing_input: &[u8]) -> ErpResult<String> {
        Ok(BASE64URL.encode(self.sign_raw(signing_input, DigestAlgorithm::Sha256)?))
    }
}

/// Computes a binary digest via OpenSSL (`-sha1` or `-sha256`) and returns Base64.
pub fn digest_base64(payload: &[u8], alg: DigestAlgorithm) -> ErpResult<String> {
    let mut child = Command::new(openssl_bin())
        .args(["dgst", alg.openssl_flag(), "-binary"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ErpError::Storage(format!("failed to spawn openssl dgst: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(payload).map_err(ErpError::Io)?;
    }

    let out = child.wait_with_output().map_err(ErpError::Io)?;
    if !out.status.success() {
        return Err(ErpError::Storage(format!(
            "openssl dgst {} failed: {}",
            alg.openssl_flag(),
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(BASE64.encode(&out.stdout))
}

/// Verifies an RSA signature against a Base64-encoded DER X.509 certificate via OpenSSL.
pub fn verify_with_cert_der_b64(
    payload: &[u8],
    sig_b64: &str,
    cert_der_b64: &str,
    alg: DigestAlgorithm,
) -> ErpResult<bool> {
    let cert_clean: String = cert_der_b64.chars().filter(|c| !c.is_whitespace()).collect();
    let sig_clean: String = sig_b64.chars().filter(|c| !c.is_whitespace()).collect();

    let cert_der = match BASE64.decode(&cert_clean) {
        Ok(b) => b,
        Err(_) => return Ok(false),
    };
    let sig_bytes = match BASE64.decode(&sig_clean) {
        Ok(b) => b,
        Err(_) => return Ok(false),
    };

    let mut der_file = NamedTempFile::new().map_err(ErpError::Io)?;
    der_file.write_all(&cert_der).map_err(ErpError::Io)?;
    der_file.flush().map_err(ErpError::Io)?;

    let pubkey_out = Command::new(openssl_bin())
        .args([
            "x509",
            "-inform",
            "DER",
            "-in",
            &der_file.path().to_string_lossy(),
            "-pubkey",
            "-noout",
        ])
        .output()
        .map_err(|e| ErpError::Storage(format!("failed to run openssl x509 -pubkey: {e}")))?;

    if !pubkey_out.status.success() {
        return Ok(false);
    }

    verify_with_pubkey_pem(payload, &sig_bytes, &pubkey_out.stdout, alg)
}

/// Verifies raw signature bytes against a PEM-encoded RSA public key via OpenSSL.
pub fn verify_with_pubkey_pem(
    payload: &[u8],
    sig_bytes: &[u8],
    pubkey_pem: &[u8],
    alg: DigestAlgorithm,
) -> ErpResult<bool> {
    let mut pubkey_file = NamedTempFile::new().map_err(ErpError::Io)?;
    pubkey_file.write_all(pubkey_pem).map_err(ErpError::Io)?;
    pubkey_file.flush().map_err(ErpError::Io)?;

    let mut sig_file = NamedTempFile::new().map_err(ErpError::Io)?;
    sig_file.write_all(sig_bytes).map_err(ErpError::Io)?;
    sig_file.flush().map_err(ErpError::Io)?;

    let mut child = Command::new(openssl_bin())
        .args([
            "dgst",
            alg.openssl_flag(),
            "-verify",
            &pubkey_file.path().to_string_lossy(),
            "-signature",
            &sig_file.path().to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ErpError::Storage(format!("failed to spawn openssl dgst -verify: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(payload).map_err(ErpError::Io)?;
    }

    let out = child.wait_with_output().map_err(ErpError::Io)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(out.status.success() && stdout.contains("Verified OK"))
}

/// Returns the vendored `crates/compliance-global/schemas` directory path.
pub fn schemas_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schemas")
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

/// Rounds a `Decimal` using half-away-from-zero (standard tax rounding) to `dp` decimal places.
pub fn round_tax(value: Decimal, dp: u32) -> Decimal {
    let mut rounded = value.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero);
    rounded.rescale(dp);
    rounded
}

/// Formats a `Decimal` with exact `dp` fractional digits using half-away-from-zero rounding.
pub fn format_tax_fixed(value: Decimal, dp: u32) -> String {
    round_tax(value, dp).to_string()
}

/// Rejects `<!DOCTYPE`, `<!ENTITY`, NUL bytes, non-UTF-8 bytes, and non-ASCII-compatible XML
/// encodings BEFORE invoking `xmllint`, preventing XXE local file disclosure, `--c14n` local file
/// expansion, and entity-expansion DoS.
pub fn reject_unsafe_xml_declarations(xml: &[u8]) -> Result<(), String> {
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

    let upper = text.to_ascii_uppercase();
    if upper.contains("<!ENTITY") {
        return Err(
            "[XML-Security] <!ENTITY> declarations are forbidden (XXE/entity-expansion protection)"
                .into(),
        );
    }
    if upper.contains("<!DOCTYPE") {
        return Err(
            "[XML-Security] <!DOCTYPE> declarations are forbidden (XXE/entity-expansion protection)"
                .into(),
        );
    }

    let mut reader = quick_xml::Reader::from_str(text);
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
            Ok(quick_xml::events::Event::DocType(_)) => {
                return Err(
                    "[XML-Security] <!DOCTYPE> declarations are forbidden (XXE/entity-expansion protection)"
                        .into(),
                );
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    Ok(())
}

/// Canonicalizes an XML fragment using W3C Canonical XML 1.0 (`xmllint --c14n -`).
pub fn canonicalize_xml_c14n(xml_fragment: &str) -> ErpResult<Vec<u8>> {
    if let Err(msg) = reject_unsafe_xml_declarations(xml_fragment.as_bytes()) {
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
    if let Err(msg) = reject_unsafe_xml_declarations(xml) {
        return Ok(XmlLintOutcome {
            valid: false,
            errors: vec![msg],
        });
    }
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

    let mut child = Command::new("xmllint")
        .args([
            "--nonet",
            "--noout",
            "--schema",
            &xsd_path.to_string_lossy(),
            "-",
        ])
        .env("XML_CATALOG_FILES", catalog_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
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

//! Deterministic HMAC-SHA256 PII masking for SAP HANA production-copy sandboxes.
//!
//! When `mask_pii = true`, replaces raw bank IBANs (`BUT0BK.IBAN`), tax/VAT identifiers
//! (`DFKKBPTAXNUM.TAXNUM`), personal emails (`ADR6.SMTP_ADDR`), street addresses, and phone numbers
//! with deterministic per-sandbox pseudonyms while preserving all SAP referential join keys
//! (`PARTNER`, `KUNNR`, `LIFNR`, `ADDRNUMBER`) and tagging every record with `pii_masked = true`.

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::hana::source::HanaRow;

type HmacSha256 = Hmac<Sha256>;

/// Deterministic per-sandbox PII pseudonymizer backed by HMAC-SHA256.
#[derive(Debug, Clone)]
pub struct PiiMasker {
    key: Vec<u8>,
}

impl PiiMasker {
    /// Creates a masker keyed by an arbitrary per-sandbox secret byte slice.
    pub fn new(secret_key: impl AsRef<[u8]>) -> Self {
        let bytes = secret_key.as_ref();
        let key = if bytes.is_empty() {
            b"bomcad-hana-sandbox-default-key".to_vec()
        } else {
            bytes.to_vec()
        };
        Self { key }
    }

    /// Derives a deterministic key scoped to a specific sandbox identifier / tenant slug.
    pub fn for_sandbox(sandbox_id: &str) -> Self {
        Self::new(format!("bomcad-hana-pii-v1:{sandbox_id}"))
    }

    fn hmac_hex(&self, domain: &str, value: &str, hex_chars: usize) -> String {
        let mut mac =
            HmacSha256::new_from_slice(&self.key).expect("HMAC-SHA256 accepts any key length");
        mac.update(domain.as_bytes());
        mac.update(b":");
        mac.update(value.trim().as_bytes());
        let encoded = hex::encode(mac.finalize().into_bytes());
        encoded[..hex_chars.min(encoded.len())].to_ascii_uppercase()
    }

    /// Masks an IBAN (`NO9386011117947` → `NO00-MASK-XXXXXXXX`), preserving only the 2-letter
    /// ISO country prefix so payment-rail analytics continue to work with zero raw bank digits.
    pub fn mask_iban(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let prefix: String = trimmed
            .chars()
            .take(2)
            .filter(|c| c.is_ascii_alphabetic())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let cc = if prefix.len() == 2 { prefix } else { "XX".to_string() };
        let digest = self.hmac_hex("iban", trimmed, 8);
        format!("{cc}00-MASK-{digest}")
    }

    /// Masks a bank account number (`BUT0BK.BANKN`).
    pub fn mask_bank_account(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("ACCT-MASK-{}", self.hmac_hex("bankn", trimmed, 8))
    }

    /// Masks a VAT / Tax ID (`NO987654321MVA` → `NO-MASK-XXXXXXXX`), preserving only the 2-letter
    /// jurisdiction prefix when present.
    pub fn mask_tax_id(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let prefix: String = trimmed
            .chars()
            .take(2)
            .filter(|c| c.is_ascii_alphabetic())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let cc = if prefix.len() == 2 { prefix } else { "TX".to_string() };
        let digest = self.hmac_hex("tax", trimmed, 8);
        format!("{cc}-MASK-{digest}")
    }

    /// Masks an email address (`ap@nordicmarine.no` → `bp-0000104200@sandbox.invalid` or
    /// `pii-<hash>@sandbox.invalid`).
    pub fn mask_email(&self, raw: &str, partner_hint: Option<&str>) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        if let Some(hint) = partner_hint.map(str::trim).filter(|s| !s.is_empty()) {
            let clean_hint: String = hint
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !clean_hint.is_empty() {
                return format!("bp-{}@sandbox.invalid", clean_hint.to_ascii_lowercase());
            }
        }
        let digest = self.hmac_hex("email", trimmed, 10).to_ascii_lowercase();
        format!("pii-{digest}@sandbox.invalid")
    }

    /// Masks a street address line (`KNA1.STRAS`, `LFA1.STRAS`, `ADRC.STREET`).
    pub fn mask_street(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("REDACTED-STREET-{}", self.hmac_hex("street", trimmed, 8))
    }

    /// Masks a telephone number (`TELF1`, `TEL_NUMBER`).
    pub fn mask_phone(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("+00-MASK-{}", self.hmac_hex("phone", trimmed, 8))
    }

    /// Masks all known PII columns in an SAP row in-place while preserving join keys
    /// (`PARTNER`, `KUNNR`, `LIFNR`, `ADDRNUMBER`, `MANDT`). Returns `true` if any value changed.
    pub fn mask_sap_row(&self, table: &str, row: &mut HanaRow, partner_hint: Option<&str>) -> bool {
        let _upper_table = table.trim().to_ascii_uppercase();
        let hint = partner_hint
            .or_else(|| row.get("PARTNER").map(String::as_str))
            .or_else(|| row.get("KUNNR").map(String::as_str))
            .or_else(|| row.get("LIFNR").map(String::as_str))
            .map(ToOwned::to_owned);

        let mut masked_any = false;
        let keys: Vec<String> = row.keys().cloned().collect();
        for col in keys {
            let Some(val) = row.get(&col).cloned() else {
                continue;
            };
            if val.trim().is_empty() {
                continue;
            }
            let replacement = match col.as_str() {
                "IBAN" => Some(self.mask_iban(&val)),
                "BANKN" | "BKREF" => Some(self.mask_bank_account(&val)),
                "TAXNUM" | "TAXNUMXL" | "STCEG" | "STCD1" | "STCD2" => Some(self.mask_tax_id(&val)),
                "SMTP_ADDR" | "SMTP_SRCH" | "EMAIL" => Some(self.mask_email(&val, hint.as_deref())),
                "STRAS" | "STREET" | "HOUSE_NUM1" => Some(self.mask_street(&val)),
                "TELF1" | "TEL_NUMBER" | "TELFX" | "PHONE" => Some(self.mask_phone(&val)),
                _ => None,
            };
            if let Some(masked) = replacement {
                row.insert(col, masked);
                masked_any = true;
            }
        }
        masked_any
    }
}

/// Scans arbitrary text or SQLite dumps for any forbidden raw PII substring, returning matches.
pub fn find_raw_pii_leaks<'a>(haystack: &str, raw_pii_literals: &[&'a str]) -> Vec<&'a str> {
    let lower_haystack = haystack.to_ascii_lowercase();
    raw_pii_literals
        .iter()
        .copied()
        .filter(|lit| {
            let t = lit.trim();
            !t.is_empty() && lower_haystack.contains(&t.to_ascii_lowercase())
        })
        .collect()
}

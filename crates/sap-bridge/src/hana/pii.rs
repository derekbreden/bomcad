//! Deterministic HMAC-SHA256 PII masking and fail-closed GDPR table denylist for SAP HANA
//! production-copy sandboxes.
//!
//! When `mask_pii = true`, replaces raw bank IBANs (`BUT0BK.IBAN`, `TIBAN.IBAN`, `REGUH.ZIBAN`),
//! bank account/routing numbers (`BANKN`, `ZBNKN`, `ZBNKL`, `FEBEP.KTONR`), counterparty/payee
//! names (`KOINH`, `REGUH.ZNME1`, `FEBEP.PARTN`), tax/VAT IDs (`DFKKBPTAXNUM.TAXNUM`,
//! `LFA1`/`KNA1.STCEG`/`STCD1..5`), personal attributes (`BUT000.NAME_FIRST`/`NAME_LAST`/`BIRTHDT`),
//! emails (`ADR6.SMTP_ADDR`), street addresses (`ADRC`, `STRAS`), phones (`ADR2`, `TELF1`),
//! remittance notes (`FEBRE.VWEZW`), and value-aware change-log entries (`CDPOS.VALUE_OLD`/`VALUE_NEW`)
//! with deterministic per-sandbox pseudonyms while preserving all SAP referential join keys
//! (`PARTNER`, `KUNNR`, `LIFNR`, `ADDRNUMBER`, `ADRNR`, `BANKS`, `BKONT`).

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::hana::source::{HanaRow, normalize_sap_table_name};

type HmacSha256 = Hmac<Sha256>;

/// Explicit fail-closed GDPR HR/Payroll/Security SAP tables skipped by default unless an admin
/// explicitly opts in via `HanaImportConfig::allow_gdpr_sensitive_tables = true`.
pub const GDPR_DENIED_EXACT_TABLES: &[&str] = &[
    "PCL1",
    "PCL2",
    "PCL3",
    "PCL4",
    "PA0002",
    "PA0008",
    "PA0009",
    "PA0105",
    "USR02",
    "USH02",
    "USH04",
    "USH10",
    "USH12",
    "DBTABLOG",
];

/// Returns `true` when `table` (optionally schema-qualified like `SAPHANADB.PA0009`) is on the
/// fail-closed GDPR HR/Payroll/Authentication denylist.
pub fn is_gdpr_denied_table(table: &str) -> bool {
    let canonical = normalize_sap_table_name(table);
    if canonical.is_empty() {
        return false;
    }
    if GDPR_DENIED_EXACT_TABLES.contains(&canonical.as_str()) {
        return true;
    }
    // All SAP HR personnel master infotypes (PA0000..PA0999), HR cluster tables (PCL*),
    // HR org/person planning tables (HRP*), and user security change logs (USH0*/USH1*).
    if canonical.starts_with("PA0") && canonical.len() == 6 && canonical[3..].bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if canonical.starts_with("PCL") && canonical.len() >= 4 && canonical.as_bytes()[3].is_ascii_digit() {
        return true;
    }
    if canonical.starts_with("HRP") && canonical.len() >= 4 && canonical.as_bytes()[3].is_ascii_digit() {
        return true;
    }
    if canonical.starts_with("USH") && canonical.len() >= 4 && canonical.as_bytes()[3].is_ascii_digit() {
        return true;
    }
    false
}

/// Returns a clear human-readable GDPR exclusion policy note for a denied table.
pub fn gdpr_denial_reason(table: &str) -> String {
    let canonical = normalize_sap_table_name(table);
    if canonical.starts_with("PCL") {
        format!(
            "GDPR fail-closed exclusion: {canonical} is an SAP HR Payroll/Time cluster table containing employee compensation/PII."
        )
    } else if canonical.starts_with("PA0") || canonical.starts_with("HRP") {
        format!(
            "GDPR fail-closed exclusion: {canonical} is an SAP HCM personal data infotype table (employee identity/pay/bank/contact)."
        )
    } else if canonical == "USR02" || canonical.starts_with("USH") {
        format!(
            "GDPR/InfoSec fail-closed exclusion: {canonical} stores SAP user password hashes and authentication security logs."
        )
    } else {
        format!(
            "GDPR/InfoSec fail-closed exclusion: {canonical} is a restricted audit/sensitive table excluded by default."
        )
    }
}

/// Returns `true` when an SAP field name (e.g. from `CDPOS.FNAME` or table metadata) holds PII or
/// sensitive bank/tax data that must be pseudonymized when `mask_pii = true`.
pub fn is_pii_field_name(col: &str) -> bool {
    matches!(
        col.trim().to_ascii_uppercase().as_str(),
        "IBAN"
            | "ZIBAN"
            | "BANKN"
            | "BKREF"
            | "ZBNKN"
            | "ZBNKL"
            | "KTONR"
            | "TAXNUM"
            | "TAXNUMXL"
            | "STCEG"
            | "STCD1"
            | "STCD2"
            | "STCD3"
            | "STCD4"
            | "STCD5"
            | "SMTP_ADDR"
            | "SMTP_SRCH"
            | "EMAIL"
            | "STRAS"
            | "STREET"
            | "HOUSE_NUM1"
            | "MC_STREET"
            | "STR_SUPPL1"
            | "STR_SUPPL2"
            | "STR_SUPPL3"
            | "TELF1"
            | "TEL_NUMBER"
            | "TELNR_LONG"
            | "TELNR_CALL"
            | "TELFX"
            | "PHONE"
            | "MOBILE"
            | "NAME_FIRST"
            | "NAME_LAST"
            | "BIRTHDT"
            | "BIRTHPL"
            | "KOINH"
            | "ZNME1"
            | "ZNME2"
            | "EMPFG"
            | "PARTN"
            | "VWEZW"
    )
}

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

    /// Masks a bank account number (`BUT0BK.BANKN`, `TIBAN.BANKN`, `REGUH.ZBNKN`, `FEBEP.KTONR`).
    pub fn mask_bank_account(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("ACCT-MASK-{}", self.hmac_hex("bankn", trimmed, 8))
    }

    /// Masks a bank routing/clearing key (`REGUH.ZBNKL`).
    pub fn mask_bank_routing(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("BANKL-MASK-{}", self.hmac_hex("bankl", trimmed, 8))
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

    /// Masks a street address line (`KNA1.STRAS`, `LFA1.STRAS`, `ADRC.STREET`, `MC_STREET`).
    pub fn mask_street(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("REDACTED-STREET-{}", self.hmac_hex("street", trimmed, 8))
    }

    /// Masks a telephone number (`TELF1`, `TEL_NUMBER`, `TELNR_LONG`).
    pub fn mask_phone(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("+00-MASK-{}", self.hmac_hex("phone", trimmed, 8))
    }

    /// Masks a personal name, bank account holder, or payment counterparty (`NAME_FIRST`,
    /// `NAME_LAST`, `KOINH`, `REGUH.ZNME1`, `REGUH.EMPFG`, `FEBEP.PARTN`).
    pub fn mask_person_name(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("PERSON-MASK-{}", self.hmac_hex("person", trimmed, 8))
    }

    /// Masks a birth date or birthplace (`BUT000.BIRTHDT`, `BIRTHPL`).
    pub fn mask_birth_info(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("REDACTED-DOB-{}", self.hmac_hex("dob", trimmed, 6))
    }

    /// Masks sensitive bank-statement remittance / payment reference text (`FEBRE.VWEZW`).
    pub fn mask_remittance(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        format!("REDACTED-REMIT-{}", self.hmac_hex("remit", trimmed, 8))
    }

    /// Masks an arbitrary field value according to its SAP field name (used directly for both
    /// standard table columns and value-aware `CDPOS.VALUE_OLD`/`VALUE_NEW` masking).
    pub fn mask_value_for_field(
        &self,
        table_upper: &str,
        field_upper: &str,
        val: &str,
        partner_hint: Option<&str>,
    ) -> Option<String> {
        if val.trim().is_empty() {
            return None;
        }
        match field_upper {
            "IBAN" | "ZIBAN" => Some(self.mask_iban(val)),
            "BANKN" | "BKREF" | "ZBNKN" | "KTONR" => Some(self.mask_bank_account(val)),
            "ZBNKL" => Some(self.mask_bank_routing(val)),
            "TAXNUM" | "TAXNUMXL" | "STCEG" | "STCD1" | "STCD2" | "STCD3" | "STCD4" | "STCD5" => {
                Some(self.mask_tax_id(val))
            }
            "SMTP_ADDR" | "SMTP_SRCH" | "EMAIL" => Some(self.mask_email(val, partner_hint)),
            "STRAS" | "STREET" | "HOUSE_NUM1" | "MC_STREET" | "STR_SUPPL1" | "STR_SUPPL2"
            | "STR_SUPPL3" => Some(self.mask_street(val)),
            "TELF1" | "TEL_NUMBER" | "TELNR_LONG" | "TELNR_CALL" | "TELFX" | "PHONE"
            | "MOBILE" => Some(self.mask_phone(val)),
            "NAME_FIRST" | "NAME_LAST" | "KOINH" | "ZNME1" | "ZNME2" | "EMPFG" => {
                Some(self.mask_person_name(val))
            }
            "BIRTHDT" | "BIRTHPL" => Some(self.mask_birth_info(val)),
            "PARTN" if table_upper == "FEBEP" || table_upper == "CDPOS" => {
                Some(self.mask_person_name(val))
            }
            "VWEZW" if table_upper == "FEBRE" || table_upper == "FEBEP" => {
                Some(self.mask_remittance(val))
            }
            _ => None,
        }
    }

    /// Masks all known PII columns in an SAP row in-place while preserving join keys
    /// (`PARTNER`, `KUNNR`, `LIFNR`, `ADDRNUMBER`, `ADRNR`, `MANDT`). Returns `true` if any value changed.
    pub fn mask_sap_row(&self, table: &str, row: &mut HanaRow, partner_hint: Option<&str>) -> bool {
        let upper_table = normalize_sap_table_name(table);
        let hint = partner_hint
            .or_else(|| row.get("PARTNER").map(String::as_str))
            .or_else(|| row.get("KUNNR").map(String::as_str))
            .or_else(|| row.get("LIFNR").map(String::as_str))
            .map(ToOwned::to_owned);

        let mut masked_any = false;

        // Value-aware masking for SAP Change Document items (`CDPOS`): whenever `FNAME` refers to
        // a sensitive PII/bank/tax field, mask BOTH `VALUE_OLD` and `VALUE_NEW` using the target
        // field's deterministic pseudonymizer so zero raw IBANs/accounts/emails leak via audit logs!
        if upper_table == "CDPOS" {
            let fname = row
                .get("FNAME")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if is_pii_field_name(&fname) {
                let cd_hint: Option<String> = hint
                    .clone()
                    .or_else(|| row.get("OBJECTID").cloned());
                for val_col in ["VALUE_OLD", "VALUE_NEW"] {
                    if let Some(raw_val) = row.get(val_col).cloned()
                        && !raw_val.trim().is_empty()
                        && let Some(masked) =
                            self.mask_value_for_field("CDPOS", &fname, &raw_val, cd_hint.as_deref())
                    {
                        row.insert(val_col.to_string(), masked);
                        masked_any = true;
                    }
                }
            }
        }

        let keys: Vec<String> = row.keys().cloned().collect();
        for col in keys {
            let Some(val) = row.get(&col).cloned() else {
                continue;
            };
            if val.trim().is_empty() {
                continue;
            }
            if let Some(masked) =
                self.mask_value_for_field(&upper_table, col.as_str(), &val, hint.as_deref())
            {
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

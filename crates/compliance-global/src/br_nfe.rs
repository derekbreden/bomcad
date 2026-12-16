//! Brazil SEFAZ NF-e 4.00 statutory e-invoicing compliance pack (`jurisdiction_code = "BR"`),
//! real CNPJ mod-11 & 44-digit Chave de Acesso validation, real Brazilian tax calculation
//! (ICMS / IPI / PIS / COFINS / CFOP / NCM), XMLDSig `<Signature>` signed with OpenSSL RSA-2048
//! test A1 X.509 certificate, offline `xmllint --nonet --schema nfe_v4.00.xsd` / `procNFe_v4.00.xsd`
//! validation, and [`MockSefazTransport`] authorization into `<nfeProc>`.

use std::collections::BTreeMap;
use std::fmt::Write as FmtWrite;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use bomcad_erp_core::{
    ComplianceArtifact, CompliancePack, EInvoiceTransport, ErpError, ErpResult, InvoiceKind,
    TaxBreakdownLine, TaxCalculationResult, TaxInvoice, Unit, ValidationReport,
};
use chrono::{FixedOffset, Utc};
use quick_xml::Reader;
use quick_xml::events::Event;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::util::{
    DigestAlgorithm, RsaX509Credentials, canonicalize_xml_c14n, checked_div_dec, checked_mul_dec,
    checked_sub_dec, checked_sum_dec, digest_base64, escape_xml, format_tax_fixed, round_tax,
    schemas_dir, validate_xsd, verify_with_cert_der_b64,
};

pub const NFE_NAMESPACE: &str = "http://www.portalfiscal.inf.br/nfe";
pub const XMLDSIG_NAMESPACE: &str = "http://www.w3.org/2000/09/xmldsig#";
pub const NFE_VERSION: &str = "4.00";

const C14N_ALG: &str = "http://www.w3.org/TR/2001/REC-xml-c14n-20010315";
const ENVELOPED_SIG_ALG: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";
const RSA_SHA1_ALG: &str = "http://www.w3.org/2000/09/xmldsig#rsa-sha1";
const SHA1_ALG: &str = "http://www.w3.org/2000/09/xmldsig#sha1";

/// Default São Paulo Inscrição Estadual (valid SP IE format) when not explicitly configured.
pub const DEFAULT_SP_IE: &str = "110042490114";
/// Default industrial hardware NCM (electrical control panels / assemblies).
pub const DEFAULT_NCM: &str = "85371090";

// ============================================================================
// IBGE UF & Municipality Tables + BACEN Country Codes
// ============================================================================

/// Official IBGE state (`UF`) entry with 2-digit `cUF`, default capital 7-digit `cMun`, and
/// capital name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IbgeState {
    pub uf: &'static str,
    pub cuf: &'static str,
    pub capital_cmun: &'static str,
    pub capital_name: &'static str,
    /// True for South/Southeast states (used in Senado Federal inter-state ICMS 12% vs 7% rule).
    pub is_south_or_southeast: bool,
}

pub const IBGE_STATES: &[IbgeState] = &[
    IbgeState { uf: "RO", cuf: "11", capital_cmun: "1100205", capital_name: "PORTO VELHO", is_south_or_southeast: false },
    IbgeState { uf: "AC", cuf: "12", capital_cmun: "1200401", capital_name: "RIO BRANCO", is_south_or_southeast: false },
    IbgeState { uf: "AM", cuf: "13", capital_cmun: "1302603", capital_name: "MANAUS", is_south_or_southeast: false },
    IbgeState { uf: "RR", cuf: "14", capital_cmun: "1400100", capital_name: "BOA VISTA", is_south_or_southeast: false },
    IbgeState { uf: "PA", cuf: "15", capital_cmun: "1501402", capital_name: "BELEM", is_south_or_southeast: false },
    IbgeState { uf: "AP", cuf: "16", capital_cmun: "1600303", capital_name: "MACAPA", is_south_or_southeast: false },
    IbgeState { uf: "TO", cuf: "17", capital_cmun: "1721000", capital_name: "PALMAS", is_south_or_southeast: false },
    IbgeState { uf: "MA", cuf: "21", capital_cmun: "2111300", capital_name: "SAO LUIS", is_south_or_southeast: false },
    IbgeState { uf: "PI", cuf: "22", capital_cmun: "2211001", capital_name: "TERESINA", is_south_or_southeast: false },
    IbgeState { uf: "CE", cuf: "23", capital_cmun: "2304400", capital_name: "FORTALEZA", is_south_or_southeast: false },
    IbgeState { uf: "RN", cuf: "24", capital_cmun: "2408102", capital_name: "NATAL", is_south_or_southeast: false },
    IbgeState { uf: "PB", cuf: "25", capital_cmun: "2507507", capital_name: "JOAO PESSOA", is_south_or_southeast: false },
    IbgeState { uf: "PE", cuf: "26", capital_cmun: "2611606", capital_name: "RECIFE", is_south_or_southeast: false },
    IbgeState { uf: "AL", cuf: "27", capital_cmun: "2704302", capital_name: "MACEIO", is_south_or_southeast: false },
    IbgeState { uf: "SE", cuf: "28", capital_cmun: "2800308", capital_name: "ARACAJU", is_south_or_southeast: false },
    IbgeState { uf: "BA", cuf: "29", capital_cmun: "2927408", capital_name: "SALVADOR", is_south_or_southeast: false },
    IbgeState { uf: "MG", cuf: "31", capital_cmun: "3106200", capital_name: "BELO HORIZONTE", is_south_or_southeast: true },
    IbgeState { uf: "ES", cuf: "32", capital_cmun: "3205309", capital_name: "VITORIA", is_south_or_southeast: false },
    IbgeState { uf: "RJ", cuf: "33", capital_cmun: "3304557", capital_name: "RIO DE JANEIRO", is_south_or_southeast: true },
    IbgeState { uf: "SP", cuf: "35", capital_cmun: "3550308", capital_name: "SAO PAULO", is_south_or_southeast: true },
    IbgeState { uf: "PR", cuf: "41", capital_cmun: "4106902", capital_name: "CURITIBA", is_south_or_southeast: true },
    IbgeState { uf: "SC", cuf: "42", capital_cmun: "4205407", capital_name: "FLORIANOPOLIS", is_south_or_southeast: true },
    IbgeState { uf: "RS", cuf: "43", capital_cmun: "4314902", capital_name: "PORTO ALEGRE", is_south_or_southeast: true },
    IbgeState { uf: "MS", cuf: "50", capital_cmun: "5002704", capital_name: "CAMPO GRANDE", is_south_or_southeast: false },
    IbgeState { uf: "MT", cuf: "51", capital_cmun: "5103403", capital_name: "CUIABA", is_south_or_southeast: false },
    IbgeState { uf: "GO", cuf: "52", capital_cmun: "5208707", capital_name: "GOIANIA", is_south_or_southeast: false },
    IbgeState { uf: "DF", cuf: "53", capital_cmun: "5300108", capital_name: "BRASILIA", is_south_or_southeast: false },
];

/// Selected major Brazilian industrial municipalities beyond state capitals (UF, city, 7-digit IBGE).
const EXTRA_MUNICIPALITIES: &[(&str, &str, &str)] = &[
    ("SP", "CAMPINAS", "3509502"),
    ("SP", "SAO BERNARDO DO CAMPO", "3548708"),
    ("SP", "GUARULHOS", "3518800"),
    ("SP", "SANTOS", "3548500"),
    ("SP", "SOROCABA", "3552205"),
    ("SP", "SAO JOSE DOS CAMPOS", "3549904"),
    ("SP", "JUNDIAI", "3525904"),
    ("RJ", "NITEROI", "3303302"),
    ("RJ", "DUQUE DE CAXIAS", "3301702"),
    ("PR", "LONDRINA", "4113700"),
    ("PR", "SAO JOSE DOS PINHAIS", "4125506"),
    ("SC", "JOINVILLE", "4209102"),
    ("SC", "BLUMENAU", "4202404"),
    ("MG", "CONTAGEM", "3118601"),
    ("MG", "BETIM", "3106705"),
    ("RS", "CAXIAS DO SUL", "4305108"),
];

/// Looks up an official IBGE state record by 2-letter UF (e.g. `"SP"`, `"RJ"`, `"PR"`).
pub fn lookup_ibge_state(uf: &str) -> ErpResult<&'static IbgeState> {
    let norm = uf.trim().to_ascii_uppercase();
    IBGE_STATES
        .iter()
        .find(|s| s.uf == norm)
        .ok_or_else(|| ErpError::Validation(format!("unknown Brazilian IBGE UF '{uf}'")))
}

/// Looks up an official IBGE state record by 2-digit numeric `cUF` (e.g. `"35"` -> SP).
pub fn lookup_ibge_state_by_code(cuf: &str) -> ErpResult<&'static IbgeState> {
    let norm = cuf.trim();
    IBGE_STATES
        .iter()
        .find(|s| s.cuf == norm)
        .ok_or_else(|| ErpError::Validation(format!("unknown Brazilian IBGE cUF '{cuf}'")))
}

/// Resolves a 7-digit IBGE municipality code (`cMun`) from UF + city name (falling back to the
/// state capital's official IBGE code when the exact city is not in the embedded table).
pub fn resolve_ibge_municipality(uf: &str, city: &str) -> ErpResult<(&'static str, String)> {
    let st = lookup_ibge_state(uf)?;
    let norm_city = strip_br_accents(city).to_ascii_uppercase();
    if norm_city == st.capital_name {
        return Ok((st.capital_cmun, st.capital_name.to_string()));
    }
    for &(m_uf, m_name, m_code) in EXTRA_MUNICIPALITIES {
        if m_uf == st.uf && m_name == norm_city {
            return Ok((m_code, m_name.to_string()));
        }
    }
    let display = if norm_city.len() >= 2 {
        norm_city
    } else {
        st.capital_name.to_string()
    };
    Ok((st.capital_cmun, display))
}

/// Maps ISO-3166 alpha-2 country codes to official BACEN `cPais` / `xPais` values required by SEFAZ.
pub fn iso2_to_bacen_country(iso2: &str) -> (&'static str, &'static str) {
    match iso2.trim().to_ascii_uppercase().as_str() {
        "BR" => ("1058", "BRASIL"),
        "US" => ("2496", "ESTADOS UNIDOS"),
        "DE" => ("0230", "ALEMANHA"),
        "MX" => ("4936", "MEXICO"),
        "IN" => ("3611", "INDIA"),
        "CA" => ("1496", "CANADA"),
        "GB" => ("6289", "REINO UNIDO"),
        "FR" => ("2755", "FRANCA"),
        "IT" => ("3867", "ITALIA"),
        "ES" => ("2453", "ESPANHA"),
        "JP" => ("3999", "JAPAO"),
        "CN" => ("1600", "CHINA"),
        "AR" => ("0639", "ARGENTINA"),
        "CL" => ("1589", "CHILE"),
        "CO" => ("1694", "COLOMBIA"),
        "NL" => ("5738", "PAISES BAIXOS"),
        "CH" => ("7676", "SUICA"),
        _ => ("2496", "ESTADOS UNIDOS"),
    }
}

fn strip_br_accents(s: &str) -> String {
    s.trim()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 'A',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'É' | 'È' | 'Ê' | 'Ë' => 'E',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'Í' | 'Ì' | 'Î' | 'Ï' => 'I',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => 'O',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'Ú' | 'Ù' | 'Û' | 'Ü' => 'U',
            'ç' => 'c',
            'Ç' => 'C',
            other => other,
        })
        .collect()
}

// ============================================================================
// CNPJ Mod-11 Validation & 44-Digit Chave de Acesso Generation / Verification
// ============================================================================

/// Strips punctuation (`.`, `/`, `-`, spaces) from a Brazilian CNPJ string.
pub fn normalize_cnpj(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Computes the two Receita Federal mod-11 check digits for a 12-digit CNPJ base and returns the
/// complete 14-digit CNPJ.
pub fn compute_cnpj_with_check_digits(base12: &str) -> ErpResult<String> {
    let digits: Vec<u32> = base12
        .chars()
        .filter(|c| c.is_ascii_digit())
        .map(|c| c as u32 - '0' as u32)
        .collect();
    if digits.len() != 12 {
        return Err(ErpError::Validation(format!(
            "CNPJ base '{base12}' must have exactly 12 digits"
        )));
    }
    const W1: [u32; 12] = [5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2];
    const W2: [u32; 13] = [6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2];

    let s1: u32 = digits.iter().zip(W1).map(|(d, w)| d * w).sum();
    let r1 = s1 % 11;
    let d1 = if r1 < 2 { 0 } else { 11 - r1 };

    let mut d13 = digits.clone();
    d13.push(d1);
    let s2: u32 = d13.iter().zip(W2).map(|(d, w)| d * w).sum();
    let r2 = s2 % 11;
    let d2 = if r2 < 2 { 0 } else { 11 - r2 };

    let mut out = String::with_capacity(14);
    for d in digits {
        out.push(char::from_digit(d, 10).unwrap());
    }
    out.push(char::from_digit(d1, 10).unwrap());
    out.push(char::from_digit(d2, 10).unwrap());
    Ok(out)
}

/// Validates a Brazilian CNPJ (14 digits, rejects repeated-digit sequences, verifies both mod-11
/// check digits) and returns the canonical 14-digit string.
pub fn validate_cnpj(raw: &str) -> ErpResult<String> {
    let digits = normalize_cnpj(raw);
    if digits.len() != 14 {
        return Err(ErpError::Validation(format!(
            "invalid Brazilian CNPJ '{raw}': must contain 14 numeric digits"
        )));
    }
    let first = digits.as_bytes()[0];
    if digits.bytes().all(|b| b == first) {
        return Err(ErpError::Validation(format!(
            "invalid Brazilian CNPJ '{raw}': all digits identical"
        )));
    }
    let expected = compute_cnpj_with_check_digits(&digits[..12])?;
    if digits != expected {
        return Err(ErpError::Validation(format!(
            "invalid Brazilian CNPJ '{raw}': mod-11 check digits mismatch (expected suffix '{}', got '{}')",
            &expected[12..],
            &digits[12..]
        )));
    }
    Ok(digits)
}

/// Validates an 8-digit Brazilian NCM (Nomenclatura Comum do Mercosul) code.
pub fn validate_ncm(code: &str) -> ErpResult<String> {
    let digits: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() != 8 || digits == "00000000" {
        return Err(ErpError::Validation(format!(
            "invalid Brazilian NCM '{code}': must be 8 non-zero numeric digits"
        )));
    }
    Ok(digits)
}

/// Components of the 44-digit SEFAZ NF-e Chave de Acesso.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChaveAcessoParts {
    /// 2-digit IBGE state code (e.g. `"35"` for SP).
    pub cuf: String,
    /// 4-digit emission year/month (`AAMM`, e.g. `"2612"`).
    pub aamm: String,
    /// 14-digit issuer CNPJ.
    pub cnpj: String,
    /// 2-digit document model (`"55"` for NF-e).
    pub modelo: String,
    /// 3-digit zero-padded series (`000`..`999`).
    pub serie: String,
    /// 9-digit zero-padded invoice number (`000000001`..`999999999`).
    pub nnf: String,
    /// 1-digit emission mode (`"1"` Normal).
    pub tp_emis: String,
    /// 8-digit numeric random/security code (`cNF`).
    pub cnf: String,
    /// 1-digit mod-11 check digit (`cDV`).
    pub cdv: u8,
}

/// Computes the official SEFAZ mod-11 check digit (`cDV`) for the 43-digit prefix of a Chave de Acesso.
pub fn compute_chave_dv(prefix43: &str) -> ErpResult<u8> {
    if prefix43.len() != 43 || !prefix43.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ErpError::Validation(format!(
            "Chave de Acesso prefix must be 43 ASCII digits, got len {}",
            prefix43.len()
        )));
    }
    let mut weight = 2u32;
    let mut sum = 0u32;
    for b in prefix43.bytes().rev() {
        let d = (b - b'0') as u32;
        sum += d * weight;
        weight = if weight == 9 { 2 } else { weight + 1 };
    }
    let rem = sum % 11;
    let dv = if rem <= 1 { 0 } else { 11 - rem };
    Ok(dv as u8)
}

/// Generates a real 44-digit SEFAZ Chave de Acesso with mod-11 check digit `cDV`.
#[allow(clippy::too_many_arguments)]
pub fn generate_chave_acesso(
    cuf: &str,
    aamm: &str,
    cnpj: &str,
    modelo: &str,
    serie: u32,
    nnf: u32,
    tp_emis: u8,
    cnf: &str,
) -> ErpResult<(String, ChaveAcessoParts)> {
    lookup_ibge_state_by_code(cuf)?;
    if aamm.len() != 4 || !aamm.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ErpError::Validation(format!(
            "invalid Chave de Acesso AAMM '{aamm}'"
        )));
    }
    let month: u32 = aamm[2..4].parse().unwrap_or(0);
    if !(1..=12).contains(&month) {
        return Err(ErpError::Validation(format!(
            "invalid Chave de Acesso month in AAMM '{aamm}'"
        )));
    }
    let clean_cnpj = validate_cnpj(cnpj)?;
    if modelo != "55" && modelo != "65" {
        return Err(ErpError::Validation(format!(
            "invalid NF-e model '{modelo}': expected 55 or 65"
        )));
    }
    if serie > 999 {
        return Err(ErpError::Validation(format!(
            "invalid NF-e serie {serie}: must be 0..=999"
        )));
    }
    if nnf == 0 || nnf > 999_999_999 {
        return Err(ErpError::Validation(format!(
            "invalid NF-e nNF {nnf}: must be 1..=999999999"
        )));
    }
    if !(1..=9).contains(&tp_emis) {
        return Err(ErpError::Validation(format!(
            "invalid NF-e tpEmis {tp_emis}: must be 1..=9"
        )));
    }
    if cnf.len() != 8 || !cnf.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ErpError::Validation(format!(
            "invalid NF-e cNF '{cnf}': must be 8 numeric digits"
        )));
    }

    let serie_str = format!("{serie:03}");
    let nnf_str = format!("{nnf:09}");
    let tp_emis_str = tp_emis.to_string();
    let prefix43 = format!(
        "{cuf}{aamm}{clean_cnpj}{modelo}{serie_str}{nnf_str}{tp_emis_str}{cnf}"
    );
    let cdv = compute_chave_dv(&prefix43)?;
    let chave44 = format!("{prefix43}{cdv}");

    Ok((
        chave44,
        ChaveAcessoParts {
            cuf: cuf.to_string(),
            aamm: aamm.to_string(),
            cnpj: clean_cnpj,
            modelo: modelo.to_string(),
            serie: serie_str,
            nnf: nnf_str,
            tp_emis: tp_emis_str,
            cnf: cnf.to_string(),
            cdv,
        },
    ))
}

/// Verifies a 44-digit SEFAZ Chave de Acesso (length, numeric format, IBGE cUF, month, CNPJ mod-11,
/// and chave mod-11 check digit `cDV`).
pub fn verify_chave_acesso(chave44: &str) -> ErpResult<ChaveAcessoParts> {
    let trimmed = chave44.trim();
    if trimmed.len() != 44 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ErpError::Validation(format!(
            "invalid Chave de Acesso '{chave44}': must be 44 ASCII digits"
        )));
    }
    let cuf = &trimmed[0..2];
    let aamm = &trimmed[2..6];
    let cnpj = &trimmed[6..20];
    let modelo = &trimmed[20..22];
    let serie = &trimmed[22..25];
    let nnf = &trimmed[25..34];
    let tp_emis = &trimmed[34..35];
    let cnf = &trimmed[35..43];
    let actual_dv = trimmed.as_bytes()[43] - b'0';

    lookup_ibge_state_by_code(cuf)?;
    let month: u32 = aamm[2..4].parse().unwrap_or(0);
    if !(1..=12).contains(&month) {
        return Err(ErpError::Validation(format!(
            "invalid month '{aamm}' in Chave de Acesso"
        )));
    }
    validate_cnpj(cnpj)?;
    if modelo != "55" && modelo != "65" {
        return Err(ErpError::Validation(format!(
            "invalid NF-e model '{modelo}' in Chave de Acesso"
        )));
    }
    let expected_dv = compute_chave_dv(&trimmed[..43])?;
    if actual_dv != expected_dv {
        return Err(ErpError::Validation(format!(
            "Chave de Acesso mod-11 check digit mismatch: expected cDV={expected_dv}, got {actual_dv}"
        )));
    }

    Ok(ChaveAcessoParts {
        cuf: cuf.to_string(),
        aamm: aamm.to_string(),
        cnpj: cnpj.to_string(),
        modelo: modelo.to_string(),
        serie: serie.to_string(),
        nnf: nnf.to_string(),
        tp_emis: tp_emis.to_string(),
        cnf: cnf.to_string(),
        cdv: actual_dv,
    })
}

fn derive_deterministic_cnf(seed: &str, nnf: u32) -> String {
    let digest = Sha256::digest(seed.as_bytes());
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 89_999_999 + 10_000_000;
    let adjusted = if num == nnf { num + 1 } else { num };
    format!("{adjusted:08}")
}

// ============================================================================
// Brazilian Tax Classification & Calculation (ICMS, IPI, PIS, COFINS, CFOP)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrOperationKind {
    /// Intra-state domestic operation (`idDest=1`, `CFOP=5101`).
    IntraState,
    /// Inter-state domestic operation (`idDest=2`, `CFOP=6101`).
    InterState,
    /// Foreign export operation (`idDest=3`, `CFOP=7101`).
    Export,
}

impl BrOperationKind {
    pub fn id_dest(self) -> &'static str {
        match self {
            Self::IntraState => "1",
            Self::InterState => "2",
            Self::Export => "3",
        }
    }

    pub fn cfop(self) -> &'static str {
        match self {
            Self::IntraState => "5101",
            Self::InterState => "6101",
            Self::Export => "7101",
        }
    }

    pub fn nat_op(self) -> &'static str {
        match self {
            Self::IntraState => "VENDA DE PRODUCAO DO ESTABELECIMENTO",
            Self::InterState => "VENDA DE PRODUCAO DO ESTABELECIMENTO INTERESTADUAL",
            Self::Export => "EXPORTACAO DE MERCADORIA PRODUCAO PROPRIA",
        }
    }
}

/// Determines the statutory ICMS rate (fraction: `0.18`, `0.12`, `0.07`, or `0.00`).
pub fn resolve_icms_rate(
    op: BrOperationKind,
    seller_uf: &str,
    buyer_uf: &str,
    explicit_line_rate: Decimal,
) -> ErpResult<Decimal> {
    if op == BrOperationKind::Export {
        return Ok(Decimal::ZERO);
    }
    let valid_explicit = explicit_line_rate == Decimal::new(18, 2)
        || explicit_line_rate == Decimal::new(12, 2)
        || explicit_line_rate == Decimal::new(7, 2);
    if valid_explicit {
        return Ok(explicit_line_rate);
    }
    match op {
        BrOperationKind::IntraState => Ok(Decimal::new(18, 2)),
        BrOperationKind::InterState => {
            let seller = lookup_ibge_state(seller_uf)?;
            let buyer = lookup_ibge_state(buyer_uf)?;
            // Senado Federal Resolução 22/1989:
            // South/Southeast (SP, RJ, MG, PR, SC, RS) -> North/Northeast/Center-West/ES = 7%
            // Otherwise inter-state = 12%.
            if seller.is_south_or_southeast && !buyer.is_south_or_southeast {
                Ok(Decimal::new(7, 2))
            } else {
                Ok(Decimal::new(12, 2))
            }
        }
        BrOperationKind::Export => Ok(Decimal::ZERO),
    }
}

fn classify_operation(invoice: &TaxInvoice) -> ErpResult<BrOperationKind> {
    let buyer_country = invoice.buyer.country_iso2.trim().to_ascii_uppercase();
    if buyer_country != "BR" || invoice.export_code.as_deref() == Some("02") {
        return Ok(BrOperationKind::Export);
    }
    let seller_st = lookup_ibge_state(&invoice.seller.state)?;
    let buyer_st = lookup_ibge_state(&invoice.buyer.state)?;
    if seller_st.uf == buyer_st.uf {
        Ok(BrOperationKind::IntraState)
    } else {
        Ok(BrOperationKind::InterState)
    }
}

fn unit_to_br_ucom(unit: Unit) -> &'static str {
    match unit {
        Unit::Ea => "UN",
        Unit::Pair => "PR",
        Unit::Set => "CJ",
        Unit::Pack => "CX",
        Unit::Roll => "RL",
        Unit::Mm => "MM",
        Unit::Cm => "CM",
        Unit::M => "MT",
        Unit::Km => "KM",
        Unit::In => "POL",
        Unit::Ft => "PE",
        Unit::Yd => "YD",
        Unit::Mg => "MG",
        Unit::G => "GR",
        Unit::Kg => "KG",
        Unit::Lb => "LB",
        Unit::Oz => "OZ",
        Unit::Ml | Unit::Cm3 => "ML",
        Unit::L => "LT",
        Unit::M3 => "M3",
        Unit::Gal => "GL",
        Unit::Mm3 => "MM3",
        Unit::Mm2 => "MM2",
        Unit::Cm2 => "CM2",
        Unit::M2 => "M2",
        Unit::Ft2 => "FT2",
        Unit::Sec => "SEG",
        Unit::Min => "MIN",
        Unit::Hr => "HR",
        Unit::Day => "DIA",
        Unit::Amp => "AMP",
        Unit::Volt => "VLT",
        Unit::Watt => "WTT",
        Unit::Kw => "KW",
    }
}

// ============================================================================
// Default A1 Test X.509 Certificate (OpenSSL RSA-2048 SHA-256)
// ============================================================================

fn default_a1_credentials() -> ErpResult<&'static RsaX509Credentials> {
    static A1_CREDS: OnceLock<RsaX509Credentials> = OnceLock::new();
    if let Some(c) = A1_CREDS.get() {
        return Ok(c);
    }
    let creds = RsaX509Credentials::generate_rsa2048(
        "BOMCAD INDUSTRIA BRASIL LTDA:11222333000181",
        "ICP-Brasil Test A1",
        "BR",
        Some("0x4e46453430303031"),
    )?;
    let _ = A1_CREDS.set(creds);
    Ok(A1_CREDS.get().expect("initialized BR A1 credentials"))
}

// ============================================================================
// Brazil NF-e 4.00 CompliancePack Implementation
// ============================================================================

/// Brazil SEFAZ NF-e 4.00 compliance pack (`jurisdiction_code = "BR"`).
#[derive(Debug, Clone)]
pub struct BrNfePack {
    /// Custom OpenSSL A1 X.509 certificate; defaults to a process-cached RSA-2048 SHA-256 test A1 cert.
    pub custom_a1_cert: Option<RsaX509Credentials>,
    /// Issuer Inscrição Estadual (default [`DEFAULT_SP_IE`]).
    pub seller_ie: String,
    /// Statutory IPI rate applied to domestic manufactured goods (default `0.05` = 5%; `0` on export).
    pub ipi_rate: Decimal,
    /// Statutory PIS rate (Lucro Real non-cumulative default `0.0165` = 1.65%; `0` on export).
    pub pis_rate: Decimal,
    /// Statutory COFINS rate (Lucro Real non-cumulative default `0.0760` = 7.60%; `0` on export).
    pub cofins_rate: Decimal,
    /// SEFAZ environment (`"1"` Produção, `"2"` Homologação — default `"2"`).
    pub tp_amb: String,
    /// Export exit port name (used in `<exporta><xLocExporta>` for export NF-e).
    pub export_location: String,
}

impl Default for BrNfePack {
    fn default() -> Self {
        Self {
            custom_a1_cert: None,
            seller_ie: DEFAULT_SP_IE.into(),
            ipi_rate: Decimal::new(5, 2),       // 5.00%
            pis_rate: Decimal::new(165, 4),     // 1.65%
            cofins_rate: Decimal::new(760, 4),  // 7.60%
            tp_amb: "2".into(),                 // Homologação
            export_location: "PORTO DE SANTOS".into(),
        }
    }
}

impl BrNfePack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_a1_cert(mut self, cert: RsaX509Credentials) -> Self {
        self.custom_a1_cert = Some(cert);
        self
    }

    pub fn with_seller_ie(mut self, ie: impl Into<String>) -> Self {
        self.seller_ie = ie.into();
        self
    }

    pub fn with_ipi_rate(mut self, ipi_rate: Decimal) -> Self {
        self.ipi_rate = ipi_rate;
        self
    }

    fn active_cert(&self) -> ErpResult<RsaX509Credentials> {
        if let Some(c) = &self.custom_a1_cert {
            Ok(c.clone())
        } else {
            Ok(default_a1_credentials()?.clone())
        }
    }
}

#[derive(Debug, Clone)]
struct ComputedLineTaxes {
    cfop: String,
    ncm: String,
    v_prod: Decimal,
    icms_rate: Decimal,
    v_icms: Decimal,
    ipi_rate: Decimal,
    v_ipi: Decimal,
    pis_rate: Decimal,
    v_pis: Decimal,
    cofins_rate: Decimal,
    v_cofins: Decimal,
    v_tot_trib: Decimal,
}

fn compute_br_taxes(
    pack: &BrNfePack,
    invoice: &mut TaxInvoice,
) -> ErpResult<(BrOperationKind, Vec<ComputedLineTaxes>, TaxCalculationResult)> {
    if invoice.lines.is_empty() {
        return Err(ErpError::Validation(
            "BR NF-e 4.00 invoice must contain at least one item (<det>)".into(),
        ));
    }

    // Validate issuer CNPJ and state.
    validate_cnpj(&invoice.seller.tax_id)?;
    let seller_st = lookup_ibge_state(&invoice.seller.state)?;

    let op = classify_operation(invoice)?;
    if op != BrOperationKind::Export {
        validate_cnpj(&invoice.buyer.tax_id)?;
        lookup_ibge_state(&invoice.buyer.state)?;
    }

    let mut subtotal = Decimal::ZERO;
    let mut total_icms = Decimal::ZERO;
    let mut total_ipi = Decimal::ZERO;
    let mut total_pis = Decimal::ZERO;
    let mut total_cofins = Decimal::ZERO;
    let mut icms_slabs: BTreeMap<Decimal, (Decimal, Decimal)> = BTreeMap::new();
    let mut computed_lines = Vec::with_capacity(invoice.lines.len());

    for line in &mut invoice.lines {
        if line.quantity.is_zero() {
            return Err(ErpError::Validation(format!(
                "BR NF-e det line {} quantity must be non-zero",
                line.line_no
            )));
        }
        if line.quantity.is_sign_negative() {
            if invoice.kind == InvoiceKind::CreditNote {
                // SEFAZ NF-e 4.00 `TDec_1104v` / `TDec_1302` facets forbid negative values even
                // on finNFe=4 return/credit notes; normalize credit-note quantities via `.abs()`.
                line.quantity = line.quantity.abs();
            } else {
                return Err(ErpError::Validation(format!(
                    "BR NF-e det line {} has negative quantity '{}', which violates SEFAZ non-negative schema facets",
                    line.line_no, line.quantity
                )));
            }
        }
        if line.unit_price.is_sign_negative() {
            return Err(ErpError::Validation(format!(
                "BR NF-e det line {} has negative unit_price '{}', which violates SEFAZ non-negative schema facets",
                line.line_no, line.unit_price
            )));
        }
        let ncm = match line.commodity_code.as_deref() {
            Some(c) if !c.trim().is_empty() => validate_ncm(c)?,
            _ => DEFAULT_NCM.to_string(),
        };
        let q_com_dec = round_tax(line.quantity, 4);
        let v_un_dec = round_tax(line.unit_price, 10);
        let v_prod = round_tax(q_com_dec * v_un_dec, 2);
        line.line_total = v_prod;
        subtotal += v_prod;

        let icms_rate = resolve_icms_rate(op, seller_st.uf, &invoice.buyer.state, line.tax_rate)?;
        let ipi_rate = if op == BrOperationKind::Export {
            Decimal::ZERO
        } else {
            pack.ipi_rate
        };
        let pis_rate = if op == BrOperationKind::Export {
            Decimal::ZERO
        } else {
            pack.pis_rate
        };
        let cofins_rate = if op == BrOperationKind::Export {
            Decimal::ZERO
        } else {
            pack.cofins_rate
        };

        let v_icms = round_tax(v_prod * icms_rate, 2);
        let v_ipi = round_tax(v_prod * ipi_rate, 2);
        let v_pis = round_tax(v_prod * pis_rate, 2);
        let v_cofins = round_tax(v_prod * cofins_rate, 2);
        let v_tot_trib = round_tax(v_icms + v_ipi + v_pis + v_cofins, 2);

        let slab_entry = icms_slabs
            .entry(icms_rate.normalize())
            .or_insert((Decimal::ZERO, Decimal::ZERO));
        if icms_rate > Decimal::ZERO {
            slab_entry.0 += v_prod;
        }
        slab_entry.1 += v_icms;
        total_icms += v_icms;
        total_ipi += v_ipi;
        total_pis += v_pis;
        total_cofins += v_cofins;

        line.tax_category = op.cfop().to_string();
        line.tax_rate = icms_rate;
        line.tax_amount = v_tot_trib;
        line.withholding_rate = Decimal::ZERO;
        line.withholding_amount = Decimal::ZERO;

        computed_lines.push(ComputedLineTaxes {
            cfop: op.cfop().to_string(),
            ncm,
            v_prod,
            icms_rate,
            v_icms,
            ipi_rate,
            v_ipi,
            pis_rate,
            v_pis,
            cofins_rate,
            v_cofins,
            v_tot_trib,
        });
    }

    subtotal = round_tax(subtotal, 2);
    total_icms = round_tax(total_icms, 2);
    total_ipi = round_tax(total_ipi, 2);
    total_pis = round_tax(total_pis, 2);
    total_cofins = round_tax(total_cofins, 2);
    let total_tax = round_tax(total_icms + total_ipi + total_pis + total_cofins, 2);

    // Per SEFAZ NF-e 4.00 layout: ICMS, PIS, COFINS are "por dentro" (embedded in vProd),
    // while IPI is "por fora" (added on top of vProd to form vNF = vProd + vIPI).
    let v_nf = round_tax(subtotal + total_ipi, 2);

    invoice.subtotal = subtotal;
    invoice.tax_total = total_tax;
    invoice.withholding_total = Decimal::ZERO;
    invoice.grand_total = v_nf;

    let jurisdiction_label = match op {
        BrOperationKind::IntraState => format!("BR-{}", seller_st.uf),
        BrOperationKind::InterState => format!(
            "BR-{}-{}",
            seller_st.uf,
            invoice.buyer.state.trim().to_ascii_uppercase()
        ),
        BrOperationKind::Export => format!(
            "BR-EXPORT-{}",
            invoice.buyer.country_iso2.trim().to_ascii_uppercase()
        ),
    };

    let mut breakdown = Vec::new();
    if op == BrOperationKind::Export {
        breakdown.push(TaxBreakdownLine {
            jurisdiction: jurisdiction_label.clone(),
            tax_type: "ICMS".into(),
            category: "41".into(),
            taxable_base: Decimal::ZERO,
            rate: Decimal::ZERO,
            amount: Decimal::ZERO,
            reverse_charge: false,
        });
    } else {
        for (rate, (base, amt)) in icms_slabs {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: jurisdiction_label.clone(),
                tax_type: "ICMS".into(),
                category: if rate > Decimal::ZERO {
                    "00".into()
                } else {
                    "40".into()
                },
                taxable_base: if rate > Decimal::ZERO {
                    round_tax(base, 2)
                } else {
                    Decimal::ZERO
                },
                rate,
                amount: round_tax(amt, 2),
                reverse_charge: false,
            });
        }
    }
    breakdown.extend([
        TaxBreakdownLine {
            jurisdiction: "BR-FED".into(),
            tax_type: "IPI".into(),
            category: if op == BrOperationKind::Export {
                "55".into()
            } else if pack.ipi_rate > Decimal::ZERO {
                "50".into()
            } else {
                "53".into()
            },
            taxable_base: if op == BrOperationKind::Export || pack.ipi_rate.is_zero() {
                Decimal::ZERO
            } else {
                subtotal
            },
            rate: if op == BrOperationKind::Export {
                Decimal::ZERO
            } else {
                pack.ipi_rate
            },
            amount: total_ipi,
            reverse_charge: false,
        },
        TaxBreakdownLine {
            jurisdiction: "BR-FED".into(),
            tax_type: "PIS".into(),
            category: if op == BrOperationKind::Export {
                "08".into()
            } else {
                "01".into()
            },
            taxable_base: if op == BrOperationKind::Export {
                Decimal::ZERO
            } else {
                subtotal
            },
            rate: if op == BrOperationKind::Export {
                Decimal::ZERO
            } else {
                pack.pis_rate
            },
            amount: total_pis,
            reverse_charge: false,
        },
        TaxBreakdownLine {
            jurisdiction: "BR-FED".into(),
            tax_type: "COFINS".into(),
            category: if op == BrOperationKind::Export {
                "08".into()
            } else {
                "01".into()
            },
            taxable_base: if op == BrOperationKind::Export {
                Decimal::ZERO
            } else {
                subtotal
            },
            rate: if op == BrOperationKind::Export {
                Decimal::ZERO
            } else {
                pack.cofins_rate
            },
            amount: total_cofins,
            reverse_charge: false,
        },
    ]);

    let result = TaxCalculationResult {
        jurisdiction: jurisdiction_label,
        breakdown,
        total_tax,
        total_withholding: Decimal::ZERO,
        exempt_reason: if op == BrOperationKind::Export {
            Some("Imunidade constitucional de exportacao (CF Art. 155 §2º X 'a', IPI/PIS/COFINS nao incidentes)".into())
        } else {
            None
        },
    };

    Ok((op, computed_lines, result))
}

impl CompliancePack for BrNfePack {
    fn jurisdiction_code(&self) -> &str {
        "BR"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        let (_op, _lines, res) = compute_br_taxes(self, invoice)?;
        Ok(res)
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        let mut calculated = invoice.clone();
        let (op, line_taxes, _calc) = compute_br_taxes(self, &mut calculated)?;

        let seller_cnpj = validate_cnpj(&calculated.seller.tax_id)?;
        let seller_st = lookup_ibge_state(&calculated.seller.state)?;
        let (seller_cmun, seller_xmun) =
            resolve_ibge_municipality(seller_st.uf, &calculated.seller.city)?;

        let serie_num = parse_u32_digits(&calculated.series, 1).min(999);
        let nnf_num = parse_u32_digits(&calculated.folio, 1).clamp(1, 999_999_999);

        // Format emission datetime in Brasilia time (-03:00), required by SEFAZ TDateTimeUTC.
        let brt = FixedOffset::west_opt(3 * 3600).expect("valid -03:00 offset");
        let emi_brt = calculated.issue_datetime.with_timezone(&brt);
        let aamm = emi_brt.format("%y%m").to_string();
        let dh_emi = emi_brt.format("%Y-%m-%dT%H:%M:%S-03:00").to_string();

        let cnf_seed = format!(
            "{}:{}:{}:{}",
            calculated.invoice_id, seller_cnpj, serie_num, nnf_num
        );
        let cnf = derive_deterministic_cnf(&cnf_seed, nnf_num);

        let (chave44, chave_parts) =
            generate_chave_acesso(seller_st.cuf, &aamm, &seller_cnpj, "55", serie_num, nnf_num, 1, &cnf)?;

        let fin_nfe = match calculated.kind {
            InvoiceKind::CreditNote => "4",
            InvoiceKind::Standard | InvoiceKind::Intercompany => "1",
        };

        let seller_cep = normalize_cep(&calculated.seller.postal_code)?;
        let (seller_street, seller_nro) = split_street_and_number(&calculated.seller.street);
        let seller_ie = resolve_seller_ie(self, &calculated);

        // Build `<infNFe>` body.
        let mut inf = String::with_capacity(4096);
        let _ = write!(
            inf,
            "<infNFe versao=\"{NFE_VERSION}\" Id=\"NFe{chave44}\">"
        );

        // <ide>
        let _ = write!(
            inf,
            "<ide>\
<cUF>{cuf}</cUF>\
<cNF>{cnf}</cNF>\
<natOp>{nat_op}</natOp>\
<mod>55</mod>\
<serie>{serie}</serie>\
<nNF>{nnf}</nNF>\
<dhEmi>{dh_emi}</dhEmi>\
<tpNF>1</tpNF>\
<idDest>{id_dest}</idDest>\
<cMunFG>{cmun_fg}</cMunFG>\
<tpImp>1</tpImp>\
<tpEmis>1</tpEmis>\
<cDV>{cdv}</cDV>\
<tpAmb>{tp_amb}</tpAmb>\
<finNFe>{fin_nfe}</finNFe>\
<indFinal>0</indFinal>\
<indPres>9</indPres>\
<procEmi>0</procEmi>\
<verProc>BOMCAD-ERP-4.00</verProc>\
</ide>",
            cuf = seller_st.cuf,
            cnf = chave_parts.cnf,
            nat_op = escape_xml(op.nat_op()),
            serie = serie_num,
            nnf = nnf_num,
            dh_emi = dh_emi,
            id_dest = op.id_dest(),
            cmun_fg = seller_cmun,
            cdv = chave_parts.cdv,
            tp_amb = escape_xml(&self.tp_amb),
            fin_nfe = fin_nfe,
        );

        // <emit>
        let _ = write!(
            inf,
            "<emit>\
<CNPJ>{cnpj}</CNPJ>\
<xNome>{xnome}</xNome>\
<enderEmit>\
<xLgr>{xlgr}</xLgr>\
<nro>{nro}</nro>\
<xBairro>CENTRO</xBairro>\
<cMun>{cmun}</cMun>\
<xMun>{xmun}</xMun>\
<UF>{uf}</UF>\
<CEP>{cep}</CEP>\
<cPais>1058</cPais>\
<xPais>BRASIL</xPais>\
</enderEmit>\
<IE>{ie}</IE>\
<CRT>3</CRT>\
</emit>",
            cnpj = seller_cnpj,
            xnome = escape_xml(&sanitize_sefaz_tstring(&calculated.seller.legal_name, 2, 60, "EMITENTE")),
            xlgr = escape_xml(&sanitize_sefaz_tstring(&seller_street, 2, 60, "RUA PRINCIPAL")),
            nro = escape_xml(&sanitize_sefaz_tstring(&seller_nro, 1, 60, "S/N")),
            cmun = seller_cmun,
            xmun = escape_xml(&sanitize_sefaz_tstring(&seller_xmun, 2, 60, "SAO PAULO")),
            uf = seller_st.uf,
            cep = seller_cep,
            ie = escape_xml(&seller_ie),
        );

        // <dest>
        let (buyer_street, buyer_nro) = split_street_and_number(&calculated.buyer.street);
        let buyer_xnome = sanitize_sefaz_tstring(&calculated.buyer.legal_name, 2, 60, "DESTINATARIO");
        if op == BrOperationKind::Export {
            let id_estrangeiro: String = calculated
                .buyer
                .tax_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.')
                .take(20)
                .collect();
            let id_estrangeiro = if id_estrangeiro.len() < 5 {
                format!("EXT{id_estrangeiro}00000")[..8].to_string()
            } else {
                id_estrangeiro
            };
            let (cpais, xpais) = iso2_to_bacen_country(&calculated.buyer.country_iso2);
            let _ = write!(
                inf,
                "<dest>\
<idEstrangeiro>{id_est}</idEstrangeiro>\
<xNome>{xnome}</xNome>\
<enderDest>\
<xLgr>{xlgr}</xLgr>\
<nro>{nro}</nro>\
<xBairro>EXTERIOR</xBairro>\
<cMun>9999999</cMun>\
<xMun>EXTERIOR</xMun>\
<UF>EX</UF>\
<cPais>{cpais}</cPais>\
<xPais>{xpais}</xPais>\
</enderDest>\
<indIEDest>9</indIEDest>",
                id_est = escape_xml(&id_estrangeiro),
                xnome = escape_xml(&buyer_xnome),
                xlgr = escape_xml(&sanitize_sefaz_tstring(&buyer_street, 2, 60, "RUA PRINCIPAL")),
                nro = escape_xml(&sanitize_sefaz_tstring(&buyer_nro, 1, 60, "S/N")),
                cpais = cpais,
                xpais = xpais,
            );
            if let Some(em) = calculated.buyer.email.as_deref() {
                let clean_em = sanitize_sefaz_tstring(em, 0, 60, "");
                if !clean_em.is_empty() {
                    let _ = write!(inf, "<email>{}</email>", escape_xml(&clean_em));
                }
            }
            inf.push_str("</dest>");
        } else {
            let buyer_cnpj = validate_cnpj(&calculated.buyer.tax_id)?;
            let buyer_st = lookup_ibge_state(&calculated.buyer.state)?;
            let (buyer_cmun, buyer_xmun) =
                resolve_ibge_municipality(buyer_st.uf, &calculated.buyer.city)?;
            let buyer_cep = normalize_cep(&calculated.buyer.postal_code)?;

            let buyer_ie: Option<String> = calculated
                .buyer
                .electronic_address
                .as_deref()
                .map(|s| s.chars().filter(|c| c.is_ascii_digit()).collect::<String>())
                .filter(|d| d.len() >= 2 && d.len() <= 14);

            let _ = write!(
                inf,
                "<dest>\
<CNPJ>{cnpj}</CNPJ>\
<xNome>{xnome}</xNome>\
<enderDest>\
<xLgr>{xlgr}</xLgr>\
<nro>{nro}</nro>\
<xBairro>CENTRO</xBairro>\
<cMun>{cmun}</cMun>\
<xMun>{xmun}</xMun>\
<UF>{uf}</UF>\
<CEP>{cep}</CEP>\
<cPais>1058</cPais>\
<xPais>BRASIL</xPais>\
</enderDest>",
                cnpj = buyer_cnpj,
                xnome = escape_xml(&buyer_xnome),
                xlgr = escape_xml(&sanitize_sefaz_tstring(&buyer_street, 2, 60, "RUA PRINCIPAL")),
                nro = escape_xml(&sanitize_sefaz_tstring(&buyer_nro, 1, 60, "S/N")),
                cmun = buyer_cmun,
                xmun = escape_xml(&sanitize_sefaz_tstring(&buyer_xmun, 2, 60, "SAO PAULO")),
                uf = buyer_st.uf,
                cep = buyer_cep,
            );
            if let Some(ie) = buyer_ie {
                let _ = write!(inf, "<indIEDest>1</indIEDest><IE>{ie}</IE>");
            } else {
                inf.push_str("<indIEDest>9</indIEDest>");
            }
            if let Some(em) = calculated.buyer.email.as_deref() {
                let clean_em = sanitize_sefaz_tstring(em, 0, 60, "");
                if !clean_em.is_empty() {
                    let _ = write!(inf, "<email>{}</email>", escape_xml(&clean_em));
                }
            }
            inf.push_str("</dest>");
        }

        // <det> items
        let mut tot_vbc = Decimal::ZERO;
        let mut tot_vicms = Decimal::ZERO;
        let mut tot_vprod = Decimal::ZERO;
        let mut tot_vipi = Decimal::ZERO;
        let mut tot_vpis = Decimal::ZERO;
        let mut tot_vcofins = Decimal::ZERO;
        let mut tot_vtrib = Decimal::ZERO;

        for (idx, (line, tax)) in calculated.lines.iter().zip(line_taxes.iter()).enumerate() {
            let n_item = idx + 1;
            let u_com = unit_to_br_ucom(line.unit);
            let q_com = format_tax_fixed(line.quantity, 4);
            let v_un = format_nfe_dec_var(line.unit_price, 4, 10);
            let v_prod_str = format_tax_fixed(tax.v_prod, 2);

            tot_vprod += tax.v_prod;
            tot_vicms += tax.v_icms;
            tot_vipi += tax.v_ipi;
            tot_vpis += tax.v_pis;
            tot_vcofins += tax.v_cofins;
            tot_vtrib += tax.v_tot_trib;
            if tax.icms_rate > Decimal::ZERO {
                tot_vbc += tax.v_prod;
            }

            let _ = write!(
                inf,
                "<det nItem=\"{n_item}\">\
<prod>\
<cProd>{cprod}</cProd>\
<cEAN>SEM GTIN</cEAN>\
<xProd>{xprod}</xProd>\
<NCM>{ncm}</NCM>\
<CFOP>{cfop}</CFOP>\
<uCom>{ucom}</uCom>\
<qCom>{qcom}</qCom>\
<vUnCom>{vun}</vUnCom>\
<vProd>{vprod}</vProd>\
<cEANTrib>SEM GTIN</cEANTrib>\
<uTrib>{ucom}</uTrib>\
<qTrib>{qcom}</qTrib>\
<vUnTrib>{vun}</vUnTrib>\
<indTot>1</indTot>\
</prod>\
<imposto>\
<vTotTrib>{vtrib}</vTotTrib>",
                cprod = escape_xml(&sanitize_sefaz_tstring(line.part_id.as_str(), 1, 60, "ITEM")),
                xprod = escape_xml(&sanitize_sefaz_tstring(&line.description, 1, 120, "PRODUTO")),
                ncm = tax.ncm,
                cfop = tax.cfop,
                ucom = u_com,
                qcom = q_com,
                vun = v_un,
                vprod = v_prod_str,
                vtrib = format_tax_fixed(tax.v_tot_trib, 2),
            );

            // <ICMS>
            if op == BrOperationKind::Export || tax.icms_rate.is_zero() {
                inf.push_str("<ICMS><ICMS40><orig>0</orig><CST>41</CST></ICMS40></ICMS>");
            } else {
                let picms_pct = format_tax_fixed(tax.icms_rate * Decimal::from(100), 2);
                let _ = write!(
                    inf,
                    "<ICMS><ICMS00><orig>0</orig><CST>00</CST><modBC>3</modBC><vBC>{vbc}</vBC><pICMS>{picms}</pICMS><vICMS>{vicms}</vICMS></ICMS00></ICMS>",
                    vbc = v_prod_str,
                    picms = picms_pct,
                    vicms = format_tax_fixed(tax.v_icms, 2),
                );
            }

            // <IPI>
            if op == BrOperationKind::Export {
                inf.push_str("<IPI><cEnq>999</cEnq><IPINT><CST>55</CST></IPINT></IPI>");
            } else if tax.ipi_rate > Decimal::ZERO {
                let pipi_pct = format_tax_fixed(tax.ipi_rate * Decimal::from(100), 2);
                let _ = write!(
                    inf,
                    "<IPI><cEnq>999</cEnq><IPITrib><CST>50</CST><vBC>{vbc}</vBC><pIPI>{pipi}</pIPI><vIPI>{vipi}</vIPI></IPITrib></IPI>",
                    vbc = v_prod_str,
                    pipi = pipi_pct,
                    vipi = format_tax_fixed(tax.v_ipi, 2),
                );
            } else {
                inf.push_str("<IPI><cEnq>999</cEnq><IPINT><CST>53</CST></IPINT></IPI>");
            }

            // <PIS>
            if op == BrOperationKind::Export || tax.pis_rate.is_zero() {
                inf.push_str("<PIS><PISNT><CST>08</CST></PISNT></PIS>");
            } else {
                let ppis_pct = format_tax_fixed(tax.pis_rate * Decimal::from(100), 2);
                let _ = write!(
                    inf,
                    "<PIS><PISAliq><CST>01</CST><vBC>{vbc}</vBC><pPIS>{ppis}</pPIS><vPIS>{vpis}</vPIS></PISAliq></PIS>",
                    vbc = v_prod_str,
                    ppis = ppis_pct,
                    vpis = format_tax_fixed(tax.v_pis, 2),
                );
            }

            // <COFINS>
            if op == BrOperationKind::Export || tax.cofins_rate.is_zero() {
                inf.push_str("<COFINS><COFINSNT><CST>08</CST></COFINSNT></COFINS>");
            } else {
                let pcof_pct = format_tax_fixed(tax.cofins_rate * Decimal::from(100), 2);
                let _ = write!(
                    inf,
                    "<COFINS><COFINSAliq><CST>01</CST><vBC>{vbc}</vBC><pCOFINS>{pcof}</pCOFINS><vCOFINS>{vcof}</vCOFINS></COFINSAliq></COFINS>",
                    vbc = v_prod_str,
                    pcof = pcof_pct,
                    vcof = format_tax_fixed(tax.v_cofins, 2),
                );
            }

            inf.push_str("</imposto></det>");
        }

        // <total><ICMSTot>
        let v_nf = round_tax(tot_vprod + tot_vipi, 2);
        let _ = write!(
            inf,
            "<total><ICMSTot>\
<vBC>{vbc}</vBC>\
<vICMS>{vicms}</vICMS>\
<vICMSDeson>0.00</vICMSDeson>\
<vFCP>0.00</vFCP>\
<vBCST>0.00</vBCST>\
<vST>0.00</vST>\
<vFCPST>0.00</vFCPST>\
<vFCPSTRet>0.00</vFCPSTRet>\
<vProd>{vprod}</vProd>\
<vFrete>0.00</vFrete>\
<vSeg>0.00</vSeg>\
<vDesc>0.00</vDesc>\
<vII>0.00</vII>\
<vIPI>{vipi}</vIPI>\
<vIPIDevol>0.00</vIPIDevol>\
<vPIS>{vpis}</vPIS>\
<vCOFINS>{vcofins}</vCOFINS>\
<vOutro>0.00</vOutro>\
<vNF>{vnf}</vNF>\
<vTotTrib>{vtrib}</vTotTrib>\
</ICMSTot></total>",
            vbc = format_tax_fixed(tot_vbc, 2),
            vicms = format_tax_fixed(tot_vicms, 2),
            vprod = format_tax_fixed(tot_vprod, 2),
            vipi = format_tax_fixed(tot_vipi, 2),
            vpis = format_tax_fixed(tot_vpis, 2),
            vcofins = format_tax_fixed(tot_vcofins, 2),
            vnf = format_tax_fixed(v_nf, 2),
            vtrib = format_tax_fixed(tot_vtrib, 2),
        );

        // <transp> (0 = Frete por conta do Remetente / CIF)
        inf.push_str("<transp><modFrete>0</modFrete></transp>");

        // <pag><detPag> (SEFAZ NT 2016.002 YA02-20 / YA03-10)
        let t_pag = resolve_br_tpag(&calculated.payment_form);
        if fin_nfe == "1" && t_pag == "90" {
            return Err(ErpError::Validation(
                "BR NF-e payment_form '90' (Sem Pagamento) is not permitted on standard invoices (finNFe='1') per SEFAZ NT 2016.002 YA02-20".into(),
            ));
        }
        let v_pag = if t_pag == "90" { Decimal::ZERO } else { v_nf };
        let _ = write!(
            inf,
            "<pag><detPag><tPag>{t_pag}</tPag><vPag>{vpag}</vPag></detPag></pag>",
            vpag = format_tax_fixed(v_pag, 2),
        );

        // <infAdic>
        let inf_cpl = match op {
            BrOperationKind::Export => format!(
                "Exportacao definitiva de mercadorias com imunidade de ICMS, IPI, PIS e COFINS. Pedido: {}",
                calculated.reference_po.as_deref().unwrap_or(&calculated.invoice_id)
            ),
            _ => format!(
                "Documento emitido por BOMCAD ERP conforme SEFAZ NF-e 4.00. Termos: {}",
                calculated.payment_terms
            ),
        };
        let _ = write!(
            inf,
            "<infAdic><infCpl>{}</infCpl></infAdic>",
            escape_xml(&sanitize_sefaz_tstring(&inf_cpl, 1, 5000, "NF-e")),
        );

        // <exporta> (required by SEFAZ business rules for export operations)
        if op == BrOperationKind::Export {
            let _ = write!(
                inf,
                "<exporta><UFSaidaPais>{uf}</UFSaidaPais><xLocExporta>{loc}</xLocExporta></exporta>",
                uf = seller_st.uf,
                loc = escape_xml(&sanitize_sefaz_tstring(&self.export_location, 1, 60, "SANTOS")),
            );
        }

        inf.push_str("</infNFe>");

        // Sign `<infNFe>` with real OpenSSL A1 certificate using W3C C14N 1.0 XMLDSig.
        let cert = self.active_cert()?;
        let (signature_xml, sig_value_b64) = sign_inf_nfe_xmldsig(&inf, &chave44, &cert)?;

        let full_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<NFe xmlns=\"{NFE_NAMESPACE}\">{inf}{signature_xml}</NFe>"
        );

        let mut artifact = ComplianceArtifact {
            format: "br-nfe-4.00-xml".into(),
            filename: format!("NFe{chave44}.xml"),
            mime_type: "application/xml".into(),
            content: full_xml.into_bytes(),
            fiscal_uuid: Some(chave44),
            digital_signature: Some(sig_value_b64),
            validation: None,
        };
        let report = self.validate_artifact(&artifact)?;
        artifact.validation = Some(report);
        Ok(artifact)
    }

    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        let br_dir = schemas_dir().join("br");
        let catalog = br_dir.join("catalog.xml");
        let xml_str = std::str::from_utf8(&artifact.content)
            .map_err(|e| ErpError::Validation(format!("BR NF-e XML is not valid UTF-8: {e}")))?;

        let is_proc = inspect_root_span(xml_str)
            .is_ok_and(|(root_local, _, _)| root_local == "nfeProc");
        let primary_xsd = if is_proc {
            br_dir.join("procNFe_v4.00.xsd")
        } else {
            br_dir.join("nfe_v4.00.xsd")
        };

        let mut errors = Vec::new();
        let warnings = Vec::new();

        // 1. REAL offline XSD validation via `xmllint --nonet --noout --schema`
        let xsd_outcome = validate_xsd(&artifact.content, &primary_xsd, &catalog)?;
        if !xsd_outcome.valid {
            for e in xsd_outcome.errors {
                errors.push(format!("[SEFAZ-XSD] {e}"));
            }
        }

        // 2. Structural quick_xml extraction skipping comments/CDATA/PI and enforcing single direct children.
        match extract_nfe_structure(xml_str) {
            Err(e) => {
                errors.push(format!("[XMLDSig] {e}"));
            }
            Ok(structure) => {
                // If wrapped in `<nfeProc>`, also validate the inner `<NFe>` directly against `nfe_v4.00.xsd`.
                if structure.is_proc {
                    let standalone_nfe =
                        ensure_root_xmlns(structure.nfe_slice, "NFe", NFE_NAMESPACE);
                    let nfe_check = validate_xsd(
                        standalone_nfe.as_bytes(),
                        &br_dir.join("nfe_v4.00.xsd"),
                        &catalog,
                    )?;
                    if !nfe_check.valid {
                        for e in nfe_check.errors {
                            errors.push(format!("[SEFAZ-NFe-XSD] {e}"));
                        }
                    }
                }

                // 3. Parse NF-e summary STRICTLY from the exact `<infNFe>` slice that XMLDSig verifies.
                match parse_nfe_summary_from_structure(&structure) {
                    Err(e) => errors.push(format!("[NFe-Parse] {e}")),
                    Ok(summary) => {
                        validate_nfe_semantics_and_math(&summary, structure.is_proc, &mut errors);
                    }
                }

                // 4. Real XMLDSig cryptographic verification over the exact extracted `<infNFe>` and `<SignedInfo>`.
                match verify_nfe_structure_signature(&structure) {
                    Ok(true) => {}
                    Ok(false) => errors.push(
                        "[XMLDSig] NF-e digital signature or infNFe digest failed cryptographic verification"
                            .into(),
                    ),
                    Err(e) => errors.push(format!("[XMLDSig] verification error: {e}")),
                }
            }
        }

        let validator_name = if is_proc {
            "xmllint-xsd:procNFe_v4.00.xsd+nfe_v4.00.xsd+chave-mod11+xmldsig-openssl"
        } else {
            "xmllint-xsd:nfe_v4.00.xsd+chave-mod11+xmldsig-openssl"
        };

        Ok(ValidationReport {
            valid: errors.is_empty(),
            validator: validator_name.into(),
            errors,
            warnings,
        })
    }
}

// ============================================================================
// Real XMLDSig Signing & Verification (W3C C14N 1.0 + OpenSSL)
// ============================================================================

/// Builds and signs a genuine SEFAZ-compliant XMLDSig `<Signature xmlns="http://www.w3.org/2000/09/xmldsig#">`
/// over `<infNFe>` using W3C C14N 1.0 (`xmllint --c14n`) and OpenSSL RSA.
fn sign_inf_nfe_xmldsig(
    inf_nfe_xml: &str,
    chave44: &str,
    cert: &RsaX509Credentials,
) -> ErpResult<(String, String)> {
    // Inherit default NF-e namespace on `<infNFe>` per W3C C14N 1.0.
    let inf_with_ns = ensure_root_xmlns(inf_nfe_xml, "infNFe", NFE_NAMESPACE);
    let c14n_inf = canonicalize_xml_c14n(&inf_with_ns)?;
    let digest_b64 = digest_base64(&c14n_inf, DigestAlgorithm::Sha1)?;

    // Build `<SignedInfo>` conforming strictly to official SEFAZ `xmldsig-core-schema_v1.01.xsd`.
    let signed_info_inner = format!(
        "<SignedInfo>\
<CanonicalizationMethod Algorithm=\"{C14N_ALG}\"/>\
<SignatureMethod Algorithm=\"{RSA_SHA1_ALG}\"/>\
<Reference URI=\"#NFe{chave44}\">\
<Transforms>\
<Transform Algorithm=\"{ENVELOPED_SIG_ALG}\"/>\
<Transform Algorithm=\"{C14N_ALG}\"/>\
</Transforms>\
<DigestMethod Algorithm=\"{SHA1_ALG}\"/>\
<DigestValue>{digest_b64}</DigestValue>\
</Reference>\
</SignedInfo>"
    );

    let signed_info_with_ns = ensure_root_xmlns(&signed_info_inner, "SignedInfo", XMLDSIG_NAMESPACE);
    let c14n_signed_info = canonicalize_xml_c14n(&signed_info_with_ns)?;
    let sig_value_b64 = cert.sign_base64(&c14n_signed_info, DigestAlgorithm::Sha1)?;

    let signature_xml = format!(
        "<Signature xmlns=\"{XMLDSIG_NAMESPACE}\">\
{signed_info_inner}\
<SignatureValue>{sig_value_b64}</SignatureValue>\
<KeyInfo><X509Data><X509Certificate>{cert_b64}</X509Certificate></X509Data></KeyInfo>\
</Signature>",
        cert_b64 = cert.cert_der_b64,
    );

    Ok((signature_xml, sig_value_b64))
}

/// Cryptographically verifies an NF-e 4.00 XMLDSig `<Signature>` (works on both standalone `<NFe>`
/// and authorized `<nfeProc>` documents):
/// 1. Extracts `<infNFe>` and verifies `<Reference URI="#...">` matches `<infNFe Id="...">`.
/// 2. Canonicalizes `<infNFe>` via W3C C14N 1.0 (`xmllint --c14n`) and verifies `<DigestValue>`
///    matches the freshly computed OpenSSL digest.
/// 3. Canonicalizes `<SignedInfo>` via W3C C14N 1.0 and cryptographically verifies `<SignatureValue>`
///    against the embedded X.509 `<X509Certificate>` public key via OpenSSL.
pub fn verify_nfe_signature(xml: &str) -> ErpResult<bool> {
    let Ok(structure) = extract_nfe_structure(xml) else {
        return Ok(false);
    };
    verify_nfe_structure_signature(&structure)
}

fn verify_nfe_structure_signature(structure: &NfeStructure<'_>) -> ErpResult<bool> {
    let inf_nfe = structure.inf_nfe_slice;
    let sig_block = structure.sig_slice;
    let signed_info = structure.signed_info_slice;

    let Ok(reference_slice) = extract_single_direct_child(signed_info, "Reference", "SignedInfo")
    else {
        return Ok(false);
    };
    let Ok(sig_method_slice) =
        extract_single_direct_child(signed_info, "SignatureMethod", "SignedInfo")
    else {
        return Ok(false);
    };
    let Ok(digest_method_slice) =
        extract_single_direct_child(reference_slice, "DigestMethod", "Reference")
    else {
        return Ok(false);
    };
    let Ok(digest_value_slice) =
        extract_single_direct_child(reference_slice, "DigestValue", "Reference")
    else {
        return Ok(false);
    };
    let Ok(sig_value_slice) =
        extract_single_direct_child(sig_block, "SignatureValue", "Signature")
    else {
        return Ok(false);
    };
    let Ok(key_info_slice) = extract_single_direct_child(sig_block, "KeyInfo", "Signature") else {
        return Ok(false);
    };
    let Ok(x509_data_slice) = extract_single_direct_child(key_info_slice, "X509Data", "KeyInfo")
    else {
        return Ok(false);
    };
    let Ok(cert_slice) =
        extract_single_direct_child(x509_data_slice, "X509Certificate", "X509Data")
    else {
        return Ok(false);
    };

    let Some(inf_id) = extract_root_attr(inf_nfe, "Id") else {
        return Ok(false);
    };
    let Some(ref_uri) = extract_root_attr(reference_slice, "URI") else {
        return Ok(false);
    };
    if ref_uri != format!("#{inf_id}") {
        return Ok(false);
    }

    let digest_alg_uri = extract_root_attr(digest_method_slice, "Algorithm")
        .unwrap_or_else(|| SHA1_ALG.to_string());
    let sig_alg_uri = extract_root_attr(sig_method_slice, "Algorithm")
        .unwrap_or_else(|| RSA_SHA1_ALG.to_string());

    let digest_alg = if digest_alg_uri.ends_with("#sha256") {
        DigestAlgorithm::Sha256
    } else if digest_alg_uri.ends_with("#sha1") {
        DigestAlgorithm::Sha1
    } else {
        return Ok(false);
    };
    let sig_alg = if sig_alg_uri.ends_with("#rsa-sha256") {
        DigestAlgorithm::Sha256
    } else if sig_alg_uri.ends_with("#rsa-sha1") {
        DigestAlgorithm::Sha1
    } else {
        return Ok(false);
    };

    let Some(expected_digest) = extract_root_text(digest_value_slice) else {
        return Ok(false);
    };
    let Some(sig_value) = extract_root_text(sig_value_slice) else {
        return Ok(false);
    };
    let Some(cert_b64) = extract_root_text(cert_slice) else {
        return Ok(false);
    };

    // 1. Verify `<infNFe>` C14N digest matches `<DigestValue>`.
    let inf_with_ns = ensure_root_xmlns(inf_nfe, "infNFe", NFE_NAMESPACE);
    let c14n_inf = match canonicalize_xml_c14n(&inf_with_ns) {
        Ok(b) => b,
        Err(_) => return Ok(false),
    };
    let actual_digest = digest_base64(&c14n_inf, digest_alg)?;
    if actual_digest != expected_digest {
        return Ok(false);
    }

    // 2. Verify `<SignedInfo>` C14N signature with `<X509Certificate>` via OpenSSL.
    let si_with_ns = ensure_root_xmlns(signed_info, "SignedInfo", XMLDSIG_NAMESPACE);
    let c14n_si = match canonicalize_xml_c14n(&si_with_ns) {
        Ok(b) => b,
        Err(_) => return Ok(false),
    };
    verify_with_cert_der_b64(&c14n_si, &sig_value, &cert_b64, sig_alg)
}

// ============================================================================
// Mock SEFAZ Authorization Transport (`<nfeProc>` / `<protNFe>` cStat=100)
// ============================================================================

/// Local deterministic SEFAZ authorization web-service mock implementing [`EInvoiceTransport`].
///
/// On [`submit`](EInvoiceTransport::submit):
/// 1. Validates the incoming `<NFe>` offline against official `nfe_v4.00.xsd`.
/// 2. Verifies the 44-digit Chave de Acesso mod-11 check digit.
/// 3. Cryptographically verifies the XMLDSig `<Signature>` over `<infNFe>`.
/// 4. Wraps `<NFe>` + `<protNFe versao="4.00">` (`cStat=100`, 15-digit `nProt`, `digVal`) into
///    `<nfeProc versao="4.00" xmlns="http://www.portalfiscal.inf.br/nfe">`.
/// 5. Validates the authorized `<nfeProc>` offline against official `procNFe_v4.00.xsd`.
#[derive(Debug)]
pub struct MockSefazTransport {
    pub ver_aplic: String,
    pub tp_amb: String,
    seq: AtomicU64,
}

impl Default for MockSefazTransport {
    fn default() -> Self {
        Self {
            ver_aplic: "SP_NFE_PL009_V4".into(),
            tp_amb: "2".into(),
            seq: AtomicU64::new(1),
        }
    }
}

impl Clone for MockSefazTransport {
    fn clone(&self) -> Self {
        Self {
            ver_aplic: self.ver_aplic.clone(),
            tp_amb: self.tp_amb.clone(),
            seq: AtomicU64::new(self.seq.load(Ordering::Relaxed)),
        }
    }
}

impl MockSefazTransport {
    pub fn new() -> Self {
        Self::default()
    }
}

impl EInvoiceTransport for MockSefazTransport {
    fn name(&self) -> &str {
        "br-mock-sefaz-autorizador-v4.00"
    }

    fn submit(&self, mut artifact: ComplianceArtifact) -> ErpResult<ComplianceArtifact> {
        let xml_str = std::str::from_utf8(&artifact.content)
            .map_err(|e| ErpError::Validation(format!("BR NF-e XML is not valid UTF-8: {e}")))?;

        let (root_local, _, _) = inspect_root_span(xml_str)?;
        if root_local == "nfeProc" {
            return Err(ErpError::Validation(
                "NF-e artifact is already wrapped in an authorized <nfeProc>".into(),
            ));
        }

        // 1. Offline XSD validation against `nfe_v4.00.xsd`.
        let br_dir = schemas_dir().join("br");
        let catalog = br_dir.join("catalog.xml");
        let pre_xsd = validate_xsd(&artifact.content, &br_dir.join("nfe_v4.00.xsd"), &catalog)?;
        if !pre_xsd.valid {
            return Err(ErpError::Validation(format!(
                "SEFAZ rejected NF-e 4.00 XSD validation failure: {}",
                pre_xsd.errors.join("; ")
            )));
        }

        // 2. Extract exact XML structure (skipping comments/CDATA/PI), verify XMLDSig first,
        //    and bind summary parsing strictly to the cryptographically verified `<infNFe>`.
        let structure = extract_nfe_structure(xml_str)?;
        if !verify_nfe_structure_signature(&structure)? {
            return Err(ErpError::Validation(
                "SEFAZ rejected NF-e 4.00: XMLDSig cryptographic signature verification failed"
                    .into(),
            ));
        }

        let summary = parse_nfe_summary_from_structure(&structure)?;
        let mut sem_errors = Vec::new();
        validate_nfe_semantics_and_math(&summary, false, &mut sem_errors);
        if !sem_errors.is_empty() {
            return Err(ErpError::Validation(format!(
                "SEFAZ rejected NF-e 4.00 semantic/math failure: {}",
                sem_errors.join("; ")
            )));
        }
        let chave = summary
            .inf_nfe_id
            .strip_prefix("NFe")
            .ok_or_else(|| ErpError::Validation("NF-e infNFe Id missing 'NFe' prefix".into()))?;
        let parts = verify_chave_acesso(chave)?;

        // 3. Mint SEFAZ authorization protocol (`cStat = 100`, 15-digit `nProt`).
        let brt = FixedOffset::west_opt(3 * 3600).expect("valid -03:00 offset");
        let now_brt = Utc::now().with_timezone(&brt);
        let yy = now_brt.format("%y").to_string();
        let dh_recbto = now_brt.format("%Y-%m-%dT%H:%M:%S-03:00").to_string();
        let seq_val = self.seq.fetch_add(1, Ordering::Relaxed) % 10_000_000_000;
        let n_prot = format!("1{}{}{:010}", parts.cuf, yy, seq_val);

        // Remove redundant inner xmlns on <NFe> opening tag so it embeds cleanly under <nfeProc>.
        let nfe_clean = strip_root_xmlns(structure.nfe_slice, NFE_NAMESPACE);

        let proc_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<nfeProc versao=\"{NFE_VERSION}\" xmlns=\"{NFE_NAMESPACE}\">\
{nfe_clean}\
<protNFe versao=\"{NFE_VERSION}\">\
<infProt Id=\"ID{n_prot}\">\
<tpAmb>{tp_amb}</tpAmb>\
<verAplic>{ver_aplic}</verAplic>\
<chNFe>{chave}</chNFe>\
<dhRecbto>{dh_recbto}</dhRecbto>\
<nProt>{n_prot}</nProt>\
<digVal>{dig_val}</digVal>\
<cStat>100</cStat>\
<xMotivo>Autorizado o uso da NF-e</xMotivo>\
</infProt>\
</protNFe>\
</nfeProc>",
            tp_amb = escape_xml(&self.tp_amb),
            ver_aplic = escape_xml(&self.ver_aplic),
            dig_val = escape_xml(&summary.digest_value),
        );

        artifact.format = "br-nfe-4.00-proc-xml".into();
        artifact.filename = format!("{chave}-procNFe.xml");
        artifact.content = proc_xml.into_bytes();
        artifact.fiscal_uuid = Some(chave.to_string());

        let report = BrNfePack::new().validate_artifact(&artifact)?;
        if !report.valid {
            return Err(ErpError::Validation(format!(
                "SEFAZ authorized <nfeProc> failed full validation: {}",
                report.errors.join("; ")
            )));
        }
        artifact.validation = Some(report);

        Ok(artifact)
    }
}

// ============================================================================
// XML Parsing & Helper Utilities
// ============================================================================

#[derive(Debug, Default)]
struct ParsedNfeDet {
    n_item: String,
    q_com: Option<Decimal>,
    v_un_com: Option<Decimal>,
    v_prod: Option<Decimal>,
    v_frete: Decimal,
    v_seg: Decimal,
    v_desc: Decimal,
    v_outro: Decimal,
    ind_tot: Option<String>,
    icms_vbc: Option<Decimal>,
    icms_picms: Option<Decimal>,
    icms_vicms: Option<Decimal>,
    icms_vicms_deson: Decimal,
    icms_vicms_st: Decimal,
    icms_vfcpst: Decimal,
    ii_vii: Decimal,
    ipi_vbc: Option<Decimal>,
    ipi_pipi: Option<Decimal>,
    ipi_vipi: Option<Decimal>,
    ipi_devol: Decimal,
    pis_vbc: Option<Decimal>,
    pis_ppis: Option<Decimal>,
    pis_vpis: Option<Decimal>,
    cofins_vbc: Option<Decimal>,
    cofins_pcofins: Option<Decimal>,
    cofins_vcofins: Option<Decimal>,
    v_tot_trib: Option<Decimal>,
}

#[derive(Debug, Default)]
struct ParsedNfeDetPag {
    t_pag: String,
    v_pag: Option<Decimal>,
}

#[derive(Debug, Default)]
struct ParsedNfeSummary {
    inf_nfe_id: String,
    c_uf: String,
    c_nf: String,
    modelo: String,
    serie: String,
    n_nf: String,
    dh_emi: String,
    tp_emis: String,
    c_dv: String,
    fin_nfe: String,
    emit_cnpj: String,
    dets: Vec<ParsedNfeDet>,
    det_vbcs: Vec<Decimal>,
    det_vicms: Vec<Decimal>,
    det_vipis: Vec<Decimal>,
    det_vpis: Vec<Decimal>,
    det_vcofins: Vec<Decimal>,
    det_vtribs: Vec<Decimal>,
    det_pags: Vec<ParsedNfeDetPag>,
    v_troco: Decimal,
    tot_vbc: Decimal,
    tot_vicms: Decimal,
    tot_vicms_deson: Decimal,
    tot_vprod: Decimal,
    tot_vipi: Decimal,
    tot_vipi_devol: Decimal,
    tot_vpis: Decimal,
    tot_vcofins: Decimal,
    tot_vtrib: Option<Decimal>,
    tot_vfrete: Decimal,
    tot_vseg: Decimal,
    tot_vdesc: Decimal,
    tot_voutro: Decimal,
    tot_vst: Decimal,
    tot_vfcpst: Decimal,
    tot_vii: Decimal,
    tot_vnf: Decimal,
    digest_value: String,
    prot_ch_nfe: Option<String>,
    prot_c_stat: Option<String>,
    prot_dig_val: Option<String>,
}

fn extract_aamm_from_dhemi(dh_emi: &str) -> Option<String> {
    let b = dh_emi.trim().as_bytes();
    if b.len() >= 7
        && b[4] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
    {
        Some(format!(
            "{}{}",
            std::str::from_utf8(&b[2..4]).ok()?,
            std::str::from_utf8(&b[5..7]).ok()?
        ))
    } else {
        None
    }
}

fn validate_nfe_semantics_and_math(
    summary: &ParsedNfeSummary,
    is_proc: bool,
    errors: &mut Vec<String>,
) {
    // Verify 44-digit Chave de Acesso mod-11 check digit & ALL 9 header/issuer fields.
    if let Some(chave) = summary.inf_nfe_id.strip_prefix("NFe") {
        match verify_chave_acesso(chave) {
            Err(e) => errors.push(format!("[ChaveAcesso] {e}")),
            Ok(parts) => {
                // 1. cUF
                if summary.c_uf != parts.cuf {
                    errors.push(format!(
                        "[ChaveAcesso] <ide><cUF> ({}) != Chave cUF ({})",
                        summary.c_uf, parts.cuf
                    ));
                }
                // 2. AAMM derived from <ide><dhEmi>
                match extract_aamm_from_dhemi(&summary.dh_emi) {
                    Some(aamm) if aamm == parts.aamm => {}
                    Some(aamm) => errors.push(format!(
                        "[ChaveAcesso] <ide><dhEmi> AAMM ({aamm} from '{}') != Chave AAMM ({})",
                        summary.dh_emi, parts.aamm
                    )),
                    None => errors.push(format!(
                        "[ChaveAcesso] <ide><dhEmi> ('{}') cannot be parsed for Chave AAMM ({})",
                        summary.dh_emi, parts.aamm
                    )),
                }
                // 3. CNPJ
                if summary.emit_cnpj != parts.cnpj {
                    errors.push(format!(
                        "[ChaveAcesso] <emit><CNPJ> ({}) != Chave CNPJ ({})",
                        summary.emit_cnpj, parts.cnpj
                    ));
                }
                // 4. mod
                if summary.modelo != parts.modelo {
                    errors.push(format!(
                        "[ChaveAcesso] <ide><mod> ({}) != Chave mod ({})",
                        summary.modelo, parts.modelo
                    ));
                }
                // 5. serie
                match summary.serie.parse::<u16>() {
                    Ok(serie_u) if format!("{serie_u:03}") == parts.serie => {}
                    _ => errors.push(format!(
                        "[ChaveAcesso] <ide><serie> ({}) != Chave serie ({})",
                        summary.serie, parts.serie
                    )),
                }
                // 6. nNF
                match summary.n_nf.parse::<u32>() {
                    Ok(nnf_u) if format!("{nnf_u:09}") == parts.nnf => {}
                    _ => errors.push(format!(
                        "[ChaveAcesso] <ide><nNF> ({}) != Chave nNF ({})",
                        summary.n_nf, parts.nnf
                    )),
                }
                // 7. tpEmis
                if summary.tp_emis != parts.tp_emis {
                    errors.push(format!(
                        "[ChaveAcesso] <ide><tpEmis> ({}) != Chave tpEmis ({})",
                        summary.tp_emis, parts.tp_emis
                    ));
                }
                // 8. cNF
                if summary.c_nf != parts.cnf {
                    errors.push(format!(
                        "[ChaveAcesso] <ide><cNF> ({}) != Chave cNF ({})",
                        summary.c_nf, parts.cnf
                    ));
                }
                // 9. cDV
                if summary.c_dv != parts.cdv.to_string() {
                    errors.push(format!(
                        "[ChaveAcesso] <ide><cDV> ({}) != Chave cDV ({})",
                        summary.c_dv, parts.cdv
                    ));
                }
                if is_proc {
                    if summary.prot_ch_nfe.as_deref() != Some(chave) {
                        errors.push(format!(
                            "[SEFAZ-Prot] protNFe/chNFe ({:?}) != infNFe Id ({chave})",
                            summary.prot_ch_nfe
                        ));
                    }
                    if summary.prot_c_stat.as_deref() != Some("100") {
                        errors.push(format!(
                            "[SEFAZ-Prot] unexpected protNFe cStat ({:?}), expected 100",
                            summary.prot_c_stat
                        ));
                    }
                    if summary.prot_dig_val.as_deref() != Some(summary.digest_value.as_str()) {
                        errors.push(
                            "[SEFAZ-Prot] protNFe/digVal does not match NFe Signature DigestValue"
                                .into(),
                        );
                    }
                }
            }
        }
    } else {
        errors.push(format!(
            "[ChaveAcesso] infNFe Id '{}' must start with 'NFe'",
            summary.inf_nfe_id
        ));
    }

    // Per-<det> product and ICMS/IPI/PIS/COFINS tax-rate arithmetic checks.
    for (idx, det) in summary.dets.iter().enumerate() {
        let item_lbl = if det.n_item.is_empty() {
            (idx + 1).to_string()
        } else {
            det.n_item.clone()
        };
        if let (Some(q), Some(vu), Some(vp)) = (det.q_com, det.v_un_com, det.v_prod)
            && let Some(prod) = checked_mul_dec(
                q,
                vu,
                "NFe-Math",
                &format!("det[nItem={item_lbl}] qCom * vUnCom"),
                errors,
            )
        {
            let expected_vp = round_tax(prod, 2);
            if round_tax(vp, 2) != expected_vp {
                errors.push(format!(
                    "[NFe-Math] det[nItem={item_lbl}] prod/vProd ({vp}) != round(qCom ({q}) * vUnCom ({vu}), 2) = {expected_vp}"
                ));
            }
        }
        if let (Some(vbc), Some(picms), Some(vicms)) =
            (det.icms_vbc, det.icms_picms, det.icms_vicms)
            && let Some(prod) = checked_mul_dec(
                vbc,
                picms,
                "NFe-Math",
                &format!("det[nItem={item_lbl}] ICMS vBC * pICMS"),
                errors,
            )
            && let Some(quot) = checked_div_dec(
                prod,
                Decimal::from(100),
                "NFe-Math",
                &format!("det[nItem={item_lbl}] ICMS / 100"),
                errors,
            )
        {
            let expected = round_tax(quot, 2);
            if round_tax(vicms, 2) != expected {
                errors.push(format!(
                    "[NFe-Math] det[nItem={item_lbl}] ICMS vICMS ({vicms}) != round(vBC ({vbc}) * pICMS ({picms}%) / 100, 2) = {expected}"
                ));
            }
        }
        if let (Some(vbc), Some(pipi), Some(vipi)) = (det.ipi_vbc, det.ipi_pipi, det.ipi_vipi)
            && let Some(prod) = checked_mul_dec(
                vbc,
                pipi,
                "NFe-Math",
                &format!("det[nItem={item_lbl}] IPI vBC * pIPI"),
                errors,
            )
            && let Some(quot) = checked_div_dec(
                prod,
                Decimal::from(100),
                "NFe-Math",
                &format!("det[nItem={item_lbl}] IPI / 100"),
                errors,
            )
        {
            let expected = round_tax(quot, 2);
            if round_tax(vipi, 2) != expected {
                errors.push(format!(
                    "[NFe-Math] det[nItem={item_lbl}] IPI vIPI ({vipi}) != round(vBC ({vbc}) * pIPI ({pipi}%) / 100, 2) = {expected}"
                ));
            }
        }
        if let (Some(vbc), Some(ppis), Some(vpis)) = (det.pis_vbc, det.pis_ppis, det.pis_vpis)
            && let Some(prod) = checked_mul_dec(
                vbc,
                ppis,
                "NFe-Math",
                &format!("det[nItem={item_lbl}] PIS vBC * pPIS"),
                errors,
            )
            && let Some(quot) = checked_div_dec(
                prod,
                Decimal::from(100),
                "NFe-Math",
                &format!("det[nItem={item_lbl}] PIS / 100"),
                errors,
            )
        {
            let expected = round_tax(quot, 2);
            if round_tax(vpis, 2) != expected {
                errors.push(format!(
                    "[NFe-Math] det[nItem={item_lbl}] PIS vPIS ({vpis}) != round(vBC ({vbc}) * pPIS ({ppis}%) / 100, 2) = {expected}"
                ));
            }
        }
        if let (Some(vbc), Some(pcof), Some(vcof)) =
            (det.cofins_vbc, det.cofins_pcofins, det.cofins_vcofins)
            && let Some(prod) = checked_mul_dec(
                vbc,
                pcof,
                "NFe-Math",
                &format!("det[nItem={item_lbl}] COFINS vBC * pCOFINS"),
                errors,
            )
            && let Some(quot) = checked_div_dec(
                prod,
                Decimal::from(100),
                "NFe-Math",
                &format!("det[nItem={item_lbl}] COFINS / 100"),
                errors,
            )
        {
            let expected = round_tax(quot, 2);
            if round_tax(vcof, 2) != expected {
                errors.push(format!(
                    "[NFe-Math] det[nItem={item_lbl}] COFINS vCOFINS ({vcof}) != round(vBC ({vbc}) * pCOFINS ({pcof}%) / 100, 2) = {expected}"
                ));
            }
        }
        let _ = (&det.ind_tot, &det.v_tot_trib);
    }

    // Arithmetic check: reconcile ICMSTot product/tax/adjustment totals against <det> items
    // (excluding indTot="0" items from prod composition sums per SEFAZ NT 2016.002 W07-10/W08-10/
    // W09-10/W10-10/W15-10, and summing tax/devol adjustments per W04a-10/W06-10/W06a-10/W11-10/
    // W12a-10) and verify full SEFAZ 4.00 vNF formula (W16-10):
    //   vNF = vProd - vDesc - vICMSDeson + vST + vFCPST + vFrete + vSeg + vOutro + vII + vIPI + vIPIDevol.
    if let Some(sum_vprod) = checked_sum_dec(
        summary
            .dets
            .iter()
            .filter(|det| det.ind_tot.as_deref() != Some("0"))
            .filter_map(|det| det.v_prod),
        "NFe-Math",
        "sum(det/prod/vProd)",
        errors,
    ) && round_tax(sum_vprod, 2) != round_tax(summary.tot_vprod, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vProd ({}) != sum(det/prod/vProd where indTot!=0) ({})",
            summary.tot_vprod, sum_vprod
        ));
    }
    if let Some(sum_vfrete) = checked_sum_dec(
        summary
            .dets
            .iter()
            .filter(|det| det.ind_tot.as_deref() != Some("0"))
            .map(|det| det.v_frete),
        "NFe-Math",
        "sum(det/prod/vFrete)",
        errors,
    ) && round_tax(sum_vfrete, 2) != round_tax(summary.tot_vfrete, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vFrete ({}) != sum(det/prod/vFrete where indTot!=0) ({})",
            summary.tot_vfrete, sum_vfrete
        ));
    }
    if let Some(sum_vseg) = checked_sum_dec(
        summary
            .dets
            .iter()
            .filter(|det| det.ind_tot.as_deref() != Some("0"))
            .map(|det| det.v_seg),
        "NFe-Math",
        "sum(det/prod/vSeg)",
        errors,
    ) && round_tax(sum_vseg, 2) != round_tax(summary.tot_vseg, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vSeg ({}) != sum(det/prod/vSeg where indTot!=0) ({})",
            summary.tot_vseg, sum_vseg
        ));
    }
    if let Some(sum_vdesc) = checked_sum_dec(
        summary
            .dets
            .iter()
            .filter(|det| det.ind_tot.as_deref() != Some("0"))
            .map(|det| det.v_desc),
        "NFe-Math",
        "sum(det/prod/vDesc)",
        errors,
    ) && round_tax(sum_vdesc, 2) != round_tax(summary.tot_vdesc, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vDesc ({}) != sum(det/prod/vDesc where indTot!=0) ({})",
            summary.tot_vdesc, sum_vdesc
        ));
    }
    if let Some(sum_voutro) = checked_sum_dec(
        summary
            .dets
            .iter()
            .filter(|det| det.ind_tot.as_deref() != Some("0"))
            .map(|det| det.v_outro),
        "NFe-Math",
        "sum(det/prod/vOutro)",
        errors,
    ) && round_tax(sum_voutro, 2) != round_tax(summary.tot_voutro, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vOutro ({}) != sum(det/prod/vOutro where indTot!=0) ({})",
            summary.tot_voutro, sum_voutro
        ));
    }
    if let Some(sum_vbc) = checked_sum_dec(
        summary.det_vbcs.iter().copied(),
        "NFe-Math",
        "sum(det/imposto/ICMS/*/vBC)",
        errors,
    ) && round_tax(sum_vbc, 2) != round_tax(summary.tot_vbc, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vBC ({}) != sum(det/imposto/ICMS/*/vBC) ({})",
            summary.tot_vbc, sum_vbc
        ));
    }
    if let Some(sum_vicms) = checked_sum_dec(
        summary.det_vicms.iter().copied(),
        "NFe-Math",
        "sum(det/imposto/ICMS/*/vICMS)",
        errors,
    ) && round_tax(sum_vicms, 2) != round_tax(summary.tot_vicms, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vICMS ({}) != sum(det/imposto/ICMS/*/vICMS) ({})",
            summary.tot_vicms, sum_vicms
        ));
    }
    if let Some(sum_vicms_deson) = checked_sum_dec(
        summary.dets.iter().map(|det| det.icms_vicms_deson),
        "NFe-Math",
        "sum(det/imposto/ICMS/*/vICMSDeson)",
        errors,
    ) && round_tax(sum_vicms_deson, 2) != round_tax(summary.tot_vicms_deson, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vICMSDeson ({}) != sum(det/imposto/ICMS/*/vICMSDeson) ({})",
            summary.tot_vicms_deson, sum_vicms_deson
        ));
    }
    if let Some(sum_vst) = checked_sum_dec(
        summary.dets.iter().map(|det| det.icms_vicms_st),
        "NFe-Math",
        "sum(det/imposto/ICMS/*/vICMSST)",
        errors,
    ) && round_tax(sum_vst, 2) != round_tax(summary.tot_vst, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vST ({}) != sum(det/imposto/ICMS/*/vICMSST) ({})",
            summary.tot_vst, sum_vst
        ));
    }
    if let Some(sum_vfcpst) = checked_sum_dec(
        summary.dets.iter().map(|det| det.icms_vfcpst),
        "NFe-Math",
        "sum(det/imposto/ICMS/*/vFCPST)",
        errors,
    ) && round_tax(sum_vfcpst, 2) != round_tax(summary.tot_vfcpst, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vFCPST ({}) != sum(det/imposto/ICMS/*/vFCPST) ({})",
            summary.tot_vfcpst, sum_vfcpst
        ));
    }
    if let Some(sum_vii) = checked_sum_dec(
        summary.dets.iter().map(|det| det.ii_vii),
        "NFe-Math",
        "sum(det/imposto/II/vII)",
        errors,
    ) && round_tax(sum_vii, 2) != round_tax(summary.tot_vii, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vII ({}) != sum(det/imposto/II/vII) ({})",
            summary.tot_vii, sum_vii
        ));
    }
    if let Some(sum_vipi) = checked_sum_dec(
        summary.det_vipis.iter().copied(),
        "NFe-Math",
        "sum(det/imposto/IPI/*/vIPI)",
        errors,
    ) && round_tax(sum_vipi, 2) != round_tax(summary.tot_vipi, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vIPI ({}) != sum(det/imposto/IPI/*/vIPI) ({})",
            summary.tot_vipi, sum_vipi
        ));
    }
    if let Some(sum_vipi_devol) = checked_sum_dec(
        summary.dets.iter().map(|det| det.ipi_devol),
        "NFe-Math",
        "sum(det/impostoDevol/IPI/vIPIDevol)",
        errors,
    ) && round_tax(sum_vipi_devol, 2) != round_tax(summary.tot_vipi_devol, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vIPIDevol ({}) != sum(det/impostoDevol/IPI/vIPIDevol) ({})",
            summary.tot_vipi_devol, sum_vipi_devol
        ));
    }
    if let Some(sum_vpis) = checked_sum_dec(
        summary.det_vpis.iter().copied(),
        "NFe-Math",
        "sum(det/imposto/PIS/*/vPIS)",
        errors,
    ) && round_tax(sum_vpis, 2) != round_tax(summary.tot_vpis, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vPIS ({}) != sum(det/imposto/PIS/*/vPIS) ({})",
            summary.tot_vpis, sum_vpis
        ));
    }
    if let Some(sum_vcofins) = checked_sum_dec(
        summary.det_vcofins.iter().copied(),
        "NFe-Math",
        "sum(det/imposto/COFINS/*/vCOFINS)",
        errors,
    ) && round_tax(sum_vcofins, 2) != round_tax(summary.tot_vcofins, 2)
    {
        errors.push(format!(
            "[NFe-Math] ICMSTot/vCOFINS ({}) != sum(det/imposto/COFINS/*/vCOFINS) ({})",
            summary.tot_vcofins, sum_vcofins
        ));
    }
    if (summary.tot_vtrib.is_some() || !summary.det_vtribs.is_empty())
        && let Some(sum_vtrib) = checked_sum_dec(
            summary.det_vtribs.iter().copied(),
            "NFe-Math",
            "sum(det/imposto/vTotTrib)",
            errors,
        )
    {
        let tot_vtrib = summary.tot_vtrib.unwrap_or(Decimal::ZERO);
        if round_tax(sum_vtrib, 2) != round_tax(tot_vtrib, 2) {
            errors.push(format!(
                "[NFe-Math] ICMSTot/vTotTrib ({tot_vtrib}) != sum(det/imposto/vTotTrib) ({sum_vtrib})"
            ));
        }
    }
    if let Some(raw_vnf) = checked_sub_dec(
        summary.tot_vprod,
        summary.tot_vdesc,
        "NFe-Math",
        "ICMSTot/vNF",
        errors,
    )
    .and_then(|v| {
        checked_sub_dec(
            v,
            summary.tot_vicms_deson,
            "NFe-Math",
            "ICMSTot/vNF",
            errors,
        )
    })
    .and_then(|v| {
        checked_sum_dec(
            [
                v,
                summary.tot_vst,
                summary.tot_vfcpst,
                summary.tot_vfrete,
                summary.tot_vseg,
                summary.tot_voutro,
                summary.tot_vii,
                summary.tot_vipi,
                summary.tot_vipi_devol,
            ],
            "NFe-Math",
            "ICMSTot/vNF",
            errors,
        )
    }) {
        let expected_vnf = round_tax(raw_vnf, 2);
        if round_tax(summary.tot_vnf, 2) != expected_vnf {
            errors.push(format!(
                "[NFe-Math] ICMSTot/vNF ({}) != expected ({expected_vnf})",
                summary.tot_vnf
            ));
        }
    }

    // Payment reconciliation per SEFAZ NT 2016.002 (YA02-20 / YA03-10):
    // - tPag="90" (Sem Pagamento) is forbidden on finNFe="1" (only allowed for adjustment "3" or return/credit note "4").
    // - Every detPag entry with tPag="90" must have vPag=0.00 (even in mixed detPag lists), and vTroco must be 0.00.
    // - Otherwise sum(<pag><detPag><vPag>) - vTroco == ICMSTot/vNF.
    let is_adj_or_return = matches!(summary.fin_nfe.as_str(), "3" | "4");
    let any_sem_pagamento = summary.det_pags.iter().any(|p| p.t_pag.trim() == "90");
    let all_sem_pagamento = !summary.det_pags.is_empty()
        && summary.det_pags.iter().all(|p| p.t_pag.trim() == "90");
    if any_sem_pagamento {
        if !is_adj_or_return {
            errors.push(format!(
                "[NFe-Math] SEFAZ YA02-20: tPag='90' (Sem Pagamento) is not permitted for finNFe='{}' (only allowed for finNFe='3' or '4')",
                summary.fin_nfe
            ));
        }
        for (idx, p) in summary.det_pags.iter().enumerate() {
            if p.t_pag.trim() == "90"
                && let Some(v) = p.v_pag
                && !round_tax(v, 2).is_zero()
            {
                errors.push(format!(
                    "[NFe-Math] SEFAZ YA03-10: detPag[{}] with tPag='90' (Sem Pagamento) requires vPag=0.00 (got {v})",
                    idx + 1
                ));
            }
        }
        if !round_tax(summary.v_troco, 2).is_zero() {
            errors.push(format!(
                "[NFe-Math] SEFAZ YA03-10: tPag='90' (Sem Pagamento) requires vTroco=0.00 (got vTroco={})",
                summary.v_troco
            ));
        }
    }
    let sum_vpag_opt = checked_sum_dec(
        summary.det_pags.iter().filter_map(|p| p.v_pag),
        "NFe-Math",
        "sum(pag/detPag/vPag)",
        errors,
    );
    if is_adj_or_return && all_sem_pagamento {
        // vPag == 0.00 and vTroco == 0.00 already enforced above.
    } else if !summary.det_pags.is_empty() {
        if let Some(sum_vpag) = sum_vpag_opt
            && let Some(raw_net) = checked_sub_dec(
                sum_vpag,
                summary.v_troco,
                "NFe-Math",
                "sum(pag/detPag/vPag) - vTroco",
                errors,
            )
        {
            let net_pag = round_tax(raw_net, 2);
            if net_pag != round_tax(summary.tot_vnf, 2) {
                errors.push(format!(
                    "[NFe-Math] sum(pag/detPag/vPag) ({sum_vpag}) - vTroco ({}) = {net_pag} != ICMSTot/vNF ({})",
                    summary.v_troco, summary.tot_vnf
                ));
            }
        }
    } else if !is_adj_or_return && !round_tax(summary.tot_vnf, 2).is_zero() {
        errors.push(format!(
            "[NFe-Math] missing <pag><detPag> payment breakdown for ICMSTot/vNF ({})",
            summary.tot_vnf
        ));
    }
}

struct NfeStructure<'a> {
    is_proc: bool,
    nfe_slice: &'a str,
    inf_nfe_slice: &'a str,
    sig_slice: &'a str,
    signed_info_slice: &'a str,
    prot_nfe_slice: Option<&'a str>,
}

/// Inspects an XML document via `quick_xml` (skipping comments, CDATA, PIs, declarations)
/// and returns `(root_local_name, start_byte, end_byte)`, rejecting missing or duplicate roots.
fn inspect_root_span(xml: &str) -> ErpResult<(String, usize, usize)> {
    let mut reader = Reader::from_str(xml);
    let mut depth: usize = 0;
    let mut root_name: Option<String> = None;
    let mut root_start: Option<usize> = None;
    let mut root_span: Option<(String, usize, usize)> = None;

    loop {
        let start_pos = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = local_tag_name(e.name().as_ref());
                if depth == 0 {
                    if root_span.is_some() {
                        return Err(ErpError::Validation(
                            "malformed XML: multiple root elements".into(),
                        ));
                    }
                    root_name = Some(local);
                    root_start = Some(start_pos);
                }
                depth += 1;
            }
            Ok(Event::Empty(e)) => {
                let local = local_tag_name(e.name().as_ref());
                if depth == 0 {
                    if root_span.is_some() {
                        return Err(ErpError::Validation(
                            "malformed XML: multiple root elements".into(),
                        ));
                    }
                    let end_pos = reader.buffer_position() as usize;
                    root_span = Some((local, start_pos, end_pos));
                }
            }
            Ok(Event::End(e)) => {
                if depth == 0 {
                    return Err(ErpError::Validation("unbalanced XML closing tag".into()));
                }
                depth -= 1;
                if depth == 0 {
                    let expected = root_name.take().unwrap_or_default();
                    let actual = local_tag_name(e.name().as_ref());
                    if actual != expected {
                        return Err(ErpError::Validation(format!(
                            "mismatched root closing tag </{actual}> for <{expected}>"
                        )));
                    }
                    let s = root_start.take().unwrap_or(0);
                    let end_pos = reader.buffer_position() as usize;
                    root_span = Some((expected, s, end_pos));
                }
            }
            Ok(Event::Eof) => break,
            Ok(Event::Comment(_))
            | Ok(Event::CData(_))
            | Ok(Event::PI(_))
            | Ok(Event::Decl(_))
            | Ok(Event::DocType(_))
            | Ok(Event::Text(_)) => {}
            Err(e) => {
                return Err(ErpError::Validation(format!(
                    "malformed XML at byte {}: {e}",
                    reader.error_position()
                )));
            }
        }
    }

    if depth != 0 || root_start.is_some() {
        return Err(ErpError::Validation("unclosed XML root element".into()));
    }
    root_span.ok_or_else(|| ErpError::Validation("XML document has no root element".into()))
}

/// Finds byte spans of all direct children (`depth == 1`) with `local_name == target_local`
/// inside an XML element fragment, plus the total occurrence count at any nested depth (`>= 1`).
/// Skips XML comments, CDATA sections, and processing instructions.
fn find_child_spans(fragment: &str, target_local: &str) -> ErpResult<(Vec<(usize, usize)>, usize)> {
    let mut reader = Reader::from_str(fragment);
    let mut depth: usize = 0;
    let mut open_start: Option<usize> = None;
    let mut direct_spans = Vec::new();
    let mut total_count = 0usize;

    loop {
        let start_pos = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = local_tag_name(e.name().as_ref());
                if depth >= 1 && local == target_local {
                    total_count += 1;
                    if depth == 1 {
                        open_start = Some(start_pos);
                    }
                }
                depth += 1;
            }
            Ok(Event::Empty(e)) => {
                let local = local_tag_name(e.name().as_ref());
                if depth >= 1 && local == target_local {
                    total_count += 1;
                    if depth == 1 {
                        let end_pos = reader.buffer_position() as usize;
                        direct_spans.push((start_pos, end_pos));
                    }
                }
            }
            Ok(Event::End(e)) => {
                if depth == 0 {
                    return Err(ErpError::Validation("unbalanced XML closing tag".into()));
                }
                depth -= 1;
                if depth == 1
                    && let Some(s) = open_start.take()
                {
                    let local = local_tag_name(e.name().as_ref());
                    if local != target_local {
                        return Err(ErpError::Validation(format!(
                            "mismatched closing tag </{local}> for <{target_local}>"
                        )));
                    }
                    let end_pos = reader.buffer_position() as usize;
                    direct_spans.push((s, end_pos));
                }
            }
            Ok(Event::Eof) => break,
            Ok(Event::Comment(_))
            | Ok(Event::CData(_))
            | Ok(Event::PI(_))
            | Ok(Event::Decl(_))
            | Ok(Event::DocType(_))
            | Ok(Event::Text(_)) => {}
            Err(e) => {
                return Err(ErpError::Validation(format!(
                    "malformed XML at byte {}: {e}",
                    reader.error_position()
                )));
            }
        }
    }

    if depth != 0 || open_start.is_some() {
        return Err(ErpError::Validation("unclosed XML element".into()));
    }
    Ok((direct_spans, total_count))
}

fn extract_single_direct_child<'a>(
    fragment: &'a str,
    target_local: &str,
    parent_label: &str,
) -> ErpResult<&'a str> {
    let (direct_spans, total_count) = find_child_spans(fragment, target_local)?;
    if direct_spans.len() != 1 || total_count != 1 {
        return Err(ErpError::Validation(format!(
            "<{parent_label}> must contain exactly one direct child <{target_local}> (found {} direct, {} total)",
            direct_spans.len(),
            total_count
        )));
    }
    let (start, end) = direct_spans[0];
    Ok(&fragment[start..end])
}

/// Extracts exact byte-slice components of an `<NFe>` or `<nfeProc>` via `quick_xml`,
/// skipping comments/CDATA/PI and rejecting missing or duplicate elements.
fn extract_nfe_structure(xml: &str) -> ErpResult<NfeStructure<'_>> {
    let (root_local, root_start, root_end) = inspect_root_span(xml)?;
    let root_slice = &xml[root_start..root_end];

    let (is_proc, nfe_slice, prot_nfe_slice) = match root_local.as_str() {
        "NFe" => (false, root_slice, None),
        "nfeProc" => {
            let nfe = extract_single_direct_child(root_slice, "NFe", "nfeProc")?;
            let prot = extract_single_direct_child(root_slice, "protNFe", "nfeProc")?;
            (true, nfe, Some(prot))
        }
        other => {
            return Err(ErpError::Validation(format!(
                "unexpected NF-e root element <{other}>, expected <NFe> or <nfeProc>"
            )));
        }
    };

    let inf_nfe_slice = extract_single_direct_child(nfe_slice, "infNFe", "NFe")?;
    let sig_slice = extract_single_direct_child(nfe_slice, "Signature", "NFe")?;
    let signed_info_slice = extract_single_direct_child(sig_slice, "SignedInfo", "Signature")?;

    Ok(NfeStructure {
        is_proc,
        nfe_slice,
        inf_nfe_slice,
        sig_slice,
        signed_info_slice,
        prot_nfe_slice,
    })
}

fn parse_nfe_decimal(path: &[String], val: &str) -> ErpResult<Decimal> {
    val.parse::<Decimal>().map_err(|_| {
        ErpError::Validation(format!(
            "[NFe-Math] non-numeric NF-e element '{}' value '{val}'",
            path.join("/")
        ))
    })
}

fn format_nfe_dec_var(value: Decimal, min_dp: u32, max_dp: u32) -> String {
    let rounded = round_tax(value, max_dp).normalize();
    let dp = rounded.scale().clamp(min_dp, max_dp);
    format_tax_fixed(rounded, dp)
}

fn parse_nfe_summary_from_structure(structure: &NfeStructure<'_>) -> ErpResult<ParsedNfeSummary> {
    let mut summary = ParsedNfeSummary::default();

    // Parse NF-e fiscal fields strictly from the exact `<infNFe>` slice that XMLDSig verifies.
    {
        let mut reader = Reader::from_str(structure.inf_nfe_slice);
        let mut path: Vec<String> = Vec::new();
        let mut text_stack: Vec<String> = Vec::new();
        let mut buf = Vec::new();
        let mut current_det: Option<ParsedNfeDet> = None;
        let mut current_det_pag: Option<ParsedNfeDetPag> = None;

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => {
                    let local = local_tag_name(e.name().as_ref());
                    if path.is_empty() && local == "infNFe" {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"Id" {
                                summary.inf_nfe_id =
                                    String::from_utf8_lossy(&attr.value).into_owned();
                            }
                        }
                    } else if path.len() == 1 && path[0] == "infNFe" && local == "det" {
                        let mut det = ParsedNfeDet::default();
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"nItem" {
                                det.n_item = String::from_utf8_lossy(&attr.value).into_owned();
                            }
                        }
                        current_det = Some(det);
                    } else if path.len() == 2
                        && path[0] == "infNFe"
                        && path[1] == "pag"
                        && local == "detPag"
                    {
                        current_det_pag = Some(ParsedNfeDetPag::default());
                    }
                    path.push(local);
                    text_stack.push(String::new());
                }
                Ok(Event::Empty(e)) => {
                    let local = local_tag_name(e.name().as_ref());
                    if path.is_empty() && local == "infNFe" {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"Id" {
                                summary.inf_nfe_id =
                                    String::from_utf8_lossy(&attr.value).into_owned();
                            }
                        }
                    }
                }
                Ok(Event::Text(t)) => {
                    let chunk = t.unescape().map_err(|e| {
                        ErpError::Validation(format!("XML unescape error in <infNFe>: {e}"))
                    })?;
                    if let Some(slot) = text_stack.last_mut() {
                        slot.push_str(&chunk);
                    }
                }
                Ok(Event::CData(c)) => {
                    let chunk = std::str::from_utf8(c.as_ref()).map_err(|e| {
                        ErpError::Validation(format!(
                            "invalid UTF-8 in <infNFe> CDATA section: {e}"
                        ))
                    })?;
                    if let Some(slot) = text_stack.last_mut() {
                        slot.push_str(chunk);
                    }
                }
                Ok(Event::End(_)) => {
                    let val = text_stack.pop().unwrap_or_default().trim().to_string();
                    if !val.is_empty() {
                        if path.len() == 4
                            && path[0] == "infNFe"
                            && path[1] == "det"
                            && path[2] == "prod"
                        {
                            match path[3].as_str() {
                                "qCom" => {
                                    let d = parse_nfe_decimal(&path, &val)?;
                                    if let Some(det) = current_det.as_mut() {
                                        det.q_com = Some(d);
                                    }
                                }
                                "vUnCom" => {
                                    let d = parse_nfe_decimal(&path, &val)?;
                                    if let Some(det) = current_det.as_mut() {
                                        det.v_un_com = Some(d);
                                    }
                                }
                                "vProd" => {
                                    let d = parse_nfe_decimal(&path, &val)?;
                                    if let Some(det) = current_det.as_mut() {
                                        det.v_prod = Some(d);
                                    }
                                }
                                "vFrete" => {
                                    let d = parse_nfe_decimal(&path, &val)?;
                                    if let Some(det) = current_det.as_mut() {
                                        det.v_frete = det.v_frete.checked_add(d).ok_or_else(|| {
                                            ErpError::Validation(
                                                "[NFe-Math] det/prod/vFrete numeric overflow"
                                                    .into(),
                                            )
                                        })?;
                                    }
                                }
                                "vSeg" => {
                                    let d = parse_nfe_decimal(&path, &val)?;
                                    if let Some(det) = current_det.as_mut() {
                                        det.v_seg = det.v_seg.checked_add(d).ok_or_else(|| {
                                            ErpError::Validation(
                                                "[NFe-Math] det/prod/vSeg numeric overflow".into(),
                                            )
                                        })?;
                                    }
                                }
                                "vDesc" => {
                                    let d = parse_nfe_decimal(&path, &val)?;
                                    if let Some(det) = current_det.as_mut() {
                                        det.v_desc = det.v_desc.checked_add(d).ok_or_else(|| {
                                            ErpError::Validation(
                                                "[NFe-Math] det/prod/vDesc numeric overflow".into(),
                                            )
                                        })?;
                                    }
                                }
                                "vOutro" => {
                                    let d = parse_nfe_decimal(&path, &val)?;
                                    if let Some(det) = current_det.as_mut() {
                                        det.v_outro = det.v_outro.checked_add(d).ok_or_else(|| {
                                            ErpError::Validation(
                                                "[NFe-Math] det/prod/vOutro numeric overflow"
                                                    .into(),
                                            )
                                        })?;
                                    }
                                }
                                "indTot" => {
                                    if let Some(det) = current_det.as_mut() {
                                        det.ind_tot = Some(val.clone());
                                    }
                                }
                                _ => {}
                            }
                        } else if path.len() >= 4
                            && path[0] == "infNFe"
                            && path[1] == "det"
                            && path[2] == "imposto"
                        {
                            let leaf = path[path.len() - 1].as_str();
                            if path.len() == 4 && leaf == "vTotTrib" {
                                let d = parse_nfe_decimal(&path, &val)?;
                                summary.det_vtribs.push(d);
                                if let Some(det) = current_det.as_mut() {
                                    det.v_tot_trib = Some(d);
                                }
                            } else {
                                match (path[3].as_str(), leaf) {
                                    ("ICMS", "vBC") if path.len() == 6 => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        summary.det_vbcs.push(d);
                                        if let Some(det) = current_det.as_mut() {
                                            det.icms_vbc = Some(d);
                                        }
                                    }
                                    ("ICMS", "pICMS") if path.len() == 6 => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.icms_picms = Some(d);
                                        }
                                    }
                                    ("ICMS", "vICMS") if path.len() == 6 => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        summary.det_vicms.push(d);
                                        if let Some(det) = current_det.as_mut() {
                                            det.icms_vicms = Some(d);
                                        }
                                    }
                                    ("ICMS", "vICMSDeson") if path.len() == 6 => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.icms_vicms_deson = det
                                                .icms_vicms_deson
                                                .checked_add(d)
                                                .ok_or_else(|| {
                                                    ErpError::Validation(
                                                        "[NFe-Math] det/imposto/ICMS vICMSDeson numeric overflow"
                                                            .into(),
                                                    )
                                                })?;
                                        }
                                    }
                                    ("ICMS", "vICMSST") if path.len() == 6 => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.icms_vicms_st = det
                                                .icms_vicms_st
                                                .checked_add(d)
                                                .ok_or_else(|| {
                                                    ErpError::Validation(
                                                        "[NFe-Math] det/imposto/ICMS vICMSST numeric overflow"
                                                            .into(),
                                                    )
                                                })?;
                                        }
                                    }
                                    ("ICMS", "vFCPST") if path.len() == 6 => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.icms_vfcpst = det
                                                .icms_vfcpst
                                                .checked_add(d)
                                                .ok_or_else(|| {
                                                    ErpError::Validation(
                                                        "[NFe-Math] det/imposto/ICMS vFCPST numeric overflow"
                                                            .into(),
                                                    )
                                                })?;
                                        }
                                    }
                                    ("II", "vII") if path.len() == 5 => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.ii_vii = det.ii_vii.checked_add(d).ok_or_else(|| {
                                                ErpError::Validation(
                                                    "[NFe-Math] det/imposto/II/vII numeric overflow"
                                                        .into(),
                                                )
                                            })?;
                                        }
                                    }
                                    ("IPI", "vBC") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.ipi_vbc = Some(d);
                                        }
                                    }
                                    ("IPI", "pIPI") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.ipi_pipi = Some(d);
                                        }
                                    }
                                    ("IPI", "vIPI") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        summary.det_vipis.push(d);
                                        if let Some(det) = current_det.as_mut() {
                                            det.ipi_vipi = Some(d);
                                        }
                                    }
                                    ("PIS", "vBC") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.pis_vbc = Some(d);
                                        }
                                    }
                                    ("PIS", "pPIS") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.pis_ppis = Some(d);
                                        }
                                    }
                                    ("PIS", "vPIS") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        summary.det_vpis.push(d);
                                        if let Some(det) = current_det.as_mut() {
                                            det.pis_vpis = Some(d);
                                        }
                                    }
                                    ("COFINS", "vBC") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.cofins_vbc = Some(d);
                                        }
                                    }
                                    ("COFINS", "pCOFINS") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        if let Some(det) = current_det.as_mut() {
                                            det.cofins_pcofins = Some(d);
                                        }
                                    }
                                    ("COFINS", "vCOFINS") => {
                                        let d = parse_nfe_decimal(&path, &val)?;
                                        summary.det_vcofins.push(d);
                                        if let Some(det) = current_det.as_mut() {
                                            det.cofins_vcofins = Some(d);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        } else if path.len() == 5
                            && path[0] == "infNFe"
                            && path[1] == "det"
                            && path[2] == "impostoDevol"
                            && path[3] == "IPI"
                            && path[4] == "vIPIDevol"
                        {
                            let d = parse_nfe_decimal(&path, &val)?;
                            if let Some(det) = current_det.as_mut() {
                                det.ipi_devol = det.ipi_devol.checked_add(d).ok_or_else(|| {
                                    ErpError::Validation(
                                        "[NFe-Math] det/impostoDevol/IPI/vIPIDevol numeric overflow"
                                            .into(),
                                    )
                                })?;
                            }
                        } else if path.len() == 4
                            && path[0] == "infNFe"
                            && path[1] == "pag"
                            && path[2] == "detPag"
                        {
                            if let Some(dp) = current_det_pag.as_mut() {
                                match path[3].as_str() {
                                    "tPag" => dp.t_pag = val.clone(),
                                    "vPag" => dp.v_pag = Some(parse_nfe_decimal(&path, &val)?),
                                    _ => {}
                                }
                            }
                        } else if path.len() == 3
                            && path[0] == "infNFe"
                            && path[1] == "pag"
                            && path[2] == "vTroco"
                        {
                            summary.v_troco = parse_nfe_decimal(&path, &val)?;
                        } else if path.len() == 3 && path[0] == "infNFe" && path[1] == "ide" {
                            match path[2].as_str() {
                                "cUF" => summary.c_uf = val,
                                "cNF" => summary.c_nf = val,
                                "mod" => summary.modelo = val,
                                "serie" => summary.serie = val,
                                "nNF" => summary.n_nf = val,
                                "dhEmi" => summary.dh_emi = val,
                                "tpEmis" => summary.tp_emis = val,
                                "cDV" => summary.c_dv = val,
                                "finNFe" => summary.fin_nfe = val,
                                _ => {}
                            }
                        } else if path.len() == 3
                            && path[0] == "infNFe"
                            && path[1] == "emit"
                            && path[2] == "CNPJ"
                        {
                            summary.emit_cnpj = val;
                        } else if path.len() == 4
                            && path[0] == "infNFe"
                            && path[1] == "total"
                            && path[2] == "ICMSTot"
                        {
                            match path[3].as_str() {
                                "vBC" => summary.tot_vbc = parse_nfe_decimal(&path, &val)?,
                                "vICMS" => summary.tot_vicms = parse_nfe_decimal(&path, &val)?,
                                "vICMSDeson" => {
                                    summary.tot_vicms_deson = parse_nfe_decimal(&path, &val)?
                                }
                                "vProd" => summary.tot_vprod = parse_nfe_decimal(&path, &val)?,
                                "vIPI" => summary.tot_vipi = parse_nfe_decimal(&path, &val)?,
                                "vIPIDevol" => {
                                    summary.tot_vipi_devol = parse_nfe_decimal(&path, &val)?
                                }
                                "vPIS" => summary.tot_vpis = parse_nfe_decimal(&path, &val)?,
                                "vCOFINS" => summary.tot_vcofins = parse_nfe_decimal(&path, &val)?,
                                "vTotTrib" => {
                                    summary.tot_vtrib = Some(parse_nfe_decimal(&path, &val)?);
                                }
                                "vFrete" => summary.tot_vfrete = parse_nfe_decimal(&path, &val)?,
                                "vSeg" => summary.tot_vseg = parse_nfe_decimal(&path, &val)?,
                                "vDesc" => summary.tot_vdesc = parse_nfe_decimal(&path, &val)?,
                                "vOutro" => summary.tot_voutro = parse_nfe_decimal(&path, &val)?,
                                "vST" => summary.tot_vst = parse_nfe_decimal(&path, &val)?,
                                "vFCPST" => summary.tot_vfcpst = parse_nfe_decimal(&path, &val)?,
                                "vII" => summary.tot_vii = parse_nfe_decimal(&path, &val)?,
                                "vNF" => summary.tot_vnf = parse_nfe_decimal(&path, &val)?,
                                _ => {}
                            }
                        }
                    }

                    if path.len() == 2 && path[0] == "infNFe" && path[1] == "det" {
                        if let Some(det) = current_det.take() {
                            summary.dets.push(det);
                        }
                    } else if path.len() == 3
                        && path[0] == "infNFe"
                        && path[1] == "pag"
                        && path[2] == "detPag"
                    {
                        if let Some(dp) = current_det_pag.take() {
                            summary.det_pags.push(dp);
                        }
                    }
                    path.pop();
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    return Err(ErpError::Validation(format!(
                        "malformed <infNFe> XML at byte {}: {e}",
                        reader.error_position()
                    )));
                }
                _ => {}
            }
            buf.clear();
        }
    }

    // Bind DigestValue strictly from the verified `<SignedInfo>/<Reference>/<DigestValue>`.
    if let Ok(ref_slice) =
        extract_single_direct_child(structure.signed_info_slice, "Reference", "SignedInfo")
        && let Ok(dv_slice) = extract_single_direct_child(ref_slice, "DigestValue", "Reference")
        && let Some(dv) = extract_root_text(dv_slice)
    {
        summary.digest_value = dv;
    }

    // Parse authorization protocol fields strictly from `<protNFe>` when present.
    if let Some(prot_slice) = structure.prot_nfe_slice {
        let mut reader = Reader::from_str(prot_slice);
        let mut path: Vec<String> = Vec::new();
        let mut text_stack: Vec<String> = Vec::new();
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => {
                    path.push(local_tag_name(e.name().as_ref()));
                    text_stack.push(String::new());
                }
                Ok(Event::Text(t)) => {
                    let chunk = t.unescape().map_err(|e| {
                        ErpError::Validation(format!("XML unescape error in <protNFe>: {e}"))
                    })?;
                    if let Some(slot) = text_stack.last_mut() {
                        slot.push_str(&chunk);
                    }
                }
                Ok(Event::CData(c)) => {
                    let chunk = std::str::from_utf8(c.as_ref()).map_err(|e| {
                        ErpError::Validation(format!(
                            "invalid UTF-8 in <protNFe> CDATA section: {e}"
                        ))
                    })?;
                    if let Some(slot) = text_stack.last_mut() {
                        slot.push_str(chunk);
                    }
                }
                Ok(Event::End(_)) => {
                    let val = text_stack.pop().unwrap_or_default().trim().to_string();
                    if !val.is_empty() && path.len() >= 2 && path[path.len() - 2] == "infProt" {
                        match path[path.len() - 1].as_str() {
                            "chNFe" => summary.prot_ch_nfe = Some(val),
                            "cStat" => summary.prot_c_stat = Some(val),
                            "digVal" => summary.prot_dig_val = Some(val),
                            _ => {}
                        }
                    }
                    path.pop();
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    return Err(ErpError::Validation(format!(
                        "malformed <protNFe> XML at byte {}: {e}",
                        reader.error_position()
                    )));
                }
                _ => {}
            }
            buf.clear();
        }
    }

    if summary.inf_nfe_id.is_empty() {
        return Err(ErpError::Validation("NF-e XML missing <infNFe Id=\"...\">".into()));
    }
    Ok(summary)
}

fn local_tag_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    match s.rsplit_once(':') {
        Some((_, local)) => local.to_string(),
        None => s.into_owned(),
    }
}

fn strip_root_xmlns(fragment: &str, xmlns: &str) -> String {
    let Some(open_end) = fragment.find('>') else {
        return fragment.to_string();
    };
    let attr = format!(" xmlns=\"{xmlns}\"");
    let opening = &fragment[..open_end];
    if opening.contains(&attr) {
        let mut out = String::with_capacity(fragment.len());
        out.push_str(&opening.replacen(&attr, "", 1));
        out.push_str(&fragment[open_end..]);
        out
    } else {
        fragment.to_string()
    }
}

fn ensure_root_xmlns(fragment: &str, tag: &str, xmlns: &str) -> String {
    let open_end = match fragment.find('>') {
        Some(i) => i,
        None => return fragment.to_string(),
    };
    let opening = &fragment[..open_end];
    if opening.contains("xmlns=") {
        return fragment.to_string();
    }
    let prefix = format!("<{tag}");
    if opening.starts_with(&prefix) {
        let mut out = String::with_capacity(fragment.len() + xmlns.len() + 16);
        out.push_str(&opening.replacen(&prefix, &format!("<{tag} xmlns=\"{xmlns}\""), 1));
        out.push_str(&fragment[open_end..]);
        out
    } else {
        fragment.to_string()
    }
}

fn extract_root_attr(fragment: &str, attr_name: &str) -> Option<String> {
    let mut reader = Reader::from_str(fragment);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                for attr in e.attributes().flatten() {
                    if attr.key.as_ref() == attr_name.as_bytes() {
                        return Some(String::from_utf8_lossy(&attr.value).into_owned());
                    }
                }
                return None;
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

fn extract_root_text(fragment: &str) -> Option<String> {
    let mut reader = Reader::from_str(fragment);
    let mut buf = Vec::new();
    let mut depth = 0usize;
    let mut collected = String::new();
    let mut saw_root = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(_)) => {
                saw_root = true;
                depth += 1;
            }
            Ok(Event::Empty(_)) => {
                if depth == 0 {
                    return None;
                }
            }
            Ok(Event::Text(t)) if depth == 1 => {
                collected.push_str(&t.unescape().ok()?);
            }
            Ok(Event::CData(c)) if depth == 1 => {
                collected.push_str(std::str::from_utf8(c.as_ref()).ok()?);
            }
            Ok(Event::End(_)) => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                if depth == 0 && saw_root {
                    let trimmed = collected.trim().to_string();
                    return (!trimmed.is_empty()).then_some(trimmed);
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

fn parse_u32_digits(raw: &str, default_val: u32) -> u32 {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        default_val
    } else {
        digits.parse::<u32>().unwrap_or(default_val)
    }
}

fn normalize_cep(raw: &str) -> ErpResult<String> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() != 8 {
        return Err(ErpError::Validation(format!(
            "invalid Brazilian CEP '{raw}': must have 8 numeric digits"
        )));
    }
    Ok(digits)
}

fn split_street_and_number(street: &str) -> (String, String) {
    let trimmed = street.trim();
    if let Some((left, right)) = trimmed.rsplit_once(',') {
        let l = left.trim();
        let r = right.trim();
        if l.chars().count() >= 2 && !r.is_empty() {
            return (l.to_string(), r.to_string());
        }
    }
    let l = if trimmed.chars().count() >= 2 {
        trimmed.to_string()
    } else {
        "RUA PRINCIPAL".to_string()
    };
    (l, "S/N".to_string())
}

fn resolve_seller_ie(pack: &BrNfePack, invoice: &TaxInvoice) -> String {
    if let Some(ea) = invoice.seller.electronic_address.as_deref() {
        let digits: String = ea.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 2 && digits.len() <= 14 {
            return digits;
        }
    }
    pack.seller_ie.clone()
}

fn resolve_br_tpag(payment_form: &str) -> &'static str {
    let norm = payment_form.trim().to_ascii_uppercase();
    match norm.as_str() {
        "01" => "01",
        "03" | "30" => "15", // Boleto / bank transfer
        "15" => "15",
        "17" | "PIX" => "17",
        "18" | "58" => "18", // Transferência bancária
        "90" => "90",
        _ => "15",
    }
}

/// Sanitizes text to obey SEFAZ NF-e 4.00 `TString` (`[!-ÿ]{1}[ -ÿ]*[!-ÿ]{1}|[!-ÿ]{1}`),
/// transliterating common non-Latin-1 punctuation, collapsing control chars/whitespace, trimming
/// AFTER truncating to `max_chars`, and applying `fallback` if shorter than `min_chars`.
fn sanitize_sefaz_tstring(s: &str, min_chars: usize, max_chars: usize, fallback: &str) -> String {
    let mut mapped = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '—' | '–' | '―' | '−' | '•' => mapped.push('-'),
            '‘' | '’' | '‚' => mapped.push('\''),
            '“' | '”' | '„' => mapped.push('"'),
            '…' => mapped.push_str("..."),
            '€' => mapped.push_str("EUR"),
            '≥' => mapped.push_str(">="),
            '≤' => mapped.push_str("<="),
            '→' => mapped.push_str("->"),
            '\u{00A0}' => mapped.push(' '),
            c if c.is_control() => mapped.push(' '),
            '\u{0020}'..='\u{007E}' | '\u{00A1}'..='\u{00FF}' => mapped.push(ch),
            _ => mapped.push(' '),
        }
    }
    let collapsed = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = collapsed.chars().take(max_chars).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    if out.chars().count() < min_chars {
        let mut fb: String = fallback
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(max_chars)
            .collect();
        while fb.ends_with(' ') {
            fb.pop();
        }
        fb
    } else {
        out
    }
}

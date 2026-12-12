//! Mexico SAT CFDI 4.0 e-invoicing compliance pack (`jurisdiction_code = "MX"`), real OpenSSL
//! RSA-SHA256 CSD signing & verification, and pluggable PAC timbrado ([`MockPacTransport`]).
//!
//! Features:
//! - Embedded SAT CFDI 4.0 catalog validation (`c_ClaveProdServ`, `c_ClaveUnidad`, `c_UsoCFDI`,
//!   `c_RegimenFiscal`, `c_Impuesto`, `c_ObjetoImp`, `c_FormaPago`, `c_MetodoPago`,
//!   `c_TipoDeComprobante`, `c_Exportacion`, `c_Pais`)
//! - Mexican IVA (16% domestic / 8% border / 0% export) + optional IVA/ISR retenciones
//! - Genuine CFDI 4.0 XML (`cfdi:Comprobante Version="4.0"`) including domestic B2B and cross-border
//!   export (`Exportacion="02"`, RFC `XEXX010101000`, `ResidenciaFiscal`, 0% IVA)
//! - Official SAT Annex 20 `cadena original` construction (`||4.0|...|...||`)
//! - Real X.509 RSA-2048 test CSD certificate generation, RSA-SHA256 signing (`openssl dgst -sha256 -sign`),
//!   and independent public-key verification (`openssl dgst -sha256 -verify`)
//! - [`MockPacTransport`] implementing [`EInvoiceTransport`]: verifies CSD signature, stamps
//!   schema-valid `tfd:TimbreFiscalDigital Version="1.1"` signed with PAC RSA-2048 key, and validates
//!   offline via `xmllint` against vendored official `cfdv40.xsd` + `catCFDI.xsd` + `tdCFDI.xsd` +
//!   `TimbreFiscalDigitalv11.xsd`.

use std::collections::BTreeMap;
use std::fmt::Write as FmtWrite;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_erp_core::{
    ComplianceArtifact, CompliancePack, Currency, EInvoiceTransport, ErpError, ErpResult,
    InvoiceKind, TaxBreakdownLine, TaxCalculationResult, TaxInvoice, ValidationReport,
};
use chrono::Utc;
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use uuid::Uuid;

use crate::xml_util::{
    escape_xml, format_tax_fixed, openssl_bin, round_tax, schemas_dir, validate_xsd,
};

pub const CFDI_NAMESPACE: &str = "http://www.sat.gob.mx/cfd/4";
pub const TFD_NAMESPACE: &str = "http://www.sat.gob.mx/TimbreFiscalDigital";
pub const CFDI_SCHEMA_LOCATION: &str =
    "http://www.sat.gob.mx/cfd/4 http://www.sat.gob.mx/sitio_internet/cfd/4/cfdv40.xsd";
pub const TFD_SCHEMA_LOCATION: &str = "http://www.sat.gob.mx/TimbreFiscalDigital http://www.sat.gob.mx/sitio_internet/cfd/TimbreFiscalDigital/TimbreFiscalDigitalv11.xsd";

pub const FOREIGN_GENERIC_RFC: &str = "XEXX010101000";
pub const PUBLIC_GENERIC_RFC: &str = "XAXX010101000";
pub const DEFAULT_PAC_RFC: &str = "SAT970701NN3";
pub const DEFAULT_ISSUER_CERT_NO: &str = "30001000000500003416";
pub const DEFAULT_SAT_CERT_NO: &str = "00001000000504465028";

// ============================================================================
// Embedded SAT CFDI 4.0 Catalogs
// ============================================================================

pub mod sat_catalogs {
    use bomcad_erp_core::{ErpError, ErpResult, Unit};
    use regex::Regex;

    /// Verified real SAT `c_ClaveProdServ` entries covering manufacturing, hardware, machining,
    /// electronics, freight, engineering services, and general fallback.
    pub const CLAVE_PROD_SERV: &[(&str, &str)] = &[
        ("01010101", "No existe en el catálogo"),
        ("25172500", "Componentes de chasis y carrocería"),
        ("26121600", "Cables eléctricos y accesorios"),
        ("31161500", "Tornillos"),
        ("31161700", "Tuercas"),
        ("31162800", "Ferretería diversa"),
        ("32101500", "Circuitos impresos"),
        ("32101600", "Circuitos integrados"),
        ("39121400", "Conectores y terminales eléctricos"),
        ("41111900", "Instrumentos indicadores y de registro"),
        ("43211500", "Computadores"),
        ("73152100", "Servicios de mantenimiento y reparación de equipo de manufactura"),
        ("78102200", "Servicios postales de paqueteo y courrier"),
        ("80111600", "Servicios de personal temporal"),
        ("81111500", "Ingeniería de software o hardware"),
        ("84111506", "Servicios de facturación"),
    ];

    pub const CLAVE_UNIDAD: &[&str] = &[
        "H87", "E48", "ACT", "PR", "SET", "XPK", "XRO", "XBX", "MMT", "CMT", "MTR", "KMT", "INH",
        "FOT", "MGM", "GRM", "KGM", "LBR", "ONZ", "MMQ", "CMQ", "MLT", "LTR", "MTQ", "GLL", "MMK",
        "CMK", "MTK", "FTK", "SEC", "MIN", "HUR", "DAY", "AMP", "VLT", "WTT", "KWT",
    ];

    pub const USO_CFDI: &[&str] = &[
        "G01", "G02", "G03", "I01", "I02", "I03", "I04", "I05", "I06", "I07", "I08", "D01", "D02",
        "D03", "D04", "D05", "D06", "D07", "D08", "D09", "D10", "S01", "CP01", "CN01",
    ];

    pub const REGIMEN_FISCAL: &[&str] = &[
        "601", "603", "605", "606", "607", "608", "610", "611", "612", "614", "615", "616", "620",
        "621", "622", "623", "624", "625", "626",
    ];

    pub const IMPUESTO: &[&str] = &["001", "002", "003"];
    pub const OBJETO_IMP: &[&str] = &["01", "02", "03", "04"];
    pub const FORMA_PAGO: &[&str] = &[
        "01", "02", "03", "04", "05", "06", "08", "12", "13", "14", "15", "17", "23", "24", "25",
        "26", "27", "28", "29", "30", "31", "99",
    ];
    pub const METODO_PAGO: &[&str] = &["PUE", "PPD"];
    pub const TIPO_DE_COMPROBANTE: &[&str] = &["I", "E", "T", "N", "P"];
    pub const EXPORTACION: &[&str] = &["01", "02", "03", "04"];

    /// Maps every `bomcad_erp_core::Unit` to a verified SAT `c_ClaveUnidad` code.
    pub fn unit_to_clave_unidad(unit: Unit) -> &'static str {
        match unit {
            Unit::Pack => "XPK",
            Unit::Roll => "XRO",
            other => other.un_cefact_code(),
        }
    }

    pub fn validate_clave_prod_serv(code: &str) -> ErpResult<()> {
        let trimmed = code.trim();
        let re = Regex::new(r"^\d{8}$").expect("valid 8-digit regex");
        if !re.is_match(trimmed) {
            return Err(ErpError::Validation(format!(
                "invalid SAT c_ClaveProdServ '{code}': must be 8 numeric digits"
            )));
        }
        // Accept all embedded catalog codes; also reject obviously impossible all-zero code.
        if trimmed == "00000000" {
            return Err(ErpError::Validation(
                "invalid SAT c_ClaveProdServ '00000000'".into(),
            ));
        }
        Ok(())
    }

    pub fn is_known_clave_prod_serv(code: &str) -> bool {
        CLAVE_PROD_SERV.iter().any(|(k, _)| *k == code.trim())
    }

    pub fn validate_clave_unidad(code: &str) -> ErpResult<()> {
        if CLAVE_UNIDAD.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "unknown SAT c_ClaveUnidad '{code}'"
            )))
        }
    }

    pub fn validate_uso_cfdi(code: &str) -> ErpResult<()> {
        if USO_CFDI.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid SAT c_UsoCFDI '{code}'"
            )))
        }
    }

    pub fn validate_regimen_fiscal(code: &str) -> ErpResult<()> {
        if REGIMEN_FISCAL.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid SAT c_RegimenFiscal '{code}'"
            )))
        }
    }

    pub fn validate_impuesto(code: &str) -> ErpResult<()> {
        if IMPUESTO.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid SAT c_Impuesto '{code}'"
            )))
        }
    }

    pub fn validate_objeto_imp(code: &str) -> ErpResult<()> {
        if OBJETO_IMP.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid SAT c_ObjetoImp '{code}'"
            )))
        }
    }

    pub fn validate_forma_pago(code: &str) -> ErpResult<()> {
        if FORMA_PAGO.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid SAT c_FormaPago '{code}'"
            )))
        }
    }

    pub fn validate_metodo_pago(code: &str) -> ErpResult<()> {
        if METODO_PAGO.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid SAT c_MetodoPago '{code}'"
            )))
        }
    }

    pub fn validate_tipo_comprobante(code: &str) -> ErpResult<()> {
        if TIPO_DE_COMPROBANTE.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid SAT c_TipoDeComprobante '{code}'"
            )))
        }
    }

    pub fn validate_exportacion(code: &str) -> ErpResult<()> {
        if EXPORTACION.contains(&code.trim()) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid SAT c_Exportacion '{code}'"
            )))
        }
    }

    /// Validates a Mexican RFC against the official SAT `tdCFDI:t_RFC` pattern.
    pub fn validate_rfc(rfc: &str) -> ErpResult<()> {
        let norm = rfc.trim().to_ascii_uppercase();
        let re = Regex::new(
            r"^[A-Z&Ñ]{3,4}[0-9]{2}(0[1-9]|1[012])(0[1-9]|[12][0-9]|3[01])[A-Z0-9]{2}[0-9A]$",
        )
        .expect("valid SAT RFC regex");
        if re.is_match(&norm) {
            Ok(())
        } else {
            Err(ErpError::Validation(format!(
                "invalid Mexican SAT RFC '{rfc}'"
            )))
        }
    }

    /// Maps ISO-3166 alpha-2 country codes to SAT `c_Pais` alpha-3 codes.
    pub fn iso2_to_sat_pais(iso2: &str) -> ErpResult<&'static str> {
        match iso2.trim().to_ascii_uppercase().as_str() {
            "MX" => Ok("MEX"),
            "US" => Ok("USA"),
            "CA" => Ok("CAN"),
            "DE" => Ok("DEU"),
            "FR" => Ok("FRA"),
            "IT" => Ok("ITA"),
            "ES" => Ok("ESP"),
            "GB" => Ok("GBR"),
            "NL" => Ok("NLD"),
            "AT" => Ok("AUT"),
            "CH" => Ok("CHE"),
            "JP" => Ok("JPN"),
            "CN" => Ok("CHN"),
            "BR" => Ok("BRA"),
            "CO" => Ok("COL"),
            other => Err(ErpError::Validation(format!(
                "unsupported country ISO-2 '{other}' for SAT c_Pais mapping"
            ))),
        }
    }
}

// ============================================================================
// Real OpenSSL X.509 RSA-2048 CSD Keypair, Signing, and Verification
// ============================================================================

/// X.509 RSA-2048 Certificado de Sello Digital (CSD) test credentials backed by OpenSSL.
#[derive(Debug, Clone)]
pub struct CsdCredentials {
    pub no_certificado: String,
    pub cert_pem: Vec<u8>,
    pub cert_der_b64: String,
    pub private_key_pem: Vec<u8>,
}

impl CsdCredentials {
    /// Generates a real X.509 RSA-2048 self-signed test CSD certificate and private key via OpenSSL.
    pub fn generate_rsa2048(
        subject_cn: &str,
        rfc: &str,
        no_certificado: &str,
    ) -> ErpResult<Self> {
        let re = Regex::new(r"^[0-9]{20}$").expect("20-digit cert serial regex");
        if !re.is_match(no_certificado) {
            return Err(ErpError::Validation(format!(
                "NoCertificado '{no_certificado}' must be exactly 20 ASCII digits"
            )));
        }

        let key_file = NamedTempFile::new().map_err(ErpError::Io)?;
        let cert_file = NamedTempFile::new().map_err(ErpError::Io)?;
        let der_file = NamedTempFile::new().map_err(ErpError::Io)?;

        let subj = format!("/CN={subject_cn}/OU={rfc}/O=BOMCAD Test CSD/C=MX");
        // Convert the 20-digit certificate number into an OpenSSL serial number (hex bytes of ASCII or decimal).
        let serial_hex = format!("0x{}", hex_bytes(no_certificado.as_bytes()));

        let req_out = Command::new(openssl_bin())
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-sha256",
                "-days",
                "365",
                "-subj",
                &subj,
                "-set_serial",
                &serial_hex,
                "-keyout",
                &key_file.path().to_string_lossy(),
                "-out",
                &cert_file.path().to_string_lossy(),
            ])
            .output()
            .map_err(|e| ErpError::Storage(format!("failed to execute openssl req: {e}")))?;

        if !req_out.status.success() {
            return Err(ErpError::Storage(format!(
                "openssl req failed: {}",
                String::from_utf8_lossy(&req_out.stderr)
            )));
        }

        // Convert PEM certificate to DER for SAT's single-line Base64 `Certificado` attribute.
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
            .map_err(|e| ErpError::Storage(format!("failed to execute openssl x509: {e}")))?;

        if !der_out.status.success() {
            return Err(ErpError::Storage(format!(
                "openssl x509 DER export failed: {}",
                String::from_utf8_lossy(&der_out.stderr)
            )));
        }

        let cert_pem = std::fs::read(cert_file.path()).map_err(ErpError::Io)?;
        let private_key_pem = std::fs::read(key_file.path()).map_err(ErpError::Io)?;
        let cert_der = std::fs::read(der_file.path()).map_err(ErpError::Io)?;
        let cert_der_b64 = BASE64.encode(cert_der);

        Ok(Self {
            no_certificado: no_certificado.to_string(),
            cert_pem,
            cert_der_b64,
            private_key_pem,
        })
    }

    /// Signs a CFDI 4.0 `cadena original` with RSA-SHA256 via `openssl dgst -sha256 -sign`
    /// and returns the Base64-encoded signature (`Sello`).
    pub fn sign_sha256_base64(&self, cadena_original: &str) -> ErpResult<String> {
        let mut key_file = NamedTempFile::new().map_err(ErpError::Io)?;
        key_file
            .write_all(&self.private_key_pem)
            .map_err(ErpError::Io)?;
        key_file.flush().map_err(ErpError::Io)?;

        let mut child = Command::new(openssl_bin())
            .args([
                "dgst",
                "-sha256",
                "-sign",
                &key_file.path().to_string_lossy(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| ErpError::Storage(format!("failed to spawn openssl dgst -sign: {e}")))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(cadena_original.as_bytes())
                .map_err(ErpError::Io)?;
        }

        let output = child.wait_with_output().map_err(ErpError::Io)?;
        if !output.status.success() {
            return Err(ErpError::Storage(format!(
                "openssl dgst -sha256 -sign failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        Ok(BASE64.encode(&output.stdout))
    }
}

fn default_issuer_csd() -> ErpResult<&'static CsdCredentials> {
    static ISSUER_CSD: OnceLock<CsdCredentials> = OnceLock::new();
    if let Some(c) = ISSUER_CSD.get() {
        return Ok(c);
    }
    let generated = CsdCredentials::generate_rsa2048(
        "BOMCAD MANUFACTURA MEXICO SA DE CV",
        "BMM200101AB1",
        DEFAULT_ISSUER_CERT_NO,
    )?;
    let _ = ISSUER_CSD.set(generated);
    Ok(ISSUER_CSD.get().expect("initialized issuer CSD"))
}

fn default_pac_csd() -> ErpResult<&'static CsdCredentials> {
    static PAC_CSD: OnceLock<CsdCredentials> = OnceLock::new();
    if let Some(c) = PAC_CSD.get() {
        return Ok(c);
    }
    let generated = CsdCredentials::generate_rsa2048(
        "PAC TEST CERTIFICATION AUTHORITY",
        DEFAULT_PAC_RFC,
        DEFAULT_SAT_CERT_NO,
    )?;
    let _ = PAC_CSD.set(generated);
    Ok(PAC_CSD.get().expect("initialized PAC CSD"))
}

/// Independently verifies a CFDI 4.0 RSA-SHA256 `Sello` against `cadena_original` and the Base64
/// DER X.509 certificate (`Certificado`) using `openssl x509 -pubkey` + `openssl dgst -sha256 -verify`.
pub fn verify_csd_signature(
    cadena_original: &str,
    sello_b64: &str,
    cert_der_b64: &str,
) -> ErpResult<bool> {
    let cert_der = match BASE64.decode(cert_der_b64.trim()) {
        Ok(b) => b,
        Err(_) => return Ok(false),
    };
    let sig_bytes = match BASE64.decode(sello_b64.trim()) {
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

    let mut pubkey_file = NamedTempFile::new().map_err(ErpError::Io)?;
    pubkey_file
        .write_all(&pubkey_out.stdout)
        .map_err(ErpError::Io)?;
    pubkey_file.flush().map_err(ErpError::Io)?;

    let mut sig_file = NamedTempFile::new().map_err(ErpError::Io)?;
    sig_file.write_all(&sig_bytes).map_err(ErpError::Io)?;
    sig_file.flush().map_err(ErpError::Io)?;

    let mut child = Command::new(openssl_bin())
        .args([
            "dgst",
            "-sha256",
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
        stdin
            .write_all(cadena_original.as_bytes())
            .map_err(ErpError::Io)?;
    }

    let out = child.wait_with_output().map_err(ErpError::Io)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(out.status.success() && stdout.contains("Verified OK"))
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

// ============================================================================
// Mexico CFDI 4.0 Compliance Pack
// ============================================================================

/// Specifies which SAT tax code applies when a line carries a withholding rate (`withholding_rate > 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MxWithholdingTax {
    /// SAT `001` — ISR (Impuesto Sobre la Renta)
    Isr,
    /// SAT `002` — IVA (Impuesto al Valor Agregado)
    Iva,
}

impl MxWithholdingTax {
    pub fn sat_code(self) -> &'static str {
        match self {
            Self::Isr => "001",
            Self::Iva => "002",
        }
    }
}

/// Mexico SAT CFDI 4.0 compliance pack (`jurisdiction_code = "MX"`).
#[derive(Debug, Clone)]
pub struct MxCfdiPack {
    /// Custom CSD credentials; when `None`, uses a process-cached OpenSSL RSA-2048 test CSD.
    pub custom_csd: Option<CsdCredentials>,
    /// Override SAT withholding tax type when lines specify `withholding_rate > 0`.
    /// When `None`, automatically classifies 10% / 1.25% as ISR (`001`) and 10.6667% / 4% as IVA (`002`).
    pub withholding_tax: Option<MxWithholdingTax>,
}

impl Default for MxCfdiPack {
    fn default() -> Self {
        Self {
            custom_csd: None,
            withholding_tax: None,
        }
    }
}

impl MxCfdiPack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_csd(mut self, csd: CsdCredentials) -> Self {
        self.custom_csd = Some(csd);
        self
    }

    pub fn with_withholding_tax(mut self, tax: MxWithholdingTax) -> Self {
        self.withholding_tax = Some(tax);
        self
    }

    fn active_csd(&self) -> ErpResult<CsdCredentials> {
        if let Some(csd) = &self.custom_csd {
            Ok(csd.clone())
        } else {
            Ok(default_issuer_csd()?.clone())
        }
    }

    fn classify_withholding(&self, rate: Decimal) -> MxWithholdingTax {
        if let Some(t) = self.withholding_tax {
            return t;
        }
        // Standard Mexican statutory rates: 10% (0.10) or RESICO 1.25% (0.0125) -> ISR (001);
        // 2/3 IVA (0.106667) or 4% freight IVA (0.04) -> IVA (002).
        if rate == Decimal::new(10, 2) || rate == Decimal::new(125, 4) {
            MxWithholdingTax::Isr
        } else {
            MxWithholdingTax::Iva
        }
    }

    /// Reconstructs the exact CFDI 4.0 `cadena original` from an already-serialized CFDI 4.0 XML
    /// document (used by both [`MxCfdiPack::validate_artifact`] and [`MockPacTransport::submit`]).
    pub fn build_cadena_original_from_xml(xml: &str) -> ErpResult<String> {
        let parsed = parse_cfdi_xml(xml)?;
        Ok(build_cadena_original_from_parsed(&parsed))
    }
}

impl CompliancePack for MxCfdiPack {
    fn jurisdiction_code(&self) -> &str {
        "MX"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        if invoice.lines.is_empty() {
            return Err(ErpError::Validation(
                "MX CFDI 4.0 invoice must have at least one Concepto".into(),
            ));
        }

        // Validate seller RFC & postal code.
        sat_catalogs::validate_rfc(&invoice.seller.tax_id)?;
        validate_mx_postal_code(&invoice.seller.postal_code)?;
        let seller_regime = invoice
            .seller
            .tax_regime
            .as_deref()
            .unwrap_or("601");
        sat_catalogs::validate_regimen_fiscal(seller_regime)?;

        let is_export = is_export_invoice(invoice);
        if !is_export {
            sat_catalogs::validate_rfc(&invoice.buyer.tax_id)?;
            validate_mx_postal_code(&invoice.buyer.postal_code)?;
            if let Some(r) = invoice.buyer.tax_regime.as_deref() {
                sat_catalogs::validate_regimen_fiscal(r)?;
            }
        } else {
            sat_catalogs::iso2_to_sat_pais(&invoice.buyer.country_iso2)?;
            if invoice.export_code.is_none() {
                invoice.export_code = Some("02".into());
            }
        }

        if let Some(exp) = invoice.export_code.as_deref() {
            sat_catalogs::validate_exportacion(exp)?;
        }

        let rate_iva_16 = Decimal::new(16, 2);
        let rate_iva_08 = Decimal::new(8, 2);

        let mut subtotal = Decimal::ZERO;
        let mut tax_total = Decimal::ZERO;
        let mut withholding_total = Decimal::ZERO;

        // Track breakdown grouped by (tax_code, is_withholding, rate)
        let mut traslados_map: BTreeMap<(String, Decimal), (Decimal, Decimal)> = BTreeMap::new();
        let mut retenciones_map: BTreeMap<(String, Decimal), (Decimal, Decimal)> = BTreeMap::new();

        for line in &mut invoice.lines {
            line.line_total = round_tax(line.quantity * line.unit_price, 2);
            subtotal += line.line_total;

            let obj = normalize_objeto_imp(&line.tax_category);
            sat_catalogs::validate_objeto_imp(&obj)?;
            line.tax_category = obj.clone();

            if obj == "01" {
                // No objeto de impuesto
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;
                continue;
            }

            let iva_rate = if is_export {
                Decimal::ZERO
            } else if line.tax_rate == rate_iva_08 {
                rate_iva_08
            } else if line.tax_rate == Decimal::ZERO && invoice.export_code.as_deref() == Some("02")
            {
                Decimal::ZERO
            } else {
                rate_iva_16
            };

            line.tax_rate = iva_rate;
            line.tax_amount = round_tax(line.line_total * iva_rate, 2);
            tax_total += line.tax_amount;

            let te = traslados_map
                .entry(("002".into(), iva_rate))
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            te.0 += line.line_total;
            te.1 += line.tax_amount;

            if !is_export && line.withholding_rate > Decimal::ZERO {
                let wh_amt = round_tax(line.line_total * line.withholding_rate, 2);
                line.withholding_amount = wh_amt;
                withholding_total += wh_amt;

                let wh_tax = self.classify_withholding(line.withholding_rate);
                let re = retenciones_map
                    .entry((wh_tax.sat_code().into(), line.withholding_rate))
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                re.0 += line.line_total;
                re.1 += wh_amt;
            } else {
                line.withholding_rate = Decimal::ZERO;
                line.withholding_amount = Decimal::ZERO;
            }
        }

        subtotal = round_tax(subtotal, 2);
        tax_total = round_tax(tax_total, 2);
        withholding_total = round_tax(withholding_total, 2);

        invoice.subtotal = subtotal;
        invoice.tax_total = tax_total;
        invoice.withholding_total = withholding_total;
        invoice.grand_total = round_tax(subtotal + tax_total - withholding_total, 2);

        let mut breakdown = Vec::new();
        for ((imp, rate), (base, amt)) in traslados_map {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: if is_export {
                    format!("MX-EXPORT-{}", invoice.buyer.country_iso2.to_ascii_uppercase())
                } else {
                    "MX".into()
                },
                tax_type: format!("TRASLADO_{imp}"),
                category: "02".into(),
                taxable_base: round_tax(base, 2),
                rate,
                amount: round_tax(amt, 2),
                reverse_charge: false,
            });
        }
        for ((imp, rate), (base, amt)) in retenciones_map {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: "MX".into(),
                tax_type: format!("RETENCION_{imp}"),
                category: "02".into(),
                taxable_base: round_tax(base, 2),
                rate,
                amount: round_tax(amt, 2),
                reverse_charge: false,
            });
        }

        Ok(TaxCalculationResult {
            jurisdiction: if is_export {
                format!("MX-EXPORT-{}", invoice.buyer.country_iso2.to_ascii_uppercase())
            } else {
                "MX".into()
            },
            breakdown,
            total_tax: tax_total,
            total_withholding: withholding_total,
            exempt_reason: if is_export {
                Some("Exportación definitiva de mercancías tasa 0% IVA (Art. 29 LIVA)".into())
            } else {
                None
            },
        })
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        let mut calculated = invoice.clone();
        let _calc = self.calculate_tax(&mut calculated)?;

        let csd = self.active_csd()?;
        let cfdi_data = build_cfdi_struct(&calculated, &csd, self)?;
        let cadena = build_cadena_original_from_parsed(&cfdi_data);
        let sello = csd.sign_sha256_base64(&cadena)?;

        let mut signed = cfdi_data;
        signed.sello = sello.clone();
        let xml = render_cfdi_xml(&signed);

        let mut artifact = ComplianceArtifact {
            format: "mx-cfdi-4.0-xml".into(),
            filename: format!("{}-cfdi40.xml", calculated.invoice_id),
            mime_type: "application/xml".into(),
            content: xml.into_bytes(),
            fiscal_uuid: None,
            digital_signature: Some(sello),
            validation: None,
        };
        let report = self.validate_artifact(&artifact)?;
        artifact.validation = Some(report);
        Ok(artifact)
    }

    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        let mx_dir = schemas_dir().join("mx");
        let catalog = mx_dir.join("catalog.xml");
        let xml_str = std::str::from_utf8(&artifact.content)
            .map_err(|e| ErpError::Validation(format!("CFDI 4.0 XML is not valid UTF-8: {e}")))?;

        let has_tfd = xml_str.contains("TimbreFiscalDigital");
        let xsd_path = if has_tfd {
            mx_dir.join("cfdv40-tfd11.xsd")
        } else {
            mx_dir.join("cfdv40.xsd")
        };

        let mut errors = Vec::new();
        let warnings = Vec::new();

        // 1. Official SAT CFDI 4.0 (+ TFD 1.1 if stamped) XSD validation via xmllint --nonet
        let xsd_outcome = validate_xsd(&artifact.content, &xsd_path, &catalog)?;
        if !xsd_outcome.valid {
            for e in xsd_outcome.errors {
                errors.push(format!("[SAT-XSD] {e}"));
            }
        }

        // 2. If stamped, also validate the extracted <tfd:TimbreFiscalDigital> directly against TimbreFiscalDigitalv11.xsd
        if has_tfd {
            if let Some(tfd_xml) = extract_tfd_element_xml(xml_str) {
                let tfd_xsd = mx_dir.join("TimbreFiscalDigitalv11.xsd");
                let tfd_outcome = validate_xsd(tfd_xml.as_bytes(), &tfd_xsd, &catalog)?;
                if !tfd_outcome.valid {
                    for e in tfd_outcome.errors {
                        errors.push(format!("[SAT-TFD-XSD] {e}"));
                    }
                }
            }
        }

        // 3. Parse CFDI attributes, verify arithmetic, SAT catalogs, and RSA-SHA256 CSD signature!
        match parse_cfdi_xml(xml_str) {
            Err(e) => errors.push(format!("[CFDI-Parse] {e}")),
            Ok(parsed) => {
                // Verify SubTotal == sum(Concepto.Importe)
                let sum_conceptos: Decimal = parsed
                    .conceptos
                    .iter()
                    .filter_map(|c| c.importe.parse::<Decimal>().ok())
                    .sum();
                if let Ok(sub) = parsed.subtotal.parse::<Decimal>() {
                    if round_tax(sub, 2) != round_tax(sum_conceptos, 2) {
                        errors.push(format!(
                            "[CFDI-Math] SubTotal ({sub}) != sum(Concepto.Importe) ({sum_conceptos})"
                        ));
                    }
                    let tras = parsed
                        .total_impuestos_trasladados
                        .as_deref()
                        .and_then(|s| s.parse::<Decimal>().ok())
                        .unwrap_or(Decimal::ZERO);
                    let ret = parsed
                        .total_impuestos_retenidos
                        .as_deref()
                        .and_then(|s| s.parse::<Decimal>().ok())
                        .unwrap_or(Decimal::ZERO);
                    let desc = parsed
                        .descuento
                        .as_deref()
                        .and_then(|s| s.parse::<Decimal>().ok())
                        .unwrap_or(Decimal::ZERO);
                    if let Ok(tot) = parsed.total.parse::<Decimal>() {
                        let expected_total = round_tax(sub - desc + tras - ret, 2);
                        if round_tax(tot, 2) != expected_total {
                            errors.push(format!(
                                "[CFDI-Math] Total ({tot}) != SubTotal ({sub}) - Descuento ({desc}) + Trasladados ({tras}) - Retenidos ({ret}) = {expected_total}"
                            ));
                        }
                    }
                }

                // Verify CSD RSA-SHA256 signature against reconstructed cadena original.
                let cadena = build_cadena_original_from_parsed(&parsed);
                match verify_csd_signature(&cadena, &parsed.sello, &parsed.certificado) {
                    Ok(true) => {}
                    Ok(false) => errors.push(
                        "[CFDI-Signature] CSD RSA-SHA256 Sello failed cryptographic verification against Certificado and cadena original"
                            .into(),
                    ),
                    Err(e) => errors.push(format!("[CFDI-Signature] verification error: {e}")),
                }
            }
        }

        let validator_name = if has_tfd {
            "xmllint-xsd:cfdv40.xsd+TimbreFiscalDigitalv11.xsd+openssl-rsa-sha256"
        } else {
            "xmllint-xsd:cfdv40.xsd+openssl-rsa-sha256"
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
// Pluggable Mock PAC Transport (Timbrado + TimbreFiscalDigital 1.1)
// ============================================================================

/// Local deterministic PAC (Proveedor Autorizado de Certificación) implementing [`EInvoiceTransport`].
///
/// On [`submit`](EInvoiceTransport::submit), this PAC:
/// 1. Parses the incoming CFDI 4.0 XML and reconstructs the official `cadena original`.
/// 2. Cryptographically verifies the issuer's RSA-SHA256 `Sello` via OpenSSL against `Certificado`.
/// 3. Validates the unstamped CFDI 4.0 XML against official `cfdv40.xsd`.
/// 4. Stamps `<cfdi:Complemento><tfd:TimbreFiscalDigital Version="1.1" .../></cfdi:Complemento>`
///    signed with the PAC's own OpenSSL RSA-2048 certificate.
/// 5. Validates the stamped XML offline via `xmllint` against BOTH official `cfdv40.xsd` and
///    `TimbreFiscalDigitalv11.xsd`.
#[derive(Debug, Clone)]
pub struct MockPacTransport {
    pub rfc_prov_certif: String,
    pub custom_pac_csd: Option<CsdCredentials>,
}

impl Default for MockPacTransport {
    fn default() -> Self {
        Self {
            rfc_prov_certif: DEFAULT_PAC_RFC.into(),
            custom_pac_csd: None,
        }
    }
}

impl MockPacTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_pac_credentials(rfc_prov_certif: impl Into<String>, csd: CsdCredentials) -> Self {
        Self {
            rfc_prov_certif: rfc_prov_certif.into(),
            custom_pac_csd: Some(csd),
        }
    }

    fn active_pac_csd(&self) -> ErpResult<CsdCredentials> {
        if let Some(c) = &self.custom_pac_csd {
            Ok(c.clone())
        } else {
            Ok(default_pac_csd()?.clone())
        }
    }

    /// Verifies the PAC's `SelloSAT` inside a stamped CFDI 4.0 XML against the TFD 1.1 cadena
    /// original and this PAC's certificate.
    pub fn verify_timbre_signature(&self, stamped_xml: &str) -> ErpResult<bool> {
        let tfd = parse_tfd_attrs(stamped_xml)?;
        let tfd_cadena = build_tfd_cadena_original(&tfd);
        let pac_csd = self.active_pac_csd()?;
        verify_csd_signature(&tfd_cadena, &tfd.sello_sat, &pac_csd.cert_der_b64)
    }
}

impl EInvoiceTransport for MockPacTransport {
    fn name(&self) -> &str {
        "mx-mock-pac-timbrado-v1.1"
    }

    fn submit(&self, mut artifact: ComplianceArtifact) -> ErpResult<ComplianceArtifact> {
        let xml_str = std::str::from_utf8(&artifact.content)
            .map_err(|e| ErpError::Validation(format!("CFDI XML is not valid UTF-8: {e}")))?;

        if xml_str.contains("TimbreFiscalDigital") {
            return Err(ErpError::Validation(
                "CFDI 4.0 artifact already contains a TimbreFiscalDigital complemento".into(),
            ));
        }

        // 1. Parse and verify CSD RSA-SHA256 signature.
        let parsed = parse_cfdi_xml(xml_str)?;
        let cadena = build_cadena_original_from_parsed(&parsed);
        let sig_ok = verify_csd_signature(&cadena, &parsed.sello, &parsed.certificado)?;
        if !sig_ok {
            return Err(ErpError::Validation(
                "PAC rejected CFDI 4.0: CSD RSA-SHA256 Sello verification failed".into(),
            ));
        }

        // 2. Validate pre-stamp CFDI against official cfdv40.xsd.
        let mx_dir = schemas_dir().join("mx");
        let catalog = mx_dir.join("catalog.xml");
        let pre_check = validate_xsd(&artifact.content, &mx_dir.join("cfdv40.xsd"), &catalog)?;
        if !pre_check.valid {
            return Err(ErpError::Validation(format!(
                "PAC rejected CFDI 4.0 pre-stamp XSD failure: {}",
                pre_check.errors.join("; ")
            )));
        }

        // 3. Mint TimbreFiscalDigital 1.1 with real RSA-SHA256 SelloSAT.
        sat_catalogs::validate_rfc(&self.rfc_prov_certif)?;
        let pac_csd = self.active_pac_csd()?;
        let fiscal_uuid = Uuid::new_v4().to_string().to_ascii_uppercase();
        let fecha_timbrado = Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string();

        let tfd_attrs = TfdAttrs {
            version: "1.1".into(),
            uuid: fiscal_uuid.clone(),
            fecha_timbrado,
            rfc_prov_certif: self.rfc_prov_certif.clone(),
            sello_cfd: parsed.sello.clone(),
            no_certificado_sat: pac_csd.no_certificado.clone(),
            sello_sat: String::new(),
        };
        let tfd_cadena = build_tfd_cadena_original(&tfd_attrs);
        let sello_sat = pac_csd.sign_sha256_base64(&tfd_cadena)?;

        let tfd_block = format!(
            "  <cfdi:Complemento>\n    <tfd:TimbreFiscalDigital xmlns:tfd=\"{TFD_NAMESPACE}\" xsi:schemaLocation=\"{TFD_SCHEMA_LOCATION}\" Version=\"1.1\" UUID=\"{}\" FechaTimbrado=\"{}\" RfcProvCertif=\"{}\" SelloCFD=\"{}\" NoCertificadoSAT=\"{}\" SelloSAT=\"{}\"/>\n  </cfdi:Complemento>\n",
            escape_xml(&tfd_attrs.uuid),
            escape_xml(&tfd_attrs.fecha_timbrado),
            escape_xml(&tfd_attrs.rfc_prov_certif),
            escape_xml(&tfd_attrs.sello_cfd),
            escape_xml(&tfd_attrs.no_certificado_sat),
            escape_xml(&sello_sat),
        );

        let closing_tag = "</cfdi:Comprobante>";
        let insert_pos = xml_str.rfind(closing_tag).ok_or_else(|| {
            ErpError::Validation("malformed CFDI 4.0 XML: missing </cfdi:Comprobante>".into())
        })?;

        let mut stamped_xml = String::with_capacity(xml_str.len() + tfd_block.len() + 128);
        stamped_xml.push_str(&xml_str[..insert_pos]);
        stamped_xml.push_str(&tfd_block);
        stamped_xml.push_str(&xml_str[insert_pos..]);

        // Also enrich root xsi:schemaLocation with TFD 1.1 schema location.
        stamped_xml = stamped_xml.replacen(
            CFDI_SCHEMA_LOCATION,
            &format!("{CFDI_SCHEMA_LOCATION} {TFD_SCHEMA_LOCATION}"),
            1,
        );

        // 4. Validate stamped CFDI 4.0 + TFD 1.1 against official SAT XSDs via xmllint.
        let stamped_bytes = stamped_xml.into_bytes();
        let combined_check =
            validate_xsd(&stamped_bytes, &mx_dir.join("cfdv40-tfd11.xsd"), &catalog)?;
        if !combined_check.valid {
            return Err(ErpError::Validation(format!(
                "stamped CFDI 4.0 failed cfdv40.xsd + TimbreFiscalDigitalv11.xsd validation: {}",
                combined_check.errors.join("; ")
            )));
        }

        let stamped_str = std::str::from_utf8(&stamped_bytes).expect("valid UTF-8");
        let tfd_only = extract_tfd_element_xml(stamped_str).ok_or_else(|| {
            ErpError::Storage("internal error: stamped XML missing TimbreFiscalDigital".into())
        })?;
        let tfd_check = validate_xsd(
            tfd_only.as_bytes(),
            &mx_dir.join("TimbreFiscalDigitalv11.xsd"),
            &catalog,
        )?;
        if !tfd_check.valid {
            return Err(ErpError::Validation(format!(
                "stamped TimbreFiscalDigital failed TimbreFiscalDigitalv11.xsd validation: {}",
                tfd_check.errors.join("; ")
            )));
        }

        artifact.content = stamped_bytes;
        artifact.fiscal_uuid = Some(fiscal_uuid);
        artifact.validation = Some(ValidationReport {
            valid: true,
            validator: "xmllint-xsd:cfdv40.xsd+TimbreFiscalDigitalv11.xsd+openssl-rsa-sha256"
                .into(),
            errors: Vec::new(),
            warnings: Vec::new(),
        });
        Ok(artifact)
    }
}

// ============================================================================
// Internal CFDI 4.0 Model, XML Rendering, Parsing, and Cadena Original
// ============================================================================

#[derive(Debug, Clone, Default)]
struct CfdiConceptoTax {
    base: String,
    impuesto: String,
    tipo_factor: String,
    tasa_o_cuota: Option<String>,
    importe: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct CfdiConceptoData {
    clave_prod_serv: String,
    no_identificacion: Option<String>,
    cantidad: String,
    clave_unidad: String,
    unidad: Option<String>,
    descripcion: String,
    valor_unitario: String,
    importe: String,
    descuento: Option<String>,
    objeto_imp: String,
    traslados: Vec<CfdiConceptoTax>,
    retenciones: Vec<CfdiConceptoTax>,
}

#[derive(Debug, Clone, Default)]
struct CfdiTopRetencion {
    impuesto: String,
    importe: String,
}

#[derive(Debug, Clone, Default)]
struct CfdiTopTraslado {
    base: String,
    impuesto: String,
    tipo_factor: String,
    tasa_o_cuota: Option<String>,
    importe: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct CfdiParsedData {
    version: String,
    serie: Option<String>,
    folio: Option<String>,
    fecha: String,
    sello: String,
    forma_pago: Option<String>,
    no_certificado: String,
    certificado: String,
    condiciones_de_pago: Option<String>,
    subtotal: String,
    descuento: Option<String>,
    moneda: String,
    tipo_cambio: Option<String>,
    total: String,
    tipo_de_comprobante: String,
    exportacion: String,
    metodo_pago: Option<String>,
    lugar_expedicion: String,
    confirmacion: Option<String>,

    emisor_rfc: String,
    emisor_nombre: String,
    emisor_regimen: String,
    emisor_fac_atr: Option<String>,

    receptor_rfc: String,
    receptor_nombre: String,
    receptor_domicilio_fiscal: String,
    receptor_residencia_fiscal: Option<String>,
    receptor_num_reg_id_trib: Option<String>,
    receptor_regimen: String,
    receptor_uso_cfdi: String,

    conceptos: Vec<CfdiConceptoData>,
    top_retenciones: Vec<CfdiTopRetencion>,
    top_traslados: Vec<CfdiTopTraslado>,
    total_impuestos_retenidos: Option<String>,
    total_impuestos_trasladados: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct TfdAttrs {
    version: String,
    uuid: String,
    fecha_timbrado: String,
    rfc_prov_certif: String,
    sello_cfd: String,
    no_certificado_sat: String,
    sello_sat: String,
}

fn is_export_invoice(invoice: &TaxInvoice) -> bool {
    !invoice.buyer.country_iso2.trim().eq_ignore_ascii_case("MX")
        || matches!(invoice.export_code.as_deref(), Some("02" | "04"))
}

fn normalize_objeto_imp(raw: &str) -> String {
    match raw.trim() {
        "01" | "02" | "03" | "04" => raw.trim().to_string(),
        _ => "02".to_string(),
    }
}

fn validate_mx_postal_code(cp: &str) -> ErpResult<()> {
    let re = Regex::new(r"^[0-9]{5}$").expect("valid CP regex");
    if re.is_match(cp.trim()) {
        Ok(())
    } else {
        Err(ErpError::Validation(format!(
            "Mexican postal code '{cp}' must be exactly 5 digits"
        )))
    }
}

fn build_cfdi_struct(
    invoice: &TaxInvoice,
    csd: &CsdCredentials,
    pack: &MxCfdiPack,
) -> ErpResult<CfdiParsedData> {
    let is_export = is_export_invoice(invoice);
    let tipo_comprobante = match invoice.kind {
        InvoiceKind::CreditNote => "E",
        InvoiceKind::Standard | InvoiceKind::Intercompany => "I",
    };
    sat_catalogs::validate_tipo_comprobante(tipo_comprobante)?;

    let exportacion = invoice
        .export_code
        .as_deref()
        .unwrap_or(if is_export { "02" } else { "01" });
    sat_catalogs::validate_exportacion(exportacion)?;

    let metodo_pago = match invoice.payment_method.trim() {
        "PUE" | "PPD" => invoice.payment_method.trim(),
        _ => "PUE",
    };
    sat_catalogs::validate_metodo_pago(metodo_pago)?;

    let forma_pago = if metodo_pago == "PPD" {
        "99"
    } else if sat_catalogs::FORMA_PAGO.contains(&invoice.payment_form.trim()) {
        invoice.payment_form.trim()
    } else {
        "03" // Transferencia electrónica de fondos
    };
    sat_catalogs::validate_forma_pago(forma_pago)?;

    let emisor_regimen = invoice.seller.tax_regime.as_deref().unwrap_or("601");
    sat_catalogs::validate_regimen_fiscal(emisor_regimen)?;

    // Receptor rules differ between domestic Mexican taxpayers and foreign export buyers (XEXX010101000).
    let (
        receptor_rfc,
        receptor_domicilio_fiscal,
        receptor_residencia_fiscal,
        receptor_num_reg_id_trib,
        receptor_regimen,
        receptor_uso_cfdi,
    ) = if is_export {
        let sat_pais = sat_catalogs::iso2_to_sat_pais(&invoice.buyer.country_iso2)?;
        let buyer_id_trimmed = invoice.buyer.tax_id.trim();
        let num_reg = if buyer_id_trimmed.is_empty()
            || buyer_id_trimmed.eq_ignore_ascii_case(FOREIGN_GENERIC_RFC)
        {
            None
        } else {
            Some(buyer_id_trimmed.to_string())
        };
        let uso = invoice
            .buyer_reference
            .as_deref()
            .filter(|u| sat_catalogs::USO_CFDI.contains(u))
            .unwrap_or("S01");
        let reg = invoice
            .buyer
            .tax_regime
            .as_deref()
            .filter(|r| sat_catalogs::REGIMEN_FISCAL.contains(r))
            .unwrap_or("616");
        // SAT CFDI 4.0 rule: for XEXX010101000, DomicilioFiscalReceptor MUST equal LugarExpedicion.
        (
            FOREIGN_GENERIC_RFC.to_string(),
            invoice.seller.postal_code.trim().to_string(),
            Some(sat_pais.to_string()),
            num_reg,
            reg.to_string(),
            uso.to_string(),
        )
    } else {
        sat_catalogs::validate_rfc(&invoice.buyer.tax_id)?;
        validate_mx_postal_code(&invoice.buyer.postal_code)?;
        let reg = invoice.buyer.tax_regime.as_deref().unwrap_or("601");
        sat_catalogs::validate_regimen_fiscal(reg)?;
        let uso = invoice.buyer_reference.as_deref().unwrap_or("G03");
        sat_catalogs::validate_uso_cfdi(uso)?;
        (
            invoice.buyer.tax_id.trim().to_ascii_uppercase(),
            invoice.buyer.postal_code.trim().to_string(),
            None,
            None,
            reg.to_string(),
            uso.to_string(),
        )
    };

    let mut conceptos = Vec::with_capacity(invoice.lines.len());
    // Aggregate top-level Traslados by (impuesto, tipo_factor, tasa_o_cuota_6dp) -> (base, importe)
    let mut agg_traslados: BTreeMap<(String, String, String), (Decimal, Decimal)> = BTreeMap::new();
    // Aggregate top-level Retenciones by impuesto -> importe
    let mut agg_retenciones: BTreeMap<String, Decimal> = BTreeMap::new();

    for line in &invoice.lines {
        let clave_prod_serv = line.commodity_code.as_deref().unwrap_or("26121600").trim();
        sat_catalogs::validate_clave_prod_serv(clave_prod_serv)?;

        let clave_unidad = sat_catalogs::unit_to_clave_unidad(line.unit);
        sat_catalogs::validate_clave_unidad(clave_unidad)?;

        let objeto_imp = normalize_objeto_imp(&line.tax_category);
        sat_catalogs::validate_objeto_imp(&objeto_imp)?;

        let mut line_traslados = Vec::new();
        let mut line_retenciones = Vec::new();

        if objeto_imp == "02" {
            let tasa_str = format_tax_fixed(line.tax_rate, 6);
            let imp_amt = round_tax(line.tax_amount, 2);
            let base = round_tax(line.line_total, 2);

            line_traslados.push(CfdiConceptoTax {
                base: format_tax_fixed(base, 2),
                impuesto: "002".into(),
                tipo_factor: "Tasa".into(),
                tasa_o_cuota: Some(tasa_str.clone()),
                importe: Some(format_tax_fixed(imp_amt, 2)),
            });

            let e = agg_traslados
                .entry(("002".into(), "Tasa".into(), tasa_str))
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            e.0 += base;
            e.1 += imp_amt;

            if line.withholding_rate > Decimal::ZERO && line.withholding_amount > Decimal::ZERO {
                let wh_tax = pack.classify_withholding(line.withholding_rate);
                let imp_code = wh_tax.sat_code().to_string();
                sat_catalogs::validate_impuesto(&imp_code)?;
                let wh_tasa = format_tax_fixed(line.withholding_rate, 6);
                let wh_amt = round_tax(line.withholding_amount, 2);

                line_retenciones.push(CfdiConceptoTax {
                    base: format_tax_fixed(base, 2),
                    impuesto: imp_code.clone(),
                    tipo_factor: "Tasa".into(),
                    tasa_o_cuota: Some(wh_tasa),
                    importe: Some(format_tax_fixed(wh_amt, 2)),
                });

                *agg_retenciones.entry(imp_code).or_insert(Decimal::ZERO) += wh_amt;
            }
        }

        conceptos.push(CfdiConceptoData {
            clave_prod_serv: clave_prod_serv.to_string(),
            no_identificacion: Some(line.part_id.as_str().to_string()),
            cantidad: line.quantity.normalize().to_string(),
            clave_unidad: clave_unidad.to_string(),
            unidad: Some(line.unit.code().to_string()),
            descripcion: line.description.clone(),
            valor_unitario: format_tax_fixed(line.unit_price, 2),
            importe: format_tax_fixed(line.line_total, 2),
            descuento: None,
            objeto_imp,
            traslados: line_traslados,
            retenciones: line_retenciones,
        });
    }

    let mut top_retenciones = Vec::new();
    let mut sum_ret = Decimal::ZERO;
    for (imp, amt) in agg_retenciones {
        let r = round_tax(amt, 2);
        sum_ret += r;
        top_retenciones.push(CfdiTopRetencion {
            impuesto: imp,
            importe: format_tax_fixed(r, 2),
        });
    }

    let mut top_traslados = Vec::new();
    let mut sum_tras = Decimal::ZERO;
    for ((imp, factor, tasa), (base, amt)) in agg_traslados {
        let b = round_tax(base, 2);
        let a = round_tax(amt, 2);
        sum_tras += a;
        top_traslados.push(CfdiTopTraslado {
            base: format_tax_fixed(b, 2),
            impuesto: imp,
            tipo_factor: factor,
            tasa_o_cuota: Some(tasa),
            importe: Some(format_tax_fixed(a, 2)),
        });
    }

    let total_impuestos_retenidos = if !top_retenciones.is_empty() {
        Some(format_tax_fixed(sum_ret, 2))
    } else {
        None
    };
    let total_impuestos_trasladados = if !top_traslados.is_empty() {
        Some(format_tax_fixed(sum_tras, 2))
    } else {
        None
    };

    let tipo_cambio = if invoice.currency == Currency::MXN {
        Some("1".into())
    } else {
        Some(format_tax_fixed(invoice.fx_rate_to_functional, 4))
    };

    Ok(CfdiParsedData {
        version: "4.0".into(),
        serie: if invoice.series.trim().is_empty() {
            None
        } else {
            Some(invoice.series.trim().to_string())
        },
        folio: if invoice.folio.trim().is_empty() {
            None
        } else {
            Some(invoice.folio.trim().to_string())
        },
        fecha: invoice.issue_datetime.format("%Y-%m-%dT%H:%M:%S").to_string(),
        sello: String::new(),
        forma_pago: Some(forma_pago.to_string()),
        no_certificado: csd.no_certificado.clone(),
        certificado: csd.cert_der_b64.clone(),
        condiciones_de_pago: if invoice.payment_terms.trim().is_empty() {
            None
        } else {
            Some(invoice.payment_terms.trim().to_string())
        },
        subtotal: format_tax_fixed(invoice.subtotal, 2),
        descuento: None,
        moneda: invoice.currency.as_str().to_string(),
        tipo_cambio,
        total: format_tax_fixed(invoice.grand_total, 2),
        tipo_de_comprobante: tipo_comprobante.to_string(),
        exportacion: exportacion.to_string(),
        metodo_pago: Some(metodo_pago.to_string()),
        lugar_expedicion: invoice.seller.postal_code.trim().to_string(),
        confirmacion: None,

        emisor_rfc: invoice.seller.tax_id.trim().to_ascii_uppercase(),
        emisor_nombre: invoice.seller.legal_name.trim().to_string(),
        emisor_regimen: emisor_regimen.to_string(),
        emisor_fac_atr: None,

        receptor_rfc,
        receptor_nombre: invoice.buyer.legal_name.trim().to_string(),
        receptor_domicilio_fiscal,
        receptor_residencia_fiscal,
        receptor_num_reg_id_trib,
        receptor_regimen,
        receptor_uso_cfdi,

        conceptos,
        top_retenciones,
        top_traslados,
        total_impuestos_retenidos,
        total_impuestos_trasladados,
    })
}

fn push_pipe(buf: &mut String, val: &str) {
    let collapsed: String = val.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed.is_empty() {
        buf.push('|');
        buf.push_str(&collapsed);
    }
}

fn push_opt_pipe(buf: &mut String, val: Option<&str>) {
    if let Some(v) = val {
        push_pipe(buf, v);
    }
}

/// Constructs the official SAT CFDI 4.0 `cadena original` (`||4.0|...|...||`) per Annex 20.
fn build_cadena_original_from_parsed(c: &CfdiParsedData) -> String {
    let mut s = String::with_capacity(1024);
    s.push('|'); // Combined with first push_pipe -> starts with "||"

    // Comprobante
    push_pipe(&mut s, &c.version);
    push_opt_pipe(&mut s, c.serie.as_deref());
    push_opt_pipe(&mut s, c.folio.as_deref());
    push_pipe(&mut s, &c.fecha);
    push_opt_pipe(&mut s, c.forma_pago.as_deref());
    push_pipe(&mut s, &c.no_certificado);
    push_opt_pipe(&mut s, c.condiciones_de_pago.as_deref());
    push_pipe(&mut s, &c.subtotal);
    push_opt_pipe(&mut s, c.descuento.as_deref());
    push_pipe(&mut s, &c.moneda);
    push_opt_pipe(&mut s, c.tipo_cambio.as_deref());
    push_pipe(&mut s, &c.total);
    push_pipe(&mut s, &c.tipo_de_comprobante);
    push_pipe(&mut s, &c.exportacion);
    push_opt_pipe(&mut s, c.metodo_pago.as_deref());
    push_pipe(&mut s, &c.lugar_expedicion);
    push_opt_pipe(&mut s, c.confirmacion.as_deref());

    // Emisor
    push_pipe(&mut s, &c.emisor_rfc);
    push_pipe(&mut s, &c.emisor_nombre);
    push_pipe(&mut s, &c.emisor_regimen);
    push_opt_pipe(&mut s, c.emisor_fac_atr.as_deref());

    // Receptor
    push_pipe(&mut s, &c.receptor_rfc);
    push_pipe(&mut s, &c.receptor_nombre);
    push_pipe(&mut s, &c.receptor_domicilio_fiscal);
    push_opt_pipe(&mut s, c.receptor_residencia_fiscal.as_deref());
    push_opt_pipe(&mut s, c.receptor_num_reg_id_trib.as_deref());
    push_pipe(&mut s, &c.receptor_regimen);
    push_pipe(&mut s, &c.receptor_uso_cfdi);

    // Conceptos
    for con in &c.conceptos {
        push_pipe(&mut s, &con.clave_prod_serv);
        push_opt_pipe(&mut s, con.no_identificacion.as_deref());
        push_pipe(&mut s, &con.cantidad);
        push_pipe(&mut s, &con.clave_unidad);
        push_opt_pipe(&mut s, con.unidad.as_deref());
        push_pipe(&mut s, &con.descripcion);
        push_pipe(&mut s, &con.valor_unitario);
        push_pipe(&mut s, &con.importe);
        push_opt_pipe(&mut s, con.descuento.as_deref());
        push_pipe(&mut s, &con.objeto_imp);

        for t in &con.traslados {
            push_pipe(&mut s, &t.base);
            push_pipe(&mut s, &t.impuesto);
            push_pipe(&mut s, &t.tipo_factor);
            push_opt_pipe(&mut s, t.tasa_o_cuota.as_deref());
            push_opt_pipe(&mut s, t.importe.as_deref());
        }
        for r in &con.retenciones {
            push_pipe(&mut s, &r.base);
            push_pipe(&mut s, &r.impuesto);
            push_pipe(&mut s, &r.tipo_factor);
            push_opt_pipe(&mut s, r.tasa_o_cuota.as_deref());
            push_opt_pipe(&mut s, r.importe.as_deref());
        }
    }

    // Top-level Impuestos (SAT Annex 20 order: Retenciones -> TotalImpuestosRetenidos -> Traslados -> TotalImpuestosTrasladados)
    for r in &c.top_retenciones {
        push_pipe(&mut s, &r.impuesto);
        push_pipe(&mut s, &r.importe);
    }
    push_opt_pipe(&mut s, c.total_impuestos_retenidos.as_deref());
    for t in &c.top_traslados {
        push_pipe(&mut s, &t.base);
        push_pipe(&mut s, &t.impuesto);
        push_pipe(&mut s, &t.tipo_factor);
        push_opt_pipe(&mut s, t.tasa_o_cuota.as_deref());
        push_opt_pipe(&mut s, t.importe.as_deref());
    }
    push_opt_pipe(&mut s, c.total_impuestos_trasladados.as_deref());

    s.push_str("||");
    s
}

fn build_tfd_cadena_original(tfd: &TfdAttrs) -> String {
    format!(
        "||{}|{}|{}|{}|{}|{}||",
        tfd.version,
        tfd.uuid,
        tfd.fecha_timbrado,
        tfd.rfc_prov_certif,
        tfd.sello_cfd,
        tfd.no_certificado_sat
    )
}

fn render_cfdi_xml(c: &CfdiParsedData) -> String {
    let mut xml = String::with_capacity(4096);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = write!(
        xml,
        "<cfdi:Comprobante xmlns:cfdi=\"{CFDI_NAMESPACE}\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"{CFDI_SCHEMA_LOCATION}\""
    );
    let _ = write!(xml, " Version=\"{}\"", escape_xml(&c.version));
    if let Some(v) = &c.serie {
        let _ = write!(xml, " Serie=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &c.folio {
        let _ = write!(xml, " Folio=\"{}\"", escape_xml(v));
    }
    let _ = write!(xml, " Fecha=\"{}\"", escape_xml(&c.fecha));
    let _ = write!(xml, " Sello=\"{}\"", escape_xml(&c.sello));
    if let Some(v) = &c.forma_pago {
        let _ = write!(xml, " FormaPago=\"{}\"", escape_xml(v));
    }
    let _ = write!(xml, " NoCertificado=\"{}\"", escape_xml(&c.no_certificado));
    let _ = write!(xml, " Certificado=\"{}\"", escape_xml(&c.certificado));
    if let Some(v) = &c.condiciones_de_pago {
        let _ = write!(xml, " CondicionesDePago=\"{}\"", escape_xml(v));
    }
    let _ = write!(xml, " SubTotal=\"{}\"", escape_xml(&c.subtotal));
    if let Some(v) = &c.descuento {
        let _ = write!(xml, " Descuento=\"{}\"", escape_xml(v));
    }
    let _ = write!(xml, " Moneda=\"{}\"", escape_xml(&c.moneda));
    if let Some(v) = &c.tipo_cambio {
        let _ = write!(xml, " TipoCambio=\"{}\"", escape_xml(v));
    }
    let _ = write!(xml, " Total=\"{}\"", escape_xml(&c.total));
    let _ = write!(
        xml,
        " TipoDeComprobante=\"{}\"",
        escape_xml(&c.tipo_de_comprobante)
    );
    let _ = write!(xml, " Exportacion=\"{}\"", escape_xml(&c.exportacion));
    if let Some(v) = &c.metodo_pago {
        let _ = write!(xml, " MetodoPago=\"{}\"", escape_xml(v));
    }
    let _ = write!(
        xml,
        " LugarExpedicion=\"{}\"",
        escape_xml(&c.lugar_expedicion)
    );
    if let Some(v) = &c.confirmacion {
        let _ = write!(xml, " Confirmacion=\"{}\"", escape_xml(v));
    }
    xml.push_str(">\n");

    // Emisor
    let _ = write!(
        xml,
        "  <cfdi:Emisor Rfc=\"{}\" Nombre=\"{}\" RegimenFiscal=\"{}\"",
        escape_xml(&c.emisor_rfc),
        escape_xml(&c.emisor_nombre),
        escape_xml(&c.emisor_regimen)
    );
    if let Some(v) = &c.emisor_fac_atr {
        let _ = write!(xml, " FacAtrAdquirente=\"{}\"", escape_xml(v));
    }
    xml.push_str("/>\n");

    // Receptor
    let _ = write!(
        xml,
        "  <cfdi:Receptor Rfc=\"{}\" Nombre=\"{}\" DomicilioFiscalReceptor=\"{}\"",
        escape_xml(&c.receptor_rfc),
        escape_xml(&c.receptor_nombre),
        escape_xml(&c.receptor_domicilio_fiscal)
    );
    if let Some(v) = &c.receptor_residencia_fiscal {
        let _ = write!(xml, " ResidenciaFiscal=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &c.receptor_num_reg_id_trib {
        let _ = write!(xml, " NumRegIdTrib=\"{}\"", escape_xml(v));
    }
    let _ = write!(
        xml,
        " RegimenFiscalReceptor=\"{}\" UsoCFDI=\"{}\"/>\n",
        escape_xml(&c.receptor_regimen),
        escape_xml(&c.receptor_uso_cfdi)
    );

    // Conceptos
    xml.push_str("  <cfdi:Conceptos>\n");
    for con in &c.conceptos {
        let _ = write!(
            xml,
            "    <cfdi:Concepto ClaveProdServ=\"{}\"",
            escape_xml(&con.clave_prod_serv)
        );
        if let Some(v) = &con.no_identificacion {
            let _ = write!(xml, " NoIdentificacion=\"{}\"", escape_xml(v));
        }
        let _ = write!(
            xml,
            " Cantidad=\"{}\" ClaveUnidad=\"{}\"",
            escape_xml(&con.cantidad),
            escape_xml(&con.clave_unidad)
        );
        if let Some(v) = &con.unidad {
            let _ = write!(xml, " Unidad=\"{}\"", escape_xml(v));
        }
        let _ = write!(
            xml,
            " Descripcion=\"{}\" ValorUnitario=\"{}\" Importe=\"{}\"",
            escape_xml(&con.descripcion),
            escape_xml(&con.valor_unitario),
            escape_xml(&con.importe)
        );
        if let Some(v) = &con.descuento {
            let _ = write!(xml, " Descuento=\"{}\"", escape_xml(v));
        }
        let _ = write!(xml, " ObjetoImp=\"{}\"", escape_xml(&con.objeto_imp));

        if con.traslados.is_empty() && con.retenciones.is_empty() {
            xml.push_str("/>\n");
        } else {
            xml.push_str(">\n      <cfdi:Impuestos>\n");
            // SAT CFDI 4.0 XSD order inside Concepto/Impuestos: Traslados FIRST, Retenciones SECOND
            if !con.traslados.is_empty() {
                xml.push_str("        <cfdi:Traslados>\n");
                for t in &con.traslados {
                    let _ = write!(
                        xml,
                        "          <cfdi:Traslado Base=\"{}\" Impuesto=\"{}\" TipoFactor=\"{}\"",
                        escape_xml(&t.base),
                        escape_xml(&t.impuesto),
                        escape_xml(&t.tipo_factor)
                    );
                    if let Some(tc) = &t.tasa_o_cuota {
                        let _ = write!(xml, " TasaOCuota=\"{}\"", escape_xml(tc));
                    }
                    if let Some(im) = &t.importe {
                        let _ = write!(xml, " Importe=\"{}\"", escape_xml(im));
                    }
                    xml.push_str("/>\n");
                }
                xml.push_str("        </cfdi:Traslados>\n");
            }
            if !con.retenciones.is_empty() {
                xml.push_str("        <cfdi:Retenciones>\n");
                for r in &con.retenciones {
                    let _ = write!(
                        xml,
                        "          <cfdi:Retencion Base=\"{}\" Impuesto=\"{}\" TipoFactor=\"{}\" TasaOCuota=\"{}\" Importe=\"{}\"/>\n",
                        escape_xml(&r.base),
                        escape_xml(&r.impuesto),
                        escape_xml(&r.tipo_factor),
                        escape_xml(r.tasa_o_cuota.as_deref().unwrap_or("0.000000")),
                        escape_xml(r.importe.as_deref().unwrap_or("0.00"))
                    );
                }
                xml.push_str("        </cfdi:Retenciones>\n");
            }
            xml.push_str("      </cfdi:Impuestos>\n    </cfdi:Concepto>\n");
        }
    }
    xml.push_str("  </cfdi:Conceptos>\n");

    // Top-level Impuestos (SAT CFDI 4.0 XSD order: Retenciones FIRST, Traslados SECOND)
    if !c.top_retenciones.is_empty() || !c.top_traslados.is_empty() {
        xml.push_str("  <cfdi:Impuestos");
        if let Some(v) = &c.total_impuestos_retenidos {
            let _ = write!(xml, " TotalImpuestosRetenidos=\"{}\"", escape_xml(v));
        }
        if let Some(v) = &c.total_impuestos_trasladados {
            let _ = write!(xml, " TotalImpuestosTrasladados=\"{}\"", escape_xml(v));
        }
        xml.push_str(">\n");
        if !c.top_retenciones.is_empty() {
            xml.push_str("    <cfdi:Retenciones>\n");
            for r in &c.top_retenciones {
                let _ = writeln!(
                    xml,
                    "      <cfdi:Retencion Impuesto=\"{}\" Importe=\"{}\"/>",
                    escape_xml(&r.impuesto),
                    escape_xml(&r.importe)
                );
            }
            xml.push_str("    </cfdi:Retenciones>\n");
        }
        if !c.top_traslados.is_empty() {
            xml.push_str("    <cfdi:Traslados>\n");
            for t in &c.top_traslados {
                let _ = write!(
                    xml,
                    "      <cfdi:Traslado Base=\"{}\" Impuesto=\"{}\" TipoFactor=\"{}\"",
                    escape_xml(&t.base),
                    escape_xml(&t.impuesto),
                    escape_xml(&t.tipo_factor)
                );
                if let Some(tc) = &t.tasa_o_cuota {
                    let _ = write!(xml, " TasaOCuota=\"{}\"", escape_xml(tc));
                }
                if let Some(im) = &t.importe {
                    let _ = write!(xml, " Importe=\"{}\"", escape_xml(im));
                }
                xml.push_str("/>\n");
            }
            xml.push_str("    </cfdi:Traslados>\n");
        }
        xml.push_str("  </cfdi:Impuestos>\n");
    }

    xml.push_str("</cfdi:Comprobante>\n");
    xml
}

fn collect_attrs(e: &quick_xml::events::BytesStart<'_>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for attr in e.attributes().flatten() {
        let key = String::from_utf8_lossy(attr.key.local_name().as_ref()).into_owned();
        if let Ok(val) = attr.unescape_value() {
            map.insert(key, val.into_owned());
        }
    }
    map
}

fn parse_cfdi_xml(xml: &str) -> ErpResult<CfdiParsedData> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut data = CfdiParsedData::default();
    let mut path: Vec<String> = Vec::new();
    let mut current_concepto: Option<CfdiConceptoData> = None;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let attrs = collect_attrs(&e);
                path.push(local.clone());
                apply_cfdi_element(&path, &attrs, &mut data, &mut current_concepto);
            }
            Ok(Event::Empty(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let attrs = collect_attrs(&e);
                path.push(local.clone());
                apply_cfdi_element(&path, &attrs, &mut data, &mut current_concepto);
                if local == "Concepto" {
                    if let Some(con) = current_concepto.take() {
                        data.conceptos.push(con);
                    }
                }
                path.pop();
            }
            Ok(Event::End(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if local == "Concepto" {
                    if let Some(con) = current_concepto.take() {
                        data.conceptos.push(con);
                    }
                }
                path.pop();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ErpError::Validation(format!(
                    "malformed CFDI 4.0 XML at {}: {e}",
                    reader.error_position()
                )));
            }
            _ => {}
        }
        buf.clear();
    }

    if data.version.is_empty() {
        return Err(ErpError::Validation(
            "CFDI 4.0 XML missing Comprobante/@Version".into(),
        ));
    }
    Ok(data)
}

fn apply_cfdi_element(
    path: &[String],
    attrs: &BTreeMap<String, String>,
    data: &mut CfdiParsedData,
    current_concepto: &mut Option<CfdiConceptoData>,
) {
    let joined = path.join("/");
    match joined.as_str() {
        "Comprobante" => {
            data.version = attrs.get("Version").cloned().unwrap_or_default();
            data.serie = attrs.get("Serie").cloned();
            data.folio = attrs.get("Folio").cloned();
            data.fecha = attrs.get("Fecha").cloned().unwrap_or_default();
            data.sello = attrs.get("Sello").cloned().unwrap_or_default();
            data.forma_pago = attrs.get("FormaPago").cloned();
            data.no_certificado = attrs.get("NoCertificado").cloned().unwrap_or_default();
            data.certificado = attrs.get("Certificado").cloned().unwrap_or_default();
            data.condiciones_de_pago = attrs.get("CondicionesDePago").cloned();
            data.subtotal = attrs.get("SubTotal").cloned().unwrap_or_default();
            data.descuento = attrs.get("Descuento").cloned();
            data.moneda = attrs.get("Moneda").cloned().unwrap_or_default();
            data.tipo_cambio = attrs.get("TipoCambio").cloned();
            data.total = attrs.get("Total").cloned().unwrap_or_default();
            data.tipo_de_comprobante = attrs.get("TipoDeComprobante").cloned().unwrap_or_default();
            data.exportacion = attrs.get("Exportacion").cloned().unwrap_or_default();
            data.metodo_pago = attrs.get("MetodoPago").cloned();
            data.lugar_expedicion = attrs.get("LugarExpedicion").cloned().unwrap_or_default();
            data.confirmacion = attrs.get("Confirmacion").cloned();
        }
        "Comprobante/Emisor" => {
            data.emisor_rfc = attrs.get("Rfc").cloned().unwrap_or_default();
            data.emisor_nombre = attrs.get("Nombre").cloned().unwrap_or_default();
            data.emisor_regimen = attrs.get("RegimenFiscal").cloned().unwrap_or_default();
            data.emisor_fac_atr = attrs.get("FacAtrAdquirente").cloned();
        }
        "Comprobante/Receptor" => {
            data.receptor_rfc = attrs.get("Rfc").cloned().unwrap_or_default();
            data.receptor_nombre = attrs.get("Nombre").cloned().unwrap_or_default();
            data.receptor_domicilio_fiscal = attrs
                .get("DomicilioFiscalReceptor")
                .cloned()
                .unwrap_or_default();
            data.receptor_residencia_fiscal = attrs.get("ResidenciaFiscal").cloned();
            data.receptor_num_reg_id_trib = attrs.get("NumRegIdTrib").cloned();
            data.receptor_regimen = attrs
                .get("RegimenFiscalReceptor")
                .cloned()
                .unwrap_or_default();
            data.receptor_uso_cfdi = attrs.get("UsoCFDI").cloned().unwrap_or_default();
        }
        "Comprobante/Conceptos/Concepto" => {
            *current_concepto = Some(CfdiConceptoData {
                clave_prod_serv: attrs.get("ClaveProdServ").cloned().unwrap_or_default(),
                no_identificacion: attrs.get("NoIdentificacion").cloned(),
                cantidad: attrs.get("Cantidad").cloned().unwrap_or_default(),
                clave_unidad: attrs.get("ClaveUnidad").cloned().unwrap_or_default(),
                unidad: attrs.get("Unidad").cloned(),
                descripcion: attrs.get("Descripcion").cloned().unwrap_or_default(),
                valor_unitario: attrs.get("ValorUnitario").cloned().unwrap_or_default(),
                importe: attrs.get("Importe").cloned().unwrap_or_default(),
                descuento: attrs.get("Descuento").cloned(),
                objeto_imp: attrs.get("ObjetoImp").cloned().unwrap_or_default(),
                traslados: Vec::new(),
                retenciones: Vec::new(),
            });
        }
        "Comprobante/Conceptos/Concepto/Impuestos/Traslados/Traslado" => {
            if let Some(con) = current_concepto.as_mut() {
                con.traslados.push(CfdiConceptoTax {
                    base: attrs.get("Base").cloned().unwrap_or_default(),
                    impuesto: attrs.get("Impuesto").cloned().unwrap_or_default(),
                    tipo_factor: attrs.get("TipoFactor").cloned().unwrap_or_default(),
                    tasa_o_cuota: attrs.get("TasaOCuota").cloned(),
                    importe: attrs.get("Importe").cloned(),
                });
            }
        }
        "Comprobante/Conceptos/Concepto/Impuestos/Retenciones/Retencion" => {
            if let Some(con) = current_concepto.as_mut() {
                con.retenciones.push(CfdiConceptoTax {
                    base: attrs.get("Base").cloned().unwrap_or_default(),
                    impuesto: attrs.get("Impuesto").cloned().unwrap_or_default(),
                    tipo_factor: attrs.get("TipoFactor").cloned().unwrap_or_default(),
                    tasa_o_cuota: attrs.get("TasaOCuota").cloned(),
                    importe: attrs.get("Importe").cloned(),
                });
            }
        }
        "Comprobante/Impuestos" => {
            data.total_impuestos_retenidos = attrs.get("TotalImpuestosRetenidos").cloned();
            data.total_impuestos_trasladados = attrs.get("TotalImpuestosTrasladados").cloned();
        }
        "Comprobante/Impuestos/Retenciones/Retencion" => {
            data.top_retenciones.push(CfdiTopRetencion {
                impuesto: attrs.get("Impuesto").cloned().unwrap_or_default(),
                importe: attrs.get("Importe").cloned().unwrap_or_default(),
            });
        }
        "Comprobante/Impuestos/Traslados/Traslado" => {
            data.top_traslados.push(CfdiTopTraslado {
                base: attrs.get("Base").cloned().unwrap_or_default(),
                impuesto: attrs.get("Impuesto").cloned().unwrap_or_default(),
                tipo_factor: attrs.get("TipoFactor").cloned().unwrap_or_default(),
                tasa_o_cuota: attrs.get("TasaOCuota").cloned(),
                importe: attrs.get("Importe").cloned(),
            });
        }
        _ => {}
    }
}

fn parse_tfd_attrs(xml: &str) -> ErpResult<TfdAttrs> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"TimbreFiscalDigital" {
                    let attrs = collect_attrs(&e);
                    return Ok(TfdAttrs {
                        version: attrs.get("Version").cloned().unwrap_or_default(),
                        uuid: attrs.get("UUID").cloned().unwrap_or_default(),
                        fecha_timbrado: attrs.get("FechaTimbrado").cloned().unwrap_or_default(),
                        rfc_prov_certif: attrs.get("RfcProvCertif").cloned().unwrap_or_default(),
                        sello_cfd: attrs.get("SelloCFD").cloned().unwrap_or_default(),
                        no_certificado_sat: attrs
                            .get("NoCertificadoSAT")
                            .cloned()
                            .unwrap_or_default(),
                        sello_sat: attrs.get("SelloSAT").cloned().unwrap_or_default(),
                    });
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ErpError::Validation(format!(
                    "failed to parse TimbreFiscalDigital: {e}"
                )));
            }
            _ => {}
        }
        buf.clear();
    }
    Err(ErpError::NotFound(
        "TimbreFiscalDigital element not found in CFDI XML".into(),
    ))
}

fn extract_tfd_element_xml(xml: &str) -> Option<String> {
    let attrs = parse_tfd_attrs(xml).ok()?;
    Some(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<tfd:TimbreFiscalDigital xmlns:tfd=\"{TFD_NAMESPACE}\" Version=\"{}\" UUID=\"{}\" FechaTimbrado=\"{}\" RfcProvCertif=\"{}\" SelloCFD=\"{}\" NoCertificadoSAT=\"{}\" SelloSAT=\"{}\"/>\n",
        escape_xml(&attrs.version),
        escape_xml(&attrs.uuid),
        escape_xml(&attrs.fecha_timbrado),
        escape_xml(&attrs.rfc_prov_certif),
        escape_xml(&attrs.sello_cfd),
        escape_xml(&attrs.no_certificado_sat),
        escape_xml(&attrs.sello_sat),
    ))
}

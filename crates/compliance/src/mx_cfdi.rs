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

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as FmtWrite;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_erp_core::{
    ComplianceArtifact, CompliancePack, Currency, EInvoiceTransport, ErpError, ErpResult,
    InvoiceKind, PartyTaxInfo, TaxBreakdownLine, TaxCalculationResult, TaxInvoice,
    ValidationReport,
};
use chrono::{DateTime, Utc};
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

use crate::xml_util::{
    escape_xml, format_tax_fixed, openssl_bin, round_tax, schemas_dir, validate_xsd,
};

pub const CFDI_NAMESPACE: &str = "http://www.sat.gob.mx/cfd/4";
pub const TFD_NAMESPACE: &str = "http://www.sat.gob.mx/TimbreFiscalDigital";
pub const PAGOS20_NAMESPACE: &str = "http://www.sat.gob.mx/Pagos20";
pub const CANCELACION_NAMESPACE: &str = "http://cancelacfd.sat.gob.mx";
pub const XMLDSIG_NAMESPACE: &str = "http://www.w3.org/2000/09/xmldsig#";
pub const CFDI_SCHEMA_LOCATION: &str =
    "http://www.sat.gob.mx/cfd/4 http://www.sat.gob.mx/sitio_internet/cfd/4/cfdv40.xsd";
pub const TFD_SCHEMA_LOCATION: &str = "http://www.sat.gob.mx/TimbreFiscalDigital http://www.sat.gob.mx/sitio_internet/cfd/TimbreFiscalDigital/TimbreFiscalDigitalv11.xsd";
pub const PAGOS20_SCHEMA_LOCATION: &str =
    "http://www.sat.gob.mx/Pagos20 http://www.sat.gob.mx/sitio_internet/cfd/Pagos/Pagos20.xsd";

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

    /// Generates a signed SAT CFDI 4.0 Complemento de Pago 2.0 (`TipoDeComprobante="P"`) XML
    /// settling one or more PPD invoices, validated offline against official `cfdv40.xsd` and
    /// `Pagos20.xsd` plus OpenSSL RSA-SHA256 CSD signature verification.
    pub fn generate_pagos20_cfdi(
        &self,
        req: &CfdiPaymentSupplementRequest,
    ) -> ErpResult<ComplianceArtifact> {
        let csd = self.active_csd()?;
        let cfdi_data = build_pagos20_cfdi_struct(req, &csd)?;
        let cadena = build_cadena_original_from_parsed(&cfdi_data);
        let sello = csd.sign_sha256_base64(&cadena)?;

        let mut signed = cfdi_data;
        signed.sello = sello.clone();
        let xml = render_cfdi_xml(&signed);

        let mut artifact = ComplianceArtifact {
            format: "mx-cfdi-4.0-pagos-2.0-xml".into(),
            filename: format!("{}-pagos20.xml", req.receipt_id),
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

    /// Generates a signed SAT CFDI 4.0 `CancelaCFD` (`<Cancelacion>`) XML request carrying a real
    /// OpenSSL RSA-SHA256 XMLDSig `<ds:Signature>` supporting all 4 official SAT Motivos
    /// (`01`, `02`, `03`, `04`).
    pub fn generate_cancellation(
        &self,
        req: &CfdiCancellationRequest,
    ) -> ErpResult<ComplianceArtifact> {
        validate_cancellation_request(req)?;
        let csd = self.active_csd()?;
        let (xml, sig_value) = build_signed_cancellation_xml(req, &csd)?;

        let first_uuid = req.folios[0].uuid.trim().to_ascii_uppercase();
        let mut artifact = ComplianceArtifact {
            format: "mx-cfdi-cancelacion-xml".into(),
            filename: format!("cancelacion-{first_uuid}.xml"),
            mime_type: "application/xml".into(),
            content: xml.into_bytes(),
            fiscal_uuid: Some(first_uuid),
            digital_signature: Some(sig_value),
            validation: None,
        };
        let report = self.validate_artifact(&artifact)?;
        artifact.validation = Some(report);
        Ok(artifact)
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
        let xml_str = std::str::from_utf8(&artifact.content)
            .map_err(|e| ErpError::Validation(format!("CFDI 4.0 XML is not valid UTF-8: {e}")))?;

        if artifact.format == "mx-cfdi-cancelacion-xml" || xml_str.contains("<Cancelacion") {
            return verify_cancellation_xml(xml_str);
        }

        let mx_dir = schemas_dir().join("mx");
        let catalog = mx_dir.join("catalog.xml");

        let has_tfd = xml_str.contains("TimbreFiscalDigital");
        let has_pagos = xml_str.contains("pago20:Pagos") || xml_str.contains(PAGOS20_NAMESPACE);
        let xsd_path = match (has_pagos, has_tfd) {
            (true, true) => mx_dir.join("cfdv40-pagos20-tfd11.xsd"),
            (true, false) => mx_dir.join("cfdv40-pagos20.xsd"),
            (false, true) => mx_dir.join("cfdv40-tfd11.xsd"),
            (false, false) => mx_dir.join("cfdv40.xsd"),
        };

        let mut errors = Vec::new();
        let warnings = Vec::new();

        // 1. Official SAT CFDI 4.0 (+ Pagos 2.0 + TFD 1.1 if present) XSD validation via xmllint --nonet
        let xsd_outcome = validate_xsd(&artifact.content, &xsd_path, &catalog)?;
        if !xsd_outcome.valid {
            for e in xsd_outcome.errors {
                errors.push(format!("[SAT-XSD] {e}"));
            }
        }

        // 2. If Pagos 2.0 is present, also validate extracted <pago20:Pagos> directly against Pagos20.xsd
        if has_pagos {
            if let Some(pagos_xml) = extract_pagos20_element_xml(xml_str) {
                let pagos_xsd = mx_dir.join("Pagos20.xsd");
                let pagos_outcome = validate_xsd(pagos_xml.as_bytes(), &pagos_xsd, &catalog)?;
                if !pagos_outcome.valid {
                    for e in pagos_outcome.errors {
                        errors.push(format!("[SAT-PAGOS20-XSD] {e}"));
                    }
                }
            } else {
                errors.push("[SAT-PAGOS20] failed to extract <pago20:Pagos> element".into());
            }
        }

        // 3. If stamped, also validate the extracted <tfd:TimbreFiscalDigital> directly against TimbreFiscalDigitalv11.xsd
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

        // 4. Parse CFDI attributes, verify arithmetic, SAT catalogs, Pagos 2.0 math, and RSA-SHA256 CSD signature!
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

                // Pagos 2.0 semantic and exact-Decimal arithmetic verification
                if has_pagos || parsed.tipo_de_comprobante == "P" {
                    validate_pagos20_semantics(&parsed, &mut errors);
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

        let validator_name = match (has_pagos, has_tfd) {
            (true, true) => {
                "xmllint-xsd:cfdv40.xsd+Pagos20.xsd+TimbreFiscalDigitalv11.xsd+openssl-rsa-sha256"
            }
            (true, false) => "xmllint-xsd:cfdv40.xsd+Pagos20.xsd+openssl-rsa-sha256",
            (false, true) => {
                "xmllint-xsd:cfdv40.xsd+TimbreFiscalDigitalv11.xsd+openssl-rsa-sha256"
            }
            (false, false) => "xmllint-xsd:cfdv40.xsd+openssl-rsa-sha256",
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
    cancelled_uuids: Arc<Mutex<BTreeSet<String>>>,
}

impl Default for MockPacTransport {
    fn default() -> Self {
        Self {
            rfc_prov_certif: DEFAULT_PAC_RFC.into(),
            custom_pac_csd: None,
            cancelled_uuids: Arc::new(Mutex::new(BTreeSet::new())),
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
            cancelled_uuids: Arc::new(Mutex::new(BTreeSet::new())),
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

    /// Processes a signed SAT `CancelaCFD` (`<Cancelacion>`) artifact, verifies its XMLDSig
    /// signature and Motivo rules (rejecting Motivo `"01"` without `FolioSustitucion`), records
    /// cancelled UUIDs, and returns a PAC-signed dated [`AcuseCancelacion`] (`EstatusUUID="201"`
    /// on first cancellation, `"202"` if already cancelled).
    pub fn cancel_cfdi(
        &self,
        cancellation_artifact: &ComplianceArtifact,
    ) -> ErpResult<AcuseCancelacion> {
        let xml_str = std::str::from_utf8(&cancellation_artifact.content).map_err(|e| {
            ErpError::Validation(format!("Cancelacion XML is not valid UTF-8: {e}"))
        })?;

        let report = verify_cancellation_xml(xml_str)?;
        if !report.valid {
            return Err(ErpError::Validation(format!(
                "PAC rejected CFDI cancellation request: {}",
                report.errors.join("; ")
            )));
        }

        let parsed = parse_cancellation_xml(xml_str)?;
        let mut guard = self
            .cancelled_uuids
            .lock()
            .map_err(|_| ErpError::Storage("PAC cancelled_uuids mutex poisoned".into()))?;

        let mut folios_ack = Vec::with_capacity(parsed.folios.len());
        for f in &parsed.folios {
            let uuid_norm = f.uuid.trim().to_ascii_uppercase();
            let estatus = if guard.insert(uuid_norm.clone()) {
                "201".to_string() // Solicitud de cancelación recibida / cancelado
            } else {
                "202".to_string() // UUID previamente cancelado
            };
            folios_ack.push(AcuseCancelacionFolio {
                uuid: uuid_norm,
                estatus_uuid: estatus,
                motivo: f.motivo.clone(),
                folio_sustitucion: f.folio_sustitucion.clone(),
            });
        }
        drop(guard);

        let pac_csd = self.active_pac_csd()?;
        let fecha = Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let (acuse_xml, sig_value) =
            build_signed_acuse_xml(&parsed.rfc_emisor, &fecha, &folios_ack, &pac_csd)?;

        Ok(AcuseCancelacion {
            rfc_emisor: parsed.rfc_emisor,
            fecha,
            folios: folios_ack,
            xml: acuse_xml,
            digital_signature: sig_value,
        })
    }

    /// Cryptographically verifies the PAC's XMLDSig signature on an [`AcuseCancelacion`].
    pub fn verify_acuse_signature(&self, acuse: &AcuseCancelacion) -> ErpResult<bool> {
        verify_enveloped_xmldsig(&acuse.xml, "</Acuse>")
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

        let has_pagos = xml_str.contains("pago20:Pagos") || xml_str.contains(PAGOS20_NAMESPACE);

        // 1. Parse and verify CSD RSA-SHA256 signature.
        let parsed = parse_cfdi_xml(xml_str)?;
        let cadena = build_cadena_original_from_parsed(&parsed);
        let sig_ok = verify_csd_signature(&cadena, &parsed.sello, &parsed.certificado)?;
        if !sig_ok {
            return Err(ErpError::Validation(
                "PAC rejected CFDI 4.0: CSD RSA-SHA256 Sello verification failed".into(),
            ));
        }

        // 2. Validate pre-stamp CFDI against official cfdv40.xsd (+ Pagos20.xsd if present).
        let mx_dir = schemas_dir().join("mx");
        let catalog = mx_dir.join("catalog.xml");
        let pre_xsd = if has_pagos {
            mx_dir.join("cfdv40-pagos20.xsd")
        } else {
            mx_dir.join("cfdv40.xsd")
        };
        let pre_check = validate_xsd(&artifact.content, &pre_xsd, &catalog)?;
        if !pre_check.valid {
            return Err(ErpError::Validation(format!(
                "PAC rejected CFDI 4.0 pre-stamp XSD failure: {}",
                pre_check.errors.join("; ")
            )));
        }

        if has_pagos {
            let mut sem_errors = Vec::new();
            validate_pagos20_semantics(&parsed, &mut sem_errors);
            if !sem_errors.is_empty() {
                return Err(ErpError::Validation(format!(
                    "PAC rejected CFDI 4.0 Pagos 2.0 semantic failure: {}",
                    sem_errors.join("; ")
                )));
            }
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

        let tfd_elem = format!(
            "    <tfd:TimbreFiscalDigital xmlns:tfd=\"{TFD_NAMESPACE}\" xsi:schemaLocation=\"{TFD_SCHEMA_LOCATION}\" Version=\"1.1\" UUID=\"{}\" FechaTimbrado=\"{}\" RfcProvCertif=\"{}\" SelloCFD=\"{}\" NoCertificadoSAT=\"{}\" SelloSAT=\"{}\"/>\n",
            escape_xml(&tfd_attrs.uuid),
            escape_xml(&tfd_attrs.fecha_timbrado),
            escape_xml(&tfd_attrs.rfc_prov_certif),
            escape_xml(&tfd_attrs.sello_cfd),
            escape_xml(&tfd_attrs.no_certificado_sat),
            escape_xml(&sello_sat),
        );

        // cfdv40.xsd allows at most ONE <cfdi:Complemento> element (with unbounded xs:any children),
        // so if <cfdi:Complemento> already exists (e.g. for <pago20:Pagos>), insert TFD inside it!
        let mut stamped_xml = if let Some(comp_end) = xml_str.rfind("</cfdi:Complemento>") {
            let mut out = String::with_capacity(xml_str.len() + tfd_elem.len() + 128);
            out.push_str(&xml_str[..comp_end]);
            out.push_str(&tfd_elem);
            out.push_str(&xml_str[comp_end..]);
            out
        } else {
            let tfd_block = format!("  <cfdi:Complemento>\n{tfd_elem}  </cfdi:Complemento>\n");
            let closing_tag = "</cfdi:Comprobante>";
            let insert_pos = xml_str.rfind(closing_tag).ok_or_else(|| {
                ErpError::Validation("malformed CFDI 4.0 XML: missing </cfdi:Comprobante>".into())
            })?;
            let mut out = String::with_capacity(xml_str.len() + tfd_block.len() + 128);
            out.push_str(&xml_str[..insert_pos]);
            out.push_str(&tfd_block);
            out.push_str(&xml_str[insert_pos..]);
            out
        };

        // Also enrich root xsi:schemaLocation with TFD 1.1 schema location.
        stamped_xml = stamped_xml.replacen(
            CFDI_SCHEMA_LOCATION,
            &format!("{CFDI_SCHEMA_LOCATION} {TFD_SCHEMA_LOCATION}"),
            1,
        );

        // 4. Validate stamped CFDI 4.0 (+ Pagos 2.0) + TFD 1.1 against official SAT XSDs via xmllint.
        let stamped_bytes = stamped_xml.into_bytes();
        let post_xsd = if has_pagos {
            mx_dir.join("cfdv40-pagos20-tfd11.xsd")
        } else {
            mx_dir.join("cfdv40-tfd11.xsd")
        };
        let combined_check = validate_xsd(&stamped_bytes, &post_xsd, &catalog)?;
        if !combined_check.valid {
            return Err(ErpError::Validation(format!(
                "stamped CFDI 4.0 failed SAT XSD validation: {}",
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

        if has_pagos {
            let pagos_only = extract_pagos20_element_xml(stamped_str).ok_or_else(|| {
                ErpError::Storage("internal error: stamped XML missing pago20:Pagos".into())
            })?;
            let pagos_check =
                validate_xsd(pagos_only.as_bytes(), &mx_dir.join("Pagos20.xsd"), &catalog)?;
            if !pagos_check.valid {
                return Err(ErpError::Validation(format!(
                    "stamped Pagos 2.0 failed Pagos20.xsd validation: {}",
                    pagos_check.errors.join("; ")
                )));
            }
        }

        artifact.content = stamped_bytes;
        artifact.fiscal_uuid = Some(fiscal_uuid);
        artifact.validation = Some(ValidationReport {
            valid: true,
            validator: if has_pagos {
                "xmllint-xsd:cfdv40.xsd+Pagos20.xsd+TimbreFiscalDigitalv11.xsd+openssl-rsa-sha256"
            } else {
                "xmllint-xsd:cfdv40.xsd+TimbreFiscalDigitalv11.xsd+openssl-rsa-sha256"
            }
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

    pagos: Option<CfdiPagos20Data>,
}

#[derive(Debug, Clone, Default)]
struct CfdiPagos20Data {
    version: String,
    totales: CfdiPagos20Totales,
    pagos: Vec<CfdiPagos20Pago>,
}

#[derive(Debug, Clone, Default)]
struct CfdiPagos20Totales {
    total_retenciones_iva: Option<String>,
    total_retenciones_isr: Option<String>,
    total_retenciones_ieps: Option<String>,
    total_traslados_base_iva16: Option<String>,
    total_traslados_impuesto_iva16: Option<String>,
    total_traslados_base_iva8: Option<String>,
    total_traslados_impuesto_iva8: Option<String>,
    total_traslados_base_iva0: Option<String>,
    total_traslados_impuesto_iva0: Option<String>,
    total_traslados_base_iva_exento: Option<String>,
    monto_total_pagos: String,
}

#[derive(Debug, Clone, Default)]
struct CfdiPagos20Pago {
    fecha_pago: String,
    forma_de_pago_p: String,
    moneda_p: String,
    tipo_cambio_p: Option<String>,
    monto: String,
    num_operacion: Option<String>,
    rfc_emisor_cta_ord: Option<String>,
    nom_banco_ord_ext: Option<String>,
    cta_ordenante: Option<String>,
    rfc_emisor_cta_ben: Option<String>,
    cta_beneficiario: Option<String>,
    doctos_relacionados: Vec<CfdiPagos20DoctoRelacionado>,
    retenciones_p: Vec<CfdiTopRetencion>,
    traslados_p: Vec<CfdiTopTraslado>,
}

#[derive(Debug, Clone, Default)]
struct CfdiPagos20DoctoRelacionado {
    id_documento: String,
    serie: Option<String>,
    folio: Option<String>,
    moneda_dr: String,
    equivalencia_dr: Option<String>,
    num_parcialidad: String,
    imp_saldo_ant: String,
    imp_pagado: String,
    imp_saldo_insoluto: String,
    objeto_imp_dr: String,
    retenciones_dr: Vec<CfdiConceptoTax>,
    traslados_dr: Vec<CfdiConceptoTax>,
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
        pagos: None,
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

    // Complemento de Pago 2.0 (SAT Annex 20 Pagos20.xslt sequence)
    if let Some(pagos) = &c.pagos {
        push_pipe(&mut s, &pagos.version);
        let t = &pagos.totales;
        push_opt_pipe(&mut s, t.total_retenciones_iva.as_deref());
        push_opt_pipe(&mut s, t.total_retenciones_isr.as_deref());
        push_opt_pipe(&mut s, t.total_retenciones_ieps.as_deref());
        push_opt_pipe(&mut s, t.total_traslados_base_iva16.as_deref());
        push_opt_pipe(&mut s, t.total_traslados_impuesto_iva16.as_deref());
        push_opt_pipe(&mut s, t.total_traslados_base_iva8.as_deref());
        push_opt_pipe(&mut s, t.total_traslados_impuesto_iva8.as_deref());
        push_opt_pipe(&mut s, t.total_traslados_base_iva0.as_deref());
        push_opt_pipe(&mut s, t.total_traslados_impuesto_iva0.as_deref());
        push_opt_pipe(&mut s, t.total_traslados_base_iva_exento.as_deref());
        push_pipe(&mut s, &t.monto_total_pagos);

        for p in &pagos.pagos {
            push_pipe(&mut s, &p.fecha_pago);
            push_pipe(&mut s, &p.forma_de_pago_p);
            push_pipe(&mut s, &p.moneda_p);
            push_opt_pipe(&mut s, p.tipo_cambio_p.as_deref());
            push_pipe(&mut s, &p.monto);
            push_opt_pipe(&mut s, p.num_operacion.as_deref());
            push_opt_pipe(&mut s, p.rfc_emisor_cta_ord.as_deref());
            push_opt_pipe(&mut s, p.nom_banco_ord_ext.as_deref());
            push_opt_pipe(&mut s, p.cta_ordenante.as_deref());
            push_opt_pipe(&mut s, p.rfc_emisor_cta_ben.as_deref());
            push_opt_pipe(&mut s, p.cta_beneficiario.as_deref());

            for dr in &p.doctos_relacionados {
                push_pipe(&mut s, &dr.id_documento);
                push_opt_pipe(&mut s, dr.serie.as_deref());
                push_opt_pipe(&mut s, dr.folio.as_deref());
                push_pipe(&mut s, &dr.moneda_dr);
                push_opt_pipe(&mut s, dr.equivalencia_dr.as_deref());
                push_pipe(&mut s, &dr.num_parcialidad);
                push_pipe(&mut s, &dr.imp_saldo_ant);
                push_pipe(&mut s, &dr.imp_pagado);
                push_pipe(&mut s, &dr.imp_saldo_insoluto);
                push_pipe(&mut s, &dr.objeto_imp_dr);

                for r in &dr.retenciones_dr {
                    push_pipe(&mut s, &r.base);
                    push_pipe(&mut s, &r.impuesto);
                    push_pipe(&mut s, &r.tipo_factor);
                    push_opt_pipe(&mut s, r.tasa_o_cuota.as_deref());
                    push_opt_pipe(&mut s, r.importe.as_deref());
                }
                for tr in &dr.traslados_dr {
                    push_pipe(&mut s, &tr.base);
                    push_pipe(&mut s, &tr.impuesto);
                    push_pipe(&mut s, &tr.tipo_factor);
                    push_opt_pipe(&mut s, tr.tasa_o_cuota.as_deref());
                    push_opt_pipe(&mut s, tr.importe.as_deref());
                }
            }

            for r in &p.retenciones_p {
                push_pipe(&mut s, &r.impuesto);
                push_pipe(&mut s, &r.importe);
            }
            for tr in &p.traslados_p {
                push_pipe(&mut s, &tr.base);
                push_pipe(&mut s, &tr.impuesto);
                push_pipe(&mut s, &tr.tipo_factor);
                push_opt_pipe(&mut s, tr.tasa_o_cuota.as_deref());
                push_opt_pipe(&mut s, tr.importe.as_deref());
            }
        }
    }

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
    if c.pagos.is_some() {
        let _ = write!(
            xml,
            "<cfdi:Comprobante xmlns:cfdi=\"{CFDI_NAMESPACE}\" xmlns:pago20=\"{PAGOS20_NAMESPACE}\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"{CFDI_SCHEMA_LOCATION} {PAGOS20_SCHEMA_LOCATION}\""
        );
    } else {
        let _ = write!(
            xml,
            "<cfdi:Comprobante xmlns:cfdi=\"{CFDI_NAMESPACE}\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"{CFDI_SCHEMA_LOCATION}\""
        );
    }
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

    // Optional Complemento de Pago 2.0
    if let Some(pagos) = &c.pagos {
        xml.push_str("  <cfdi:Complemento>\n");
        render_pagos20_element(&mut xml, pagos, false);
        xml.push_str("  </cfdi:Complemento>\n");
    }

    xml.push_str("</cfdi:Comprobante>\n");
    xml
}

fn render_pagos20_element(xml: &mut String, pagos: &CfdiPagos20Data, standalone: bool) {
    if standalone {
        let _ = writeln!(
            xml,
            "<pago20:Pagos xmlns:pago20=\"{PAGOS20_NAMESPACE}\" Version=\"{}\">",
            escape_xml(&pagos.version)
        );
    } else {
        let _ = writeln!(
            xml,
            "    <pago20:Pagos Version=\"{}\">",
            escape_xml(&pagos.version)
        );
    }

    // Totales
    let t = &pagos.totales;
    xml.push_str("      <pago20:Totales");
    if let Some(v) = &t.total_retenciones_iva {
        let _ = write!(xml, " TotalRetencionesIVA=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_retenciones_isr {
        let _ = write!(xml, " TotalRetencionesISR=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_retenciones_ieps {
        let _ = write!(xml, " TotalRetencionesIEPS=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_traslados_base_iva16 {
        let _ = write!(xml, " TotalTrasladosBaseIVA16=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_traslados_impuesto_iva16 {
        let _ = write!(xml, " TotalTrasladosImpuestoIVA16=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_traslados_base_iva8 {
        let _ = write!(xml, " TotalTrasladosBaseIVA8=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_traslados_impuesto_iva8 {
        let _ = write!(xml, " TotalTrasladosImpuestoIVA8=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_traslados_base_iva0 {
        let _ = write!(xml, " TotalTrasladosBaseIVA0=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_traslados_impuesto_iva0 {
        let _ = write!(xml, " TotalTrasladosImpuestoIVA0=\"{}\"", escape_xml(v));
    }
    if let Some(v) = &t.total_traslados_base_iva_exento {
        let _ = write!(xml, " TotalTrasladosBaseIVAExento=\"{}\"", escape_xml(v));
    }
    let _ = writeln!(
        xml,
        " MontoTotalPagos=\"{}\"/>",
        escape_xml(&t.monto_total_pagos)
    );

    // Pago nodes
    for p in &pagos.pagos {
        let _ = write!(
            xml,
            "      <pago20:Pago FechaPago=\"{}\" FormaDePagoP=\"{}\" MonedaP=\"{}\"",
            escape_xml(&p.fecha_pago),
            escape_xml(&p.forma_de_pago_p),
            escape_xml(&p.moneda_p)
        );
        if let Some(v) = &p.tipo_cambio_p {
            let _ = write!(xml, " TipoCambioP=\"{}\"", escape_xml(v));
        }
        let _ = write!(xml, " Monto=\"{}\"", escape_xml(&p.monto));
        if let Some(v) = &p.num_operacion {
            let _ = write!(xml, " NumOperacion=\"{}\"", escape_xml(v));
        }
        if let Some(v) = &p.rfc_emisor_cta_ord {
            let _ = write!(xml, " RfcEmisorCtaOrd=\"{}\"", escape_xml(v));
        }
        if let Some(v) = &p.nom_banco_ord_ext {
            let _ = write!(xml, " NomBancoOrdExt=\"{}\"", escape_xml(v));
        }
        if let Some(v) = &p.cta_ordenante {
            let _ = write!(xml, " CtaOrdenante=\"{}\"", escape_xml(v));
        }
        if let Some(v) = &p.rfc_emisor_cta_ben {
            let _ = write!(xml, " RfcEmisorCtaBen=\"{}\"", escape_xml(v));
        }
        if let Some(v) = &p.cta_beneficiario {
            let _ = write!(xml, " CtaBeneficiario=\"{}\"", escape_xml(v));
        }
        xml.push_str(">\n");

        for dr in &p.doctos_relacionados {
            let _ = write!(
                xml,
                "        <pago20:DoctoRelacionado IdDocumento=\"{}\"",
                escape_xml(&dr.id_documento)
            );
            if let Some(v) = &dr.serie {
                let _ = write!(xml, " Serie=\"{}\"", escape_xml(v));
            }
            if let Some(v) = &dr.folio {
                let _ = write!(xml, " Folio=\"{}\"", escape_xml(v));
            }
            let _ = write!(xml, " MonedaDR=\"{}\"", escape_xml(&dr.moneda_dr));
            if let Some(v) = &dr.equivalencia_dr {
                let _ = write!(xml, " EquivalenciaDR=\"{}\"", escape_xml(v));
            }
            let _ = write!(
                xml,
                " NumParcialidad=\"{}\" ImpSaldoAnt=\"{}\" ImpPagado=\"{}\" ImpSaldoInsoluto=\"{}\" ObjetoImpDR=\"{}\"",
                escape_xml(&dr.num_parcialidad),
                escape_xml(&dr.imp_saldo_ant),
                escape_xml(&dr.imp_pagado),
                escape_xml(&dr.imp_saldo_insoluto),
                escape_xml(&dr.objeto_imp_dr)
            );

            if dr.retenciones_dr.is_empty() && dr.traslados_dr.is_empty() {
                xml.push_str("/>\n");
            } else {
                xml.push_str(">\n          <pago20:ImpuestosDR>\n");
                // Pagos20.xsd order: RetencionesDR FIRST, TrasladosDR SECOND
                if !dr.retenciones_dr.is_empty() {
                    xml.push_str("            <pago20:RetencionesDR>\n");
                    for r in &dr.retenciones_dr {
                        let _ = writeln!(
                            xml,
                            "              <pago20:RetencionDR BaseDR=\"{}\" ImpuestoDR=\"{}\" TipoFactorDR=\"{}\" TasaOCuotaDR=\"{}\" ImporteDR=\"{}\"/>",
                            escape_xml(&r.base),
                            escape_xml(&r.impuesto),
                            escape_xml(&r.tipo_factor),
                            escape_xml(r.tasa_o_cuota.as_deref().unwrap_or("0.000000")),
                            escape_xml(r.importe.as_deref().unwrap_or("0.00"))
                        );
                    }
                    xml.push_str("            </pago20:RetencionesDR>\n");
                }
                if !dr.traslados_dr.is_empty() {
                    xml.push_str("            <pago20:TrasladosDR>\n");
                    for tr in &dr.traslados_dr {
                        let _ = write!(
                            xml,
                            "              <pago20:TrasladoDR BaseDR=\"{}\" ImpuestoDR=\"{}\" TipoFactorDR=\"{}\"",
                            escape_xml(&tr.base),
                            escape_xml(&tr.impuesto),
                            escape_xml(&tr.tipo_factor)
                        );
                        if let Some(tc) = &tr.tasa_o_cuota {
                            let _ = write!(xml, " TasaOCuotaDR=\"{}\"", escape_xml(tc));
                        }
                        if let Some(im) = &tr.importe {
                            let _ = write!(xml, " ImporteDR=\"{}\"", escape_xml(im));
                        }
                        xml.push_str("/>\n");
                    }
                    xml.push_str("            </pago20:TrasladosDR>\n");
                }
                xml.push_str("          </pago20:ImpuestosDR>\n        </pago20:DoctoRelacionado>\n");
            }
        }

        if !p.retenciones_p.is_empty() || !p.traslados_p.is_empty() {
            xml.push_str("        <pago20:ImpuestosP>\n");
            // Pagos20.xsd order: RetencionesP FIRST, TrasladosP SECOND
            if !p.retenciones_p.is_empty() {
                xml.push_str("          <pago20:RetencionesP>\n");
                for r in &p.retenciones_p {
                    let _ = writeln!(
                        xml,
                        "            <pago20:RetencionP ImpuestoP=\"{}\" ImporteP=\"{}\"/>",
                        escape_xml(&r.impuesto),
                        escape_xml(&r.importe)
                    );
                }
                xml.push_str("          </pago20:RetencionesP>\n");
            }
            if !p.traslados_p.is_empty() {
                xml.push_str("          <pago20:TrasladosP>\n");
                for tr in &p.traslados_p {
                    let _ = write!(
                        xml,
                        "            <pago20:TrasladoP BaseP=\"{}\" ImpuestoP=\"{}\" TipoFactorP=\"{}\"",
                        escape_xml(&tr.base),
                        escape_xml(&tr.impuesto),
                        escape_xml(&tr.tipo_factor)
                    );
                    if let Some(tc) = &tr.tasa_o_cuota {
                        let _ = write!(xml, " TasaOCuotaP=\"{}\"", escape_xml(tc));
                    }
                    if let Some(im) = &tr.importe {
                        let _ = write!(xml, " ImporteP=\"{}\"", escape_xml(im));
                    }
                    xml.push_str("/>\n");
                }
                xml.push_str("          </pago20:TrasladosP>\n");
            }
            xml.push_str("        </pago20:ImpuestosP>\n");
        }

        xml.push_str("      </pago20:Pago>\n");
    }

    if standalone {
        xml.push_str("</pago20:Pagos>\n");
    } else {
        xml.push_str("    </pago20:Pagos>\n");
    }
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
    let mut current_pago: Option<CfdiPagos20Pago> = None;
    let mut current_dr: Option<CfdiPagos20DoctoRelacionado> = None;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let attrs = collect_attrs(&e);
                path.push(local);
                apply_cfdi_element(
                    &path,
                    &attrs,
                    &mut data,
                    &mut current_concepto,
                    &mut current_pago,
                    &mut current_dr,
                );
            }
            Ok(Event::Empty(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let attrs = collect_attrs(&e);
                path.push(local.clone());
                apply_cfdi_element(
                    &path,
                    &attrs,
                    &mut data,
                    &mut current_concepto,
                    &mut current_pago,
                    &mut current_dr,
                );
                if local == "Concepto" {
                    if let Some(con) = current_concepto.take() {
                        data.conceptos.push(con);
                    }
                } else if local == "DoctoRelacionado" {
                    if let (Some(dr), Some(pago)) = (current_dr.take(), current_pago.as_mut()) {
                        pago.doctos_relacionados.push(dr);
                    }
                } else if local == "Pago" {
                    if let (Some(pago), Some(pagos)) = (current_pago.take(), data.pagos.as_mut()) {
                        pagos.pagos.push(pago);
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
                } else if local == "DoctoRelacionado" {
                    if let (Some(dr), Some(pago)) = (current_dr.take(), current_pago.as_mut()) {
                        pago.doctos_relacionados.push(dr);
                    }
                } else if local == "Pago" {
                    if let (Some(pago), Some(pagos)) = (current_pago.take(), data.pagos.as_mut()) {
                        pagos.pagos.push(pago);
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
    current_pago: &mut Option<CfdiPagos20Pago>,
    current_dr: &mut Option<CfdiPagos20DoctoRelacionado>,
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
        "Comprobante/Complemento/Pagos" => {
            data.pagos = Some(CfdiPagos20Data {
                version: attrs.get("Version").cloned().unwrap_or_default(),
                totales: CfdiPagos20Totales::default(),
                pagos: Vec::new(),
            });
        }
        "Comprobante/Complemento/Pagos/Totales" => {
            if let Some(pagos) = data.pagos.as_mut() {
                pagos.totales = CfdiPagos20Totales {
                    total_retenciones_iva: attrs.get("TotalRetencionesIVA").cloned(),
                    total_retenciones_isr: attrs.get("TotalRetencionesISR").cloned(),
                    total_retenciones_ieps: attrs.get("TotalRetencionesIEPS").cloned(),
                    total_traslados_base_iva16: attrs.get("TotalTrasladosBaseIVA16").cloned(),
                    total_traslados_impuesto_iva16: attrs
                        .get("TotalTrasladosImpuestoIVA16")
                        .cloned(),
                    total_traslados_base_iva8: attrs.get("TotalTrasladosBaseIVA8").cloned(),
                    total_traslados_impuesto_iva8: attrs
                        .get("TotalTrasladosImpuestoIVA8")
                        .cloned(),
                    total_traslados_base_iva0: attrs.get("TotalTrasladosBaseIVA0").cloned(),
                    total_traslados_impuesto_iva0: attrs
                        .get("TotalTrasladosImpuestoIVA0")
                        .cloned(),
                    total_traslados_base_iva_exento: attrs
                        .get("TotalTrasladosBaseIVAExento")
                        .cloned(),
                    monto_total_pagos: attrs.get("MontoTotalPagos").cloned().unwrap_or_default(),
                };
            }
        }
        "Comprobante/Complemento/Pagos/Pago" => {
            *current_pago = Some(CfdiPagos20Pago {
                fecha_pago: attrs.get("FechaPago").cloned().unwrap_or_default(),
                forma_de_pago_p: attrs.get("FormaDePagoP").cloned().unwrap_or_default(),
                moneda_p: attrs.get("MonedaP").cloned().unwrap_or_default(),
                tipo_cambio_p: attrs.get("TipoCambioP").cloned(),
                monto: attrs.get("Monto").cloned().unwrap_or_default(),
                num_operacion: attrs.get("NumOperacion").cloned(),
                rfc_emisor_cta_ord: attrs.get("RfcEmisorCtaOrd").cloned(),
                nom_banco_ord_ext: attrs.get("NomBancoOrdExt").cloned(),
                cta_ordenante: attrs.get("CtaOrdenante").cloned(),
                rfc_emisor_cta_ben: attrs.get("RfcEmisorCtaBen").cloned(),
                cta_beneficiario: attrs.get("CtaBeneficiario").cloned(),
                doctos_relacionados: Vec::new(),
                retenciones_p: Vec::new(),
                traslados_p: Vec::new(),
            });
        }
        "Comprobante/Complemento/Pagos/Pago/DoctoRelacionado" => {
            *current_dr = Some(CfdiPagos20DoctoRelacionado {
                id_documento: attrs.get("IdDocumento").cloned().unwrap_or_default(),
                serie: attrs.get("Serie").cloned(),
                folio: attrs.get("Folio").cloned(),
                moneda_dr: attrs.get("MonedaDR").cloned().unwrap_or_default(),
                equivalencia_dr: attrs.get("EquivalenciaDR").cloned(),
                num_parcialidad: attrs.get("NumParcialidad").cloned().unwrap_or_default(),
                imp_saldo_ant: attrs.get("ImpSaldoAnt").cloned().unwrap_or_default(),
                imp_pagado: attrs.get("ImpPagado").cloned().unwrap_or_default(),
                imp_saldo_insoluto: attrs.get("ImpSaldoInsoluto").cloned().unwrap_or_default(),
                objeto_imp_dr: attrs.get("ObjetoImpDR").cloned().unwrap_or_default(),
                retenciones_dr: Vec::new(),
                traslados_dr: Vec::new(),
            });
        }
        "Comprobante/Complemento/Pagos/Pago/DoctoRelacionado/ImpuestosDR/RetencionesDR/RetencionDR" =>
        {
            if let Some(dr) = current_dr.as_mut() {
                dr.retenciones_dr.push(CfdiConceptoTax {
                    base: attrs.get("BaseDR").cloned().unwrap_or_default(),
                    impuesto: attrs.get("ImpuestoDR").cloned().unwrap_or_default(),
                    tipo_factor: attrs.get("TipoFactorDR").cloned().unwrap_or_default(),
                    tasa_o_cuota: attrs.get("TasaOCuotaDR").cloned(),
                    importe: attrs.get("ImporteDR").cloned(),
                });
            }
        }
        "Comprobante/Complemento/Pagos/Pago/DoctoRelacionado/ImpuestosDR/TrasladosDR/TrasladoDR" =>
        {
            if let Some(dr) = current_dr.as_mut() {
                dr.traslados_dr.push(CfdiConceptoTax {
                    base: attrs.get("BaseDR").cloned().unwrap_or_default(),
                    impuesto: attrs.get("ImpuestoDR").cloned().unwrap_or_default(),
                    tipo_factor: attrs.get("TipoFactorDR").cloned().unwrap_or_default(),
                    tasa_o_cuota: attrs.get("TasaOCuotaDR").cloned(),
                    importe: attrs.get("ImporteDR").cloned(),
                });
            }
        }
        "Comprobante/Complemento/Pagos/Pago/ImpuestosP/RetencionesP/RetencionP" => {
            if let Some(pago) = current_pago.as_mut() {
                pago.retenciones_p.push(CfdiTopRetencion {
                    impuesto: attrs.get("ImpuestoP").cloned().unwrap_or_default(),
                    importe: attrs.get("ImporteP").cloned().unwrap_or_default(),
                });
            }
        }
        "Comprobante/Complemento/Pagos/Pago/ImpuestosP/TrasladosP/TrasladoP" => {
            if let Some(pago) = current_pago.as_mut() {
                pago.traslados_p.push(CfdiTopTraslado {
                    base: attrs.get("BaseP").cloned().unwrap_or_default(),
                    impuesto: attrs.get("ImpuestoP").cloned().unwrap_or_default(),
                    tipo_factor: attrs.get("TipoFactorP").cloned().unwrap_or_default(),
                    tasa_o_cuota: attrs.get("TasaOCuotaP").cloned(),
                    importe: attrs.get("ImporteP").cloned(),
                });
            }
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


fn extract_pagos20_element_xml(xml: &str) -> Option<String> {
    let start = xml.find("<pago20:Pagos")?;
    let end_tag = "</pago20:Pagos>";
    let end = xml[start..].find(end_tag)? + start + end_tag.len();
    let raw = &xml[start..end];
    let with_ns = if raw.contains("xmlns:pago20=") {
        raw.to_string()
    } else {
        raw.replacen(
            "<pago20:Pagos",
            &format!("<pago20:Pagos xmlns:pago20=\"{PAGOS20_NAMESPACE}\""),
            1,
        )
    };
    Some(format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{with_ns}\n"))
}

// ============================================================================
// Complemento de Pago 2.0 (PPD Payment Receipts)
// ============================================================================

/// Tax line attached to a related PPD invoice (`pago20:DoctoRelacionado/pago20:ImpuestosDR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pagos20RelatedDocTax {
    /// SAT `c_Impuesto`: `"001"` ISR, `"002"` IVA, `"003"` IEPS.
    pub impuesto: String,
    /// SAT `c_TipoFactor`: `"Tasa"`, `"Cuota"`, or `"Exento"`.
    pub tipo_factor: String,
    /// Tax rate as decimal fraction (e.g., `0.16` for 16% IVA, `0.08` border, `0.00` zero rate).
    #[serde(with = "rust_decimal::serde::str")]
    pub tasa_o_cuota: Decimal,
    /// `true` for retention (`RetencionDR`), `false` for transferred tax (`TrasladoDR`).
    pub is_withholding: bool,
    /// Optional explicit taxable base (`BaseDR`) in the related document's currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_override: Option<Decimal>,
    /// Optional explicit tax amount (`ImporteDR`) in the related document's currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub importe_override: Option<Decimal>,
}

/// Related PPD invoice settled (partially or in full) in a `pago20:Pago` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pagos20RelatedDocument {
    /// Fiscal UUID (`Folio Fiscal`) of the original stamped PPD CFDI 4.0 invoice.
    pub id_documento: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serie: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folio: Option<String>,
    /// Currency of the original PPD invoice (`MonedaDR`).
    pub moneda_dr: Currency,
    /// Units of `MonedaDR` per 1 unit of `MonedaP` (`EquivalenciaDR`). Defaults to `1` if same currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equivalencia_dr: Option<Decimal>,
    /// Installment number (`1..=999`).
    pub num_parcialidad: u16,
    /// Unpaid balance prior to this installment (`ImpSaldoAnt`).
    #[serde(with = "rust_decimal::serde::str")]
    pub imp_saldo_ant: Decimal,
    /// Amount applied in this installment (`ImpPagado`).
    #[serde(with = "rust_decimal::serde::str")]
    pub imp_pagado: Decimal,
    /// SAT `c_ObjetoImp` (`"01"` no objeto, `"02"` sí objeto de impuesto).
    pub objeto_imp_dr: String,
    /// Applicable taxes on this related document. When empty and `objeto_imp_dr == "02"`, defaults
    /// to standard 16% Mexican IVA (`002`, `Tasa`, `0.16`).
    #[serde(default)]
    pub taxes: Vec<Pagos20RelatedDocTax>,
}

/// A single payment entry (`pago20:Pago`) inside a CFDI 4.0 Complemento de Pago 2.0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pagos20PaymentEntry {
    pub fecha_pago: DateTime<Utc>,
    /// SAT `c_FormaPago` (e.g., `"03"` SPEI/transfer, `"02"` cheque, `"01"` cash). Cannot be `"99"`.
    pub forma_de_pago_p: String,
    pub moneda_p: Currency,
    /// Exchange rate in MXN per 1 unit of `moneda_p`. Defaults to `1` for `MXN`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tipo_cambio_p: Option<Decimal>,
    /// Payment total in `moneda_p`.
    #[serde(with = "rust_decimal::serde::str")]
    pub monto: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_operacion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfc_emisor_cta_ord: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nom_banco_ord_ext: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_ordenante: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfc_emisor_cta_ben: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cta_beneficiario: Option<String>,
    pub doctos_relacionados: Vec<Pagos20RelatedDocument>,
}

/// Request to emit a SAT CFDI 4.0 Complemento de Pago 2.0 (`TipoDeComprobante="P"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfdiPaymentSupplementRequest {
    pub receipt_id: String,
    pub series: String,
    pub folio: String,
    pub issue_datetime: DateTime<Utc>,
    pub seller: PartyTaxInfo,
    pub buyer: PartyTaxInfo,
    pub payments: Vec<Pagos20PaymentEntry>,
}

fn validate_sat_uuid(uuid_str: &str) -> ErpResult<String> {
    let norm = uuid_str.trim().to_ascii_uppercase();
    let re = Regex::new(
        r"^[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}$",
    )
    .expect("valid SAT UUID regex");
    if re.is_match(&norm) {
        Ok(norm)
    } else {
        Err(ErpError::Validation(format!(
            "invalid SAT fiscal UUID '{uuid_str}'"
        )))
    }
}

fn build_pagos20_cfdi_struct(
    req: &CfdiPaymentSupplementRequest,
    csd: &CsdCredentials,
) -> ErpResult<CfdiParsedData> {
    if req.payments.is_empty() {
        return Err(ErpError::Validation(
            "CFDI Pagos 2.0 requires at least one pago20:Pago entry".into(),
        ));
    }

    // Validate seller & buyer per CFDI 4.0 rules
    sat_catalogs::validate_rfc(&req.seller.tax_id)?;
    validate_mx_postal_code(&req.seller.postal_code)?;
    let emisor_regimen = req.seller.tax_regime.as_deref().unwrap_or("601");
    sat_catalogs::validate_regimen_fiscal(emisor_regimen)?;

    let is_foreign_buyer = !req.buyer.country_iso2.trim().eq_ignore_ascii_case("MX");
    let (
        receptor_rfc,
        receptor_domicilio_fiscal,
        receptor_residencia_fiscal,
        receptor_num_reg_id_trib,
        receptor_regimen,
    ) = if is_foreign_buyer {
        let sat_pais = sat_catalogs::iso2_to_sat_pais(&req.buyer.country_iso2)?;
        let buyer_id = req.buyer.tax_id.trim();
        let num_reg = if buyer_id.is_empty() || buyer_id.eq_ignore_ascii_case(FOREIGN_GENERIC_RFC) {
            None
        } else {
            Some(buyer_id.to_string())
        };
        let reg = req
            .buyer
            .tax_regime
            .as_deref()
            .filter(|r| sat_catalogs::REGIMEN_FISCAL.contains(r))
            .unwrap_or("616");
        (
            FOREIGN_GENERIC_RFC.to_string(),
            req.seller.postal_code.trim().to_string(),
            Some(sat_pais.to_string()),
            num_reg,
            reg.to_string(),
        )
    } else {
        sat_catalogs::validate_rfc(&req.buyer.tax_id)?;
        validate_mx_postal_code(&req.buyer.postal_code)?;
        let reg = req.buyer.tax_regime.as_deref().unwrap_or("601");
        sat_catalogs::validate_regimen_fiscal(reg)?;
        (
            req.buyer.tax_id.trim().to_ascii_uppercase(),
            req.buyer.postal_code.trim().to_string(),
            None,
            None,
            reg.to_string(),
        )
    };

    // Accumulators for pago20:Totales (all expressed in MXN, 2 decimals per t_ImporteMXN)
    let mut monto_total_pagos_mxn = Decimal::ZERO;
    let mut tot_ret_iva = Decimal::ZERO;
    let mut tot_ret_isr = Decimal::ZERO;
    let mut tot_ret_ieps = Decimal::ZERO;
    let mut tot_base_iva16 = Decimal::ZERO;
    let mut tot_imp_iva16 = Decimal::ZERO;
    let mut tot_base_iva8 = Decimal::ZERO;
    let mut tot_imp_iva8 = Decimal::ZERO;
    let mut tot_base_iva0 = Decimal::ZERO;
    let mut tot_imp_iva0 = Decimal::ZERO;
    let mut tot_base_iva_exento = Decimal::ZERO;
    let mut has_iva16 = false;
    let mut has_iva8 = false;
    let mut has_iva0 = false;
    let mut has_iva_exento = false;

    let rate_16 = Decimal::new(16, 2);
    let rate_08 = Decimal::new(8, 2);

    let mut parsed_pagos = Vec::with_capacity(req.payments.len());

    for payment in &req.payments {
        let forma = payment.forma_de_pago_p.trim();
        sat_catalogs::validate_forma_pago(forma)?;
        if forma == "99" {
            return Err(ErpError::Validation(
                "Pagos 2.0 FormaDePagoP cannot be '99' (Por definir)".into(),
            ));
        }
        if payment.monto <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "Pagos 2.0 Pago/@Monto must be greater than zero".into(),
            ));
        }
        if payment.doctos_relacionados.is_empty() {
            return Err(ErpError::Validation(
                "Pagos 2.0 Pago must reference at least one DoctoRelacionado".into(),
            ));
        }

        let (tc_p, tc_p_str) = if payment.moneda_p == Currency::MXN {
            (Decimal::ONE, Some("1".to_string()))
        } else {
            let tc = payment.tipo_cambio_p.ok_or_else(|| {
                ErpError::Validation(format!(
                    "Pagos 2.0 requires TipoCambioP when MonedaP is '{}'",
                    payment.moneda_p
                ))
            })?;
            if tc <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "Pagos 2.0 TipoCambioP must be positive".into(),
                ));
            }
            (tc, Some(format_tax_fixed(tc, 4)))
        };

        let monto_rounded = round_tax(payment.monto, 2);
        monto_total_pagos_mxn += round_tax(monto_rounded * tc_p, 2);

        let mut agg_ret_p: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut agg_tras_p: BTreeMap<(String, String, Option<String>), (Decimal, Decimal)> =
            BTreeMap::new();
        let mut sum_paid_in_moneda_p = Decimal::ZERO;
        let mut parsed_drs = Vec::with_capacity(payment.doctos_relacionados.len());

        for dr in &payment.doctos_relacionados {
            let id_doc = validate_sat_uuid(&dr.id_documento)?;
            if dr.num_parcialidad == 0 || dr.num_parcialidad > 999 {
                return Err(ErpError::Validation(format!(
                    "Pagos 2.0 NumParcialidad must be 1..=999, got {}",
                    dr.num_parcialidad
                )));
            }
            let saldo_ant = round_tax(dr.imp_saldo_ant, 2);
            let pagado = round_tax(dr.imp_pagado, 2);
            if saldo_ant <= Decimal::ZERO || pagado <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "Pagos 2.0 ImpSaldoAnt and ImpPagado must be positive".into(),
                ));
            }
            if pagado > saldo_ant {
                return Err(ErpError::Validation(format!(
                    "Pagos 2.0 ImpPagado ({pagado}) exceeds ImpSaldoAnt ({saldo_ant}) for {id_doc}"
                )));
            }
            let saldo_insoluto = round_tax(saldo_ant - pagado, 2);

            let (equiv_dr, equiv_dr_str) = if dr.moneda_dr == payment.moneda_p {
                (Decimal::ONE, Some("1".to_string()))
            } else {
                let eq = dr.equivalencia_dr.ok_or_else(|| {
                    ErpError::Validation(format!(
                        "Pagos 2.0 requires EquivalenciaDR when MonedaDR ({}) != MonedaP ({})",
                        dr.moneda_dr, payment.moneda_p
                    ))
                })?;
                if eq <= Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "Pagos 2.0 EquivalenciaDR must be positive".into(),
                    ));
                }
                (eq, Some(format_tax_fixed(eq, 6)))
            };

            sum_paid_in_moneda_p += round_tax(pagado / equiv_dr, 2);

            let objeto_imp_dr = dr.objeto_imp_dr.trim().to_string();
            sat_catalogs::validate_objeto_imp(&objeto_imp_dr)?;

            let mut retenciones_dr = Vec::new();
            let mut traslados_dr = Vec::new();

            if objeto_imp_dr == "02" {
                let default_taxes = [Pagos20RelatedDocTax {
                    impuesto: "002".into(),
                    tipo_factor: "Tasa".into(),
                    tasa_o_cuota: rate_16,
                    is_withholding: false,
                    base_override: None,
                    importe_override: None,
                }];
                let active_taxes: &[Pagos20RelatedDocTax] = if dr.taxes.is_empty() {
                    &default_taxes
                } else {
                    &dr.taxes
                };

                let mut net_factor = Decimal::ONE;
                for tax in active_taxes {
                    if tax.tipo_factor != "Exento" {
                        if tax.is_withholding {
                            net_factor -= tax.tasa_o_cuota;
                        } else {
                            net_factor += tax.tasa_o_cuota;
                        }
                    }
                }
                if net_factor <= Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "Pagos 2.0 net tax factor must be positive".into(),
                    ));
                }
                let derived_base = round_tax(pagado / net_factor, 2);

                for tax in active_taxes {
                    sat_catalogs::validate_impuesto(&tax.impuesto)?;
                    let base_dr = round_tax(tax.base_override.unwrap_or(derived_base), 2);
                    if base_dr <= Decimal::ZERO {
                        return Err(ErpError::Validation(
                            "Pagos 2.0 BaseDR must be greater than zero".into(),
                        ));
                    }
                    let base_p = round_tax(base_dr / equiv_dr, 2);

                    if tax.is_withholding {
                        let imp_dr = round_tax(
                            tax.importe_override
                                .unwrap_or_else(|| round_tax(base_dr * tax.tasa_o_cuota, 2)),
                            2,
                        );
                        let tasa_str = format_tax_fixed(tax.tasa_o_cuota, 6);
                        retenciones_dr.push(CfdiConceptoTax {
                            base: format_tax_fixed(base_dr, 2),
                            impuesto: tax.impuesto.clone(),
                            tipo_factor: tax.tipo_factor.clone(),
                            tasa_o_cuota: Some(tasa_str),
                            importe: Some(format_tax_fixed(imp_dr, 2)),
                        });
                        let imp_p = round_tax(imp_dr / equiv_dr, 2);
                        *agg_ret_p.entry(tax.impuesto.clone()).or_insert(Decimal::ZERO) += imp_p;
                    } else if tax.tipo_factor == "Exento" {
                        traslados_dr.push(CfdiConceptoTax {
                            base: format_tax_fixed(base_dr, 2),
                            impuesto: tax.impuesto.clone(),
                            tipo_factor: "Exento".into(),
                            tasa_o_cuota: None,
                            importe: None,
                        });
                        let entry = agg_tras_p
                            .entry((tax.impuesto.clone(), "Exento".into(), None))
                            .or_insert((Decimal::ZERO, Decimal::ZERO));
                        entry.0 += base_p;
                    } else {
                        let imp_dr = round_tax(
                            tax.importe_override
                                .unwrap_or_else(|| round_tax(base_dr * tax.tasa_o_cuota, 2)),
                            2,
                        );
                        let tasa_str = format_tax_fixed(tax.tasa_o_cuota, 6);
                        traslados_dr.push(CfdiConceptoTax {
                            base: format_tax_fixed(base_dr, 2),
                            impuesto: tax.impuesto.clone(),
                            tipo_factor: tax.tipo_factor.clone(),
                            tasa_o_cuota: Some(tasa_str.clone()),
                            importe: Some(format_tax_fixed(imp_dr, 2)),
                        });
                        let imp_p = round_tax(imp_dr / equiv_dr, 2);
                        let entry = agg_tras_p
                            .entry((
                                tax.impuesto.clone(),
                                tax.tipo_factor.clone(),
                                Some(tasa_str),
                            ))
                            .or_insert((Decimal::ZERO, Decimal::ZERO));
                        entry.0 += base_p;
                        entry.1 += imp_p;
                    }
                }
            }

            parsed_drs.push(CfdiPagos20DoctoRelacionado {
                id_documento: id_doc,
                serie: dr.serie.as_deref().filter(|s| !s.trim().is_empty()).map(str::to_string),
                folio: dr.folio.as_deref().filter(|s| !s.trim().is_empty()).map(str::to_string),
                moneda_dr: dr.moneda_dr.as_str().to_string(),
                equivalencia_dr: equiv_dr_str,
                num_parcialidad: dr.num_parcialidad.to_string(),
                imp_saldo_ant: format_tax_fixed(saldo_ant, 2),
                imp_pagado: format_tax_fixed(pagado, 2),
                imp_saldo_insoluto: format_tax_fixed(saldo_insoluto, 2),
                objeto_imp_dr,
                retenciones_dr,
                traslados_dr,
            });
        }

        if (monto_rounded - sum_paid_in_moneda_p).abs() > Decimal::new(1, 2) {
            return Err(ErpError::Validation(format!(
                "Pagos 2.0 Pago/@Monto ({monto_rounded}) does not match sum of related document ImpPagado ({sum_paid_in_moneda_p})"
            )));
        }

        let mut retenciones_p = Vec::new();
        for (imp, amt) in agg_ret_p {
            let amt_r = round_tax(amt, 2);
            retenciones_p.push(CfdiTopRetencion {
                impuesto: imp.clone(),
                importe: format_tax_fixed(amt_r, 2),
            });
            let amt_mxn = round_tax(amt_r * tc_p, 2);
            match imp.as_str() {
                "001" => tot_ret_isr += amt_mxn,
                "002" => tot_ret_iva += amt_mxn,
                "003" => tot_ret_ieps += amt_mxn,
                _ => {}
            }
        }

        let mut traslados_p = Vec::new();
        for ((imp, factor, tasa_opt), (base, amt)) in agg_tras_p {
            let base_r = round_tax(base, 2);
            let amt_r = round_tax(amt, 2);
            let base_mxn = round_tax(base_r * tc_p, 2);
            let amt_mxn = round_tax(amt_r * tc_p, 2);

            if factor == "Exento" {
                traslados_p.push(CfdiTopTraslado {
                    base: format_tax_fixed(base_r, 2),
                    impuesto: imp.clone(),
                    tipo_factor: factor,
                    tasa_o_cuota: None,
                    importe: None,
                });
                if imp == "002" {
                    has_iva_exento = true;
                    tot_base_iva_exento += base_mxn;
                }
            } else {
                traslados_p.push(CfdiTopTraslado {
                    base: format_tax_fixed(base_r, 2),
                    impuesto: imp.clone(),
                    tipo_factor: factor,
                    tasa_o_cuota: tasa_opt.clone(),
                    importe: Some(format_tax_fixed(amt_r, 2)),
                });
                if imp == "002" {
                    let parsed_rate = tasa_opt
                        .as_deref()
                        .and_then(|s| s.parse::<Decimal>().ok())
                        .unwrap_or(Decimal::ZERO);
                    if parsed_rate == rate_16 {
                        has_iva16 = true;
                        tot_base_iva16 += base_mxn;
                        tot_imp_iva16 += amt_mxn;
                    } else if parsed_rate == rate_08 {
                        has_iva8 = true;
                        tot_base_iva8 += base_mxn;
                        tot_imp_iva8 += amt_mxn;
                    } else if parsed_rate.is_zero() {
                        has_iva0 = true;
                        tot_base_iva0 += base_mxn;
                        tot_imp_iva0 += amt_mxn;
                    }
                }
            }
        }

        parsed_pagos.push(CfdiPagos20Pago {
            fecha_pago: payment.fecha_pago.format("%Y-%m-%dT%H:%M:%S").to_string(),
            forma_de_pago_p: forma.to_string(),
            moneda_p: payment.moneda_p.as_str().to_string(),
            tipo_cambio_p: tc_p_str,
            monto: format_tax_fixed(monto_rounded, 2),
            num_operacion: payment.num_operacion.clone(),
            rfc_emisor_cta_ord: payment.rfc_emisor_cta_ord.clone(),
            nom_banco_ord_ext: payment.nom_banco_ord_ext.clone(),
            cta_ordenante: payment.cta_ordenante.clone(),
            rfc_emisor_cta_ben: payment.rfc_emisor_cta_ben.clone(),
            cta_beneficiario: payment.cta_beneficiario.clone(),
            doctos_relacionados: parsed_drs,
            retenciones_p,
            traslados_p,
        });
    }

    let totales = CfdiPagos20Totales {
        total_retenciones_iva: (tot_ret_iva > Decimal::ZERO)
            .then(|| format_tax_fixed(tot_ret_iva, 2)),
        total_retenciones_isr: (tot_ret_isr > Decimal::ZERO)
            .then(|| format_tax_fixed(tot_ret_isr, 2)),
        total_retenciones_ieps: (tot_ret_ieps > Decimal::ZERO)
            .then(|| format_tax_fixed(tot_ret_ieps, 2)),
        total_traslados_base_iva16: has_iva16.then(|| format_tax_fixed(tot_base_iva16, 2)),
        total_traslados_impuesto_iva16: has_iva16.then(|| format_tax_fixed(tot_imp_iva16, 2)),
        total_traslados_base_iva8: has_iva8.then(|| format_tax_fixed(tot_base_iva8, 2)),
        total_traslados_impuesto_iva8: has_iva8.then(|| format_tax_fixed(tot_imp_iva8, 2)),
        total_traslados_base_iva0: has_iva0.then(|| format_tax_fixed(tot_base_iva0, 2)),
        total_traslados_impuesto_iva0: has_iva0.then(|| format_tax_fixed(tot_imp_iva0, 2)),
        total_traslados_base_iva_exento: has_iva_exento
            .then(|| format_tax_fixed(tot_base_iva_exento, 2)),
        monto_total_pagos: format_tax_fixed(monto_total_pagos_mxn, 2),
    };

    // Mandatory single Concepto for SAT CFDI 4.0 TipoDeComprobante="P"
    let pago_concepto = CfdiConceptoData {
        clave_prod_serv: "84111506".into(),
        no_identificacion: None,
        cantidad: "1".into(),
        clave_unidad: "ACT".into(),
        unidad: None,
        descripcion: "Pago".into(),
        valor_unitario: "0".into(),
        importe: "0".into(),
        descuento: None,
        objeto_imp: "01".into(),
        traslados: Vec::new(),
        retenciones: Vec::new(),
    };

    Ok(CfdiParsedData {
        version: "4.0".into(),
        serie: if req.series.trim().is_empty() {
            None
        } else {
            Some(req.series.trim().to_string())
        },
        folio: if req.folio.trim().is_empty() {
            None
        } else {
            Some(req.folio.trim().to_string())
        },
        fecha: req.issue_datetime.format("%Y-%m-%dT%H:%M:%S").to_string(),
        sello: String::new(),
        forma_pago: None,
        no_certificado: csd.no_certificado.clone(),
        certificado: csd.cert_der_b64.clone(),
        condiciones_de_pago: None,
        subtotal: "0".into(),
        descuento: None,
        moneda: "XXX".into(),
        tipo_cambio: None,
        total: "0".into(),
        tipo_de_comprobante: "P".into(),
        exportacion: "01".into(),
        metodo_pago: None,
        lugar_expedicion: req.seller.postal_code.trim().to_string(),
        confirmacion: None,

        emisor_rfc: req.seller.tax_id.trim().to_ascii_uppercase(),
        emisor_nombre: req.seller.legal_name.trim().to_string(),
        emisor_regimen: emisor_regimen.to_string(),
        emisor_fac_atr: None,

        receptor_rfc,
        receptor_nombre: req.buyer.legal_name.trim().to_string(),
        receptor_domicilio_fiscal,
        receptor_residencia_fiscal,
        receptor_num_reg_id_trib,
        receptor_regimen,
        receptor_uso_cfdi: "CP01".into(),

        conceptos: vec![pago_concepto],
        top_retenciones: Vec::new(),
        top_traslados: Vec::new(),
        total_impuestos_retenidos: None,
        total_impuestos_trasladados: None,
        pagos: Some(CfdiPagos20Data {
            version: "2.0".into(),
            totales,
            pagos: parsed_pagos,
        }),
    })
}

fn validate_pagos20_semantics(parsed: &CfdiParsedData, errors: &mut Vec<String>) {
    if parsed.tipo_de_comprobante != "P" {
        errors.push(format!(
            "[Pagos20] TipoDeComprobante must be 'P', got '{}'",
            parsed.tipo_de_comprobante
        ));
    }
    if parsed.subtotal != "0" || parsed.total != "0" {
        errors.push(format!(
            "[Pagos20] SubTotal ('{}') and Total ('{}') must both be '0'",
            parsed.subtotal, parsed.total
        ));
    }
    if parsed.moneda != "XXX" {
        errors.push(format!(
            "[Pagos20] Moneda must be 'XXX', got '{}'",
            parsed.moneda
        ));
    }
    if parsed.receptor_uso_cfdi != "CP01" {
        errors.push(format!(
            "[Pagos20] Receptor/@UsoCFDI must be 'CP01', got '{}'",
            parsed.receptor_uso_cfdi
        ));
    }
    if parsed.conceptos.len() != 1 {
        errors.push(format!(
            "[Pagos20] must contain exactly 1 Concepto, found {}",
            parsed.conceptos.len()
        ));
    } else {
        let c = &parsed.conceptos[0];
        if c.clave_prod_serv != "84111506"
            || c.clave_unidad != "ACT"
            || c.objeto_imp != "01"
            || c.descripcion != "Pago"
        {
            errors.push(format!(
                "[Pagos20] mandatory Concepto mismatch: ClaveProdServ='{}', ClaveUnidad='{}', ObjetoImp='{}', Descripcion='{}'",
                c.clave_prod_serv, c.clave_unidad, c.objeto_imp, c.descripcion
            ));
        }
    }

    let Some(pagos) = &parsed.pagos else {
        errors.push("[Pagos20] missing <pago20:Pagos> complemento".into());
        return;
    };
    if pagos.version != "2.0" {
        errors.push(format!(
            "[Pagos20] Pagos/@Version must be '2.0', got '{}'",
            pagos.version
        ));
    }
    if pagos.pagos.is_empty() {
        errors.push("[Pagos20] must contain at least one <pago20:Pago>".into());
        return;
    }

    let mut sum_monto_mxn = Decimal::ZERO;
    for (idx, p) in pagos.pagos.iter().enumerate() {
        if p.forma_de_pago_p == "99" {
            errors.push(format!("[Pagos20] Pago[{idx}] FormaDePagoP cannot be '99'"));
        }
        let Ok(monto) = p.monto.parse::<Decimal>() else {
            errors.push(format!("[Pagos20] Pago[{idx}] invalid Monto '{}'", p.monto));
            continue;
        };
        let tc = p
            .tipo_cambio_p
            .as_deref()
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ONE);
        sum_monto_mxn += round_tax(monto * tc, 2);

        let mut dr_sum_in_moneda_p = Decimal::ZERO;
        for (d_idx, dr) in p.doctos_relacionados.iter().enumerate() {
            let ant = dr.imp_saldo_ant.parse::<Decimal>();
            let pag = dr.imp_pagado.parse::<Decimal>();
            let ins = dr.imp_saldo_insoluto.parse::<Decimal>();
            let eq = dr
                .equivalencia_dr
                .as_deref()
                .and_then(|s| s.parse::<Decimal>().ok())
                .unwrap_or(Decimal::ONE);
            match (ant, pag, ins) {
                (Ok(a), Ok(pg), Ok(i)) => {
                    let expected_ins = round_tax(a - pg, 2);
                    if round_tax(i, 2) != expected_ins {
                        errors.push(format!(
                            "[Pagos20-Math] Pago[{idx}].DR[{d_idx}] ImpSaldoInsoluto ({i}) != ImpSaldoAnt ({a}) - ImpPagado ({pg}) = {expected_ins}"
                        ));
                    }
                    if eq > Decimal::ZERO {
                        dr_sum_in_moneda_p += round_tax(pg / eq, 2);
                    }
                }
                _ => {
                    errors.push(format!(
                        "[Pagos20-Math] Pago[{idx}].DR[{d_idx}] non-numeric balance/payment fields"
                    ));
                }
            }
        }
        if (round_tax(monto, 2) - round_tax(dr_sum_in_moneda_p, 2)).abs() > Decimal::new(1, 2) {
            errors.push(format!(
                "[Pagos20-Math] Pago[{idx}] Monto ({monto}) != sum(DoctoRelacionado.ImpPagado) ({dr_sum_in_moneda_p})"
            ));
        }
    }

    if let Ok(tot_pagos) = pagos.totales.monto_total_pagos.parse::<Decimal>() {
        if round_tax(tot_pagos, 2) != round_tax(sum_monto_mxn, 2) {
            errors.push(format!(
                "[Pagos20-Math] Totales/@MontoTotalPagos ({tot_pagos}) != sum(Pago.Monto * TipoCambioP) ({sum_monto_mxn})"
            ));
        }
    } else {
        errors.push(format!(
            "[Pagos20-Math] invalid Totales/@MontoTotalPagos '{}'",
            pagos.totales.monto_total_pagos
        ));
    }
}

// ============================================================================
// CFDI 4.0 Cancellation (CancelaCFD + XMLDSig + AcuseCancelacion)
// ============================================================================

/// Official SAT CFDI 4.0 cancellation reason codes (`c_MotivoCancelacion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CfdiCancellationMotivo {
    /// `"01"` — Comprobante emitido con errores con relación (requires `FolioSustitucion`).
    ErrorsWithRelation,
    /// `"02"` — Comprobante emitido con errores sin relación.
    ErrorsWithoutRelation,
    /// `"03"` — No se llevó a cabo la operación.
    OperationNotCarriedOut,
    /// `"04"` — Operación nominativa relacionada en la factura global.
    GlobalInvoiceNominative,
}

impl CfdiCancellationMotivo {
    pub fn code(self) -> &'static str {
        match self {
            Self::ErrorsWithRelation => "01",
            Self::ErrorsWithoutRelation => "02",
            Self::OperationNotCarriedOut => "03",
            Self::GlobalInvoiceNominative => "04",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ErrorsWithRelation => "Comprobante emitido con errores con relación",
            Self::ErrorsWithoutRelation => "Comprobante emitido con errores sin relación",
            Self::OperationNotCarriedOut => "No se llevó a cabo la operación",
            Self::GlobalInvoiceNominative => {
                "Operación nominativa relacionada en la factura global"
            }
        }
    }

    pub fn from_code(code: &str) -> ErpResult<Self> {
        match code.trim() {
            "01" => Ok(Self::ErrorsWithRelation),
            "02" => Ok(Self::ErrorsWithoutRelation),
            "03" => Ok(Self::OperationNotCarriedOut),
            "04" => Ok(Self::GlobalInvoiceNominative),
            other => Err(ErpError::Validation(format!(
                "invalid SAT CFDI cancellation Motivo '{other}': expected 01, 02, 03, or 04"
            ))),
        }
    }
}

/// Single CFDI fiscal UUID entry inside a [`CfdiCancellationRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfdiCancellationFolio {
    pub uuid: String,
    pub motivo: CfdiCancellationMotivo,
    /// Mandatory substitution CFDI UUID when `motivo == ErrorsWithRelation` (`"01"`); forbidden for
    /// Motivos `"02"`, `"03"`, and `"04"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folio_sustitucion: Option<String>,
}

/// Request to generate a signed SAT `CancelaCFD` (`<Cancelacion>`) XML payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfdiCancellationRequest {
    pub rfc_emisor: String,
    pub fecha: DateTime<Utc>,
    pub folios: Vec<CfdiCancellationFolio>,
}

/// Per-UUID status entry returned inside a SAT/PAC [`AcuseCancelacion`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcuseCancelacionFolio {
    pub uuid: String,
    /// SAT `EstatusUUID`: `"201"` (cancelled), `"202"` (already cancelled), etc.
    pub estatus_uuid: String,
    pub motivo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folio_sustitucion: Option<String>,
}

/// Dated PAC-signed cancellation acknowledgement (`<Acuse>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcuseCancelacion {
    pub rfc_emisor: String,
    pub fecha: String,
    pub folios: Vec<AcuseCancelacionFolio>,
    pub xml: String,
    pub digital_signature: String,
}

#[derive(Debug, Clone)]
struct ParsedCancelFolio {
    uuid: String,
    motivo: String,
    folio_sustitucion: Option<String>,
}

#[derive(Debug, Clone)]
struct ParsedCancelacion {
    rfc_emisor: String,
    fecha: String,
    folios: Vec<ParsedCancelFolio>,
}

fn validate_cancellation_request(req: &CfdiCancellationRequest) -> ErpResult<()> {
    sat_catalogs::validate_rfc(&req.rfc_emisor)?;
    if req.folios.is_empty() {
        return Err(ErpError::Validation(
            "CFDI cancellation request must contain at least one Folio UUID".into(),
        ));
    }
    for f in &req.folios {
        let uuid = validate_sat_uuid(&f.uuid)?;
        match f.motivo {
            CfdiCancellationMotivo::ErrorsWithRelation => {
                let sub = f
                    .folio_sustitucion
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "SAT Motivo '01' (ErrorsWithRelation) for UUID '{uuid}' requires a valid FolioSustitucion UUID"
                        ))
                    })?;
                let sub_norm = validate_sat_uuid(sub)?;
                if sub_norm == uuid {
                    return Err(ErpError::Validation(format!(
                        "FolioSustitucion '{sub_norm}' cannot equal the cancelled UUID '{uuid}'"
                    )));
                }
            }
            CfdiCancellationMotivo::ErrorsWithoutRelation
            | CfdiCancellationMotivo::OperationNotCarriedOut
            | CfdiCancellationMotivo::GlobalInvoiceNominative => {
                if f.folio_sustitucion
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    return Err(ErpError::Validation(format!(
                        "SAT Motivo '{}' must not carry FolioSustitucion for UUID '{uuid}'",
                        f.motivo.code()
                    )));
                }
            }
        }
    }
    Ok(())
}

fn sign_enveloped_xmldsig(
    unsigned_xml: &str,
    closing_tag: &str,
    csd: &CsdCredentials,
) -> ErpResult<(String, String)> {
    let insert_pos = unsigned_xml.rfind(closing_tag).ok_or_else(|| {
        ErpError::Validation(format!("missing closing tag '{closing_tag}' for XMLDSig"))
    })?;

    // Compute real SHA-256 digest over the canonical unsigned envelope
    let digest_bytes = Sha256::digest(unsigned_xml.as_bytes());
    let digest_b64 = BASE64.encode(digest_bytes);

    let signed_info = format!(
        "<ds:SignedInfo xmlns:ds=\"{XMLDSIG_NAMESPACE}\"><ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><ds:Reference URI=\"\"><ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/></ds:Transforms><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><ds:DigestValue>{digest_b64}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
    );

    let sig_value = csd.sign_sha256_base64(&signed_info)?;

    // Strip redundant xmlns:ds inside <ds:SignedInfo> when serialized inside <ds:Signature xmlns:ds="...">
    let signed_info_inner = signed_info.replacen(
        &format!("<ds:SignedInfo xmlns:ds=\"{XMLDSIG_NAMESPACE}\">"),
        "<ds:SignedInfo>",
        1,
    );

    let sig_block = format!(
        "  <ds:Signature xmlns:ds=\"{XMLDSIG_NAMESPACE}\">{signed_info_inner}<ds:SignatureValue>{}</ds:SignatureValue><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></ds:Signature>\n",
        escape_xml(&sig_value),
        escape_xml(&csd.cert_der_b64),
    );

    let mut out = String::with_capacity(unsigned_xml.len() + sig_block.len());
    out.push_str(&unsigned_xml[..insert_pos]);
    out.push_str(&sig_block);
    out.push_str(&unsigned_xml[insert_pos..]);
    Ok((out, sig_value))
}

fn build_signed_cancellation_xml(
    req: &CfdiCancellationRequest,
    csd: &CsdCredentials,
) -> ErpResult<(String, String)> {
    let fecha = req.fecha.format("%Y-%m-%dT%H:%M:%S").to_string();
    let rfc = req.rfc_emisor.trim().to_ascii_uppercase();

    let mut unsigned = String::with_capacity(1024);
    unsigned.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(
        unsigned,
        "<Cancelacion xmlns=\"{CANCELACION_NAMESPACE}\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" RfcEmisor=\"{}\" Fecha=\"{}\">",
        escape_xml(&rfc),
        escape_xml(&fecha)
    );
    unsigned.push_str("  <Folios>\n");
    for f in &req.folios {
        let uuid = f.uuid.trim().to_ascii_uppercase();
        let _ = write!(
            unsigned,
            "    <Folio UUID=\"{}\" Motivo=\"{}\"",
            escape_xml(&uuid),
            escape_xml(f.motivo.code())
        );
        if let Some(sub) = f.folio_sustitucion.as_deref().filter(|s| !s.trim().is_empty()) {
            let _ = write!(
                unsigned,
                " FolioSustitucion=\"{}\"",
                escape_xml(&sub.trim().to_ascii_uppercase())
            );
        }
        unsigned.push_str("/>\n");
    }
    unsigned.push_str("  </Folios>\n</Cancelacion>\n");

    sign_enveloped_xmldsig(&unsigned, "</Cancelacion>", csd)
}

fn build_signed_acuse_xml(
    rfc_emisor: &str,
    fecha: &str,
    folios: &[AcuseCancelacionFolio],
    pac_csd: &CsdCredentials,
) -> ErpResult<(String, String)> {
    let mut unsigned = String::with_capacity(1024);
    unsigned.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(
        unsigned,
        "<Acuse xmlns=\"{CANCELACION_NAMESPACE}\" RfcEmisor=\"{}\" Fecha=\"{}\">",
        escape_xml(rfc_emisor),
        escape_xml(fecha)
    );
    for f in folios {
        unsigned.push_str("  <Folios>\n");
        let _ = writeln!(unsigned, "    <UUID>{}</UUID>", escape_xml(&f.uuid));
        let _ = writeln!(
            unsigned,
            "    <EstatusUUID>{}</EstatusUUID>",
            escape_xml(&f.estatus_uuid)
        );
        unsigned.push_str("  </Folios>\n");
    }
    unsigned.push_str("</Acuse>\n");

    sign_enveloped_xmldsig(&unsigned, "</Acuse>", pac_csd)
}

fn extract_tag_slice<'a>(xml: &'a str, open_prefix: &str, close_tag: &str) -> Option<&'a str> {
    let start = xml.find(open_prefix)?;
    let end = xml[start..].find(close_tag)? + start + close_tag.len();
    Some(&xml[start..end])
}

fn extract_tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_string())
}

fn verify_enveloped_xmldsig(xml: &str, _closing_tag: &str) -> ErpResult<bool> {
    let Some(sig_slice) = extract_tag_slice(xml, "<ds:Signature", "</ds:Signature>") else {
        return Ok(false);
    };
    let Some(signed_info_slice) = extract_tag_slice(sig_slice, "<ds:SignedInfo", "</ds:SignedInfo>")
    else {
        return Ok(false);
    };
    let Some(expected_digest) = extract_tag_text(signed_info_slice, "ds:DigestValue") else {
        return Ok(false);
    };
    let Some(sig_value) = extract_tag_text(sig_slice, "ds:SignatureValue") else {
        return Ok(false);
    };
    let Some(cert_b64) = extract_tag_text(sig_slice, "ds:X509Certificate") else {
        return Ok(false);
    };

    // Strip the exact enveloped <ds:Signature> block (including surrounding line indentation + newline)
    let sig_start = xml.find("<ds:Signature").unwrap();
    let line_start = xml[..sig_start]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let sig_end = sig_start + sig_slice.len();
    let after_end = if xml[sig_end..].starts_with('\n') {
        sig_end + 1
    } else {
        sig_end
    };

    let mut stripped = String::with_capacity(xml.len() - (after_end - line_start));
    stripped.push_str(&xml[..line_start]);
    stripped.push_str(&xml[after_end..]);

    let actual_digest = BASE64.encode(Sha256::digest(stripped.as_bytes()));
    if actual_digest != expected_digest {
        return Ok(false);
    }

    let canonical_signed_info = if signed_info_slice.contains("xmlns:ds=") {
        signed_info_slice.to_string()
    } else {
        signed_info_slice.replacen(
            "<ds:SignedInfo>",
            &format!("<ds:SignedInfo xmlns:ds=\"{XMLDSIG_NAMESPACE}\">"),
            1,
        )
    };

    verify_csd_signature(&canonical_signed_info, &sig_value, &cert_b64)
}

fn parse_cancellation_xml(xml: &str) -> ErpResult<ParsedCancelacion> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut rfc_emisor = String::new();
    let mut fecha = String::new();
    let mut folios = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let attrs = collect_attrs(&e);
                match local.as_str() {
                    "Cancelacion" => {
                        rfc_emisor = attrs.get("RfcEmisor").cloned().unwrap_or_default();
                        fecha = attrs.get("Fecha").cloned().unwrap_or_default();
                    }
                    "Folio" => {
                        folios.push(ParsedCancelFolio {
                            uuid: attrs.get("UUID").cloned().unwrap_or_default(),
                            motivo: attrs.get("Motivo").cloned().unwrap_or_default(),
                            folio_sustitucion: attrs.get("FolioSustitucion").cloned(),
                        });
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ErpError::Validation(format!(
                    "malformed Cancelacion XML at {}: {e}",
                    reader.error_position()
                )));
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(ParsedCancelacion {
        rfc_emisor,
        fecha,
        folios,
    })
}

/// Validates a SAT `CancelaCFD` (`<Cancelacion>`) XML request: verifies W3C XMLDSig schema via
/// `xmllint --nonet`, RFC, Motivo rules (`01`..`04`, mandatory `FolioSustitucion` for `01`),
/// SHA-256 enveloped digest, and OpenSSL RSA-SHA256 signature verification.
pub fn verify_cancellation_xml(xml: &str) -> ErpResult<ValidationReport> {
    let mut errors = Vec::new();

    match parse_cancellation_xml(xml) {
        Err(e) => errors.push(format!("[Cancelacion-Parse] {e}")),
        Ok(parsed) => {
            if let Err(e) = sat_catalogs::validate_rfc(&parsed.rfc_emisor) {
                errors.push(format!("[Cancelacion] {e}"));
            }
            if parsed.fecha.trim().is_empty() {
                errors.push("[Cancelacion] missing @Fecha attribute".into());
            }
            if parsed.folios.is_empty() {
                errors.push("[Cancelacion] must contain at least one <Folio>".into());
            }
            for f in &parsed.folios {
                let uuid_ok = validate_sat_uuid(&f.uuid);
                if let Err(e) = &uuid_ok {
                    errors.push(format!("[Cancelacion] {e}"));
                }
                match CfdiCancellationMotivo::from_code(&f.motivo) {
                    Err(e) => errors.push(format!("[Cancelacion] {e}")),
                    Ok(CfdiCancellationMotivo::ErrorsWithRelation) => {
                        match f.folio_sustitucion.as_deref().filter(|s| !s.trim().is_empty()) {
                            None => errors.push(format!(
                                "[Cancelacion] Motivo '01' requires FolioSustitucion for UUID '{}'",
                                f.uuid
                            )),
                            Some(sub) => {
                                if let Err(e) = validate_sat_uuid(sub) {
                                    errors.push(format!("[Cancelacion] invalid FolioSustitucion: {e}"));
                                } else if let Ok(u) = &uuid_ok {
                                    if sub.trim().eq_ignore_ascii_case(u) {
                                        errors.push(format!(
                                            "[Cancelacion] FolioSustitucion cannot equal cancelled UUID '{u}'"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    Ok(_) => {
                        if f.folio_sustitucion
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                        {
                            errors.push(format!(
                                "[Cancelacion] Motivo '{}' forbids FolioSustitucion for UUID '{}'",
                                f.motivo, f.uuid
                            ));
                        }
                    }
                }
            }
        }
    }

    // Validate <ds:Signature> against official vendored W3C xmldsig-core-schema.xsd via xmllint --nonet
    if let Some(sig_slice) = extract_tag_slice(xml, "<ds:Signature", "</ds:Signature>") {
        let sig_doc = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{sig_slice}\n");
        let it_dir = schemas_dir().join("it");
        let xsd_outcome = validate_xsd(
            sig_doc.as_bytes(),
            &it_dir.join("xmldsig-core-schema.xsd"),
            &it_dir.join("catalog.xml"),
        )?;
        if !xsd_outcome.valid {
            for e in xsd_outcome.errors {
                errors.push(format!("[XMLDSig-XSD] {e}"));
            }
        }
    } else {
        errors.push("[XMLDSig] missing <ds:Signature> element".into());
    }

    // Cryptographic SHA-256 Digest + OpenSSL RSA-SHA256 verification
    match verify_enveloped_xmldsig(xml, "</Cancelacion>") {
        Ok(true) => {}
        Ok(false) => errors.push(
            "[XMLDSig] enveloped SHA-256 digest or RSA-SHA256 signature verification failed".into(),
        ),
        Err(e) => errors.push(format!("[XMLDSig] verification error: {e}")),
    }

    Ok(ValidationReport {
        valid: errors.is_empty(),
        validator: "xmllint-xsd:xmldsig-core-schema.xsd+sat-cancelacion+openssl-rsa-sha256".into(),
        errors,
        warnings: Vec::new(),
    })
}

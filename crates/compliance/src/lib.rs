//! Real, official-schema-validated statutory tax & e-invoicing compliance crate (`bomcad-compliance`)
//! for **US**, **Germany & EU**, **France**, **Italy**, and **Mexico**.
//!
//! Built directly on [`bomcad_erp_core::CompliancePack`] and [`bomcad_erp_core::EInvoiceTransport`]:
//! - [`us_tax`]: US multi-state destination-based sales tax, nexus registry, CSV rate-table loader,
//!   buyer exemption certificates, structured filing returns, and JSON compliance artifact + validator.
//! - [`de_eu`]: German USt (19%/7%), EU intra-community B2B reverse charge (`AE`), non-EU exports (`G`),
//!   XRechnung 3.0 & Peppol BIS 3.0 OASIS UBL 2.1 XML, GoBD / GDPdU audit export (`index.xml` + UTF-8 CSVs),
//!   validated offline by `xmllint` against vendored official OASIS UBL 2.1 XSDs, EN 16931 ISO Schematron,
//!   and `gdpdu-01-08-2002.dtd`.
//! - [`fr_facturx`]: French TVA (20%/10%/5.5%/2.1%, EU reverse charge `AE`, export `G`), SIREN/SIRET/TVA
//!   checksums, Factur-X 1.07 / ZUGFeRD 2.3 EN 16931 CII XML (`CrossIndustryInvoice_100pD16B.xsd` +
//!   `Factur-X_EN16931.xsd`), and 18-column DGFiP FEC (*Fichier des Écritures Comptables*) generator & validator.
//! - [`it_fatturapa`]: Italian IVA (22%/10%/5%/4%, SDI `Natura` `N1`..`N7`, EU reverse charge `N6.x`,
//!   export `N3.1`), Partita IVA / Codice Fiscale / `CodiceDestinatario` validation, and FatturaPA v1.2.2
//!   XML (`FPR12` / `FPA12`) validated offline against official SDI `Schema_del_file_xml_FatturaPA_v1.2.2.xsd`.
//! - [`mx_cfdi`]: Mexico SAT CFDI 4.0 XML, embedded SAT catalogs, IVA & retenciones, Complemento de Pago
//!   2.0 (`TipoDeComprobante="P"`, `pago20:Pagos`), CFDI Cancellation (`CancelaCFD` Motivos `01`..`04` +
//!   XMLDSig + `AcuseCancelacion`), official Annex 20 `cadena original`, real OpenSSL RSA-2048 test CSD
//!   signing & verification, and pluggable [`MockPacTransport`] timbrado (`TimbreFiscalDigital` 1.1),
//!   validated offline by `xmllint` against vendored official SAT `cfdv40.xsd`, `Pagos20.xsd`,
//!   `catPagos.xsd`, `catCFDI.xsd`, `tdCFDI.xsd`, and `TimbreFiscalDigitalv11.xsd`.

pub mod de_eu;
pub mod fr_facturx;
pub mod it_fatturapa;
pub mod mx_cfdi;
pub mod us_tax;
pub mod xml_util;

use std::collections::BTreeMap;

use bomcad_erp_core::{CompliancePack, ErpError, ErpResult};

pub use de_eu::{
    DeEuCompliancePack, DeSellerPaymentConfig, EuEInvoiceProfile, GobdAccountRow, GobdExportBundle,
    GobdExportRequest, GobdPartnerRow, GobdStockMovementRow,
};
pub use fr_facturx::{
    FEC_HEADERS, FacturXProfile, FecExportBundle, FecExportRequest, FecJournalMetadata,
    FrFacturXPack, FrSellerConfig, compute_fr_vat_id_from_siren, generate_fec_export,
    validate_fec_export, validate_fr_vat_id, validate_siren, validate_siret,
};
pub use it_fatturapa::{
    FATTURAPA_FOREIGN_SDI_CODE, FATTURAPA_PEC_FALLBACK_SDI_CODE, FatturaPaFormat, ItFatturaPaPack,
    ItSellerConfig, VALID_SDI_NATURA_CODES, is_valid_sdi_natura, natura_legal_reference,
    validate_codice_destinatario, validate_codice_fiscale, validate_partita_iva,
};
pub use mx_cfdi::{
    AcuseCancelacion, AcuseCancelacionFolio, CfdiCancellationFolio, CfdiCancellationMotivo,
    CfdiCancellationRequest, CfdiPaymentSupplementRequest, CsdCredentials, MockPacTransport,
    MxCfdiPack, MxWithholdingTax, Pagos20PaymentEntry, Pagos20RelatedDocTax,
    Pagos20RelatedDocument, sat_catalogs, validate_acuse_cancelacion_xml, verify_cancellation_xml,
    verify_csd_signature,
};
pub use us_tax::{
    DEFAULT_US_RATE_TABLE_CSV, ExemptionCertificate, ExemptionKind, NexusConfig, NexusType,
    StateNexus, UsJurisdictionFilingLine, UsRateTable, UsSalesTaxArtifact, UsSalesTaxPack,
    UsSalesTaxReturn, UsTaxRateEntry,
};

/// Registry mapping ISO jurisdiction codes (`"US"`, `"DE"`, `"FR"`, `"IT"`, `"MX"`, ...) to live
/// [`CompliancePack`] implementations.
#[derive(Default)]
pub struct ComplianceRegistry {
    packs: BTreeMap<String, Box<dyn CompliancePack>>,
}

impl ComplianceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, pack: Box<dyn CompliancePack>) {
        let code = pack.jurisdiction_code().trim().to_ascii_uppercase();
        self.packs.insert(code, pack);
    }

    pub fn get(&self, jurisdiction_code: &str) -> ErpResult<&dyn CompliancePack> {
        let code = jurisdiction_code.trim().to_ascii_uppercase();
        self.packs
            .get(&code)
            .map(|b| b.as_ref())
            .ok_or_else(|| ErpError::NotFound(format!("no compliance pack registered for '{code}'")))
    }

    pub fn jurisdictions(&self) -> Vec<&str> {
        self.packs.keys().map(String::as_str).collect()
    }
}

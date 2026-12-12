//! Real, official-schema-validated statutory tax & e-invoicing compliance crate (`bomcad-compliance`)
//! for **US**, **Germany & EU**, and **Mexico**.
//!
//! Built directly on [`bomcad_erp_core::CompliancePack`] and [`bomcad_erp_core::EInvoiceTransport`]:
//! - [`us_tax`]: US multi-state destination-based sales tax, nexus registry, CSV rate-table loader,
//!   buyer exemption certificates, structured filing returns, and JSON compliance artifact + validator.
//! - [`de_eu`]: German USt (19%/7%), EU intra-community B2B reverse charge (`AE`), non-EU exports (`G`),
//!   XRechnung 3.0 & Peppol BIS 3.0 OASIS UBL 2.1 XML, GoBD / GDPdU audit export (`index.xml` + UTF-8 CSVs),
//!   validated offline by `xmllint` against vendored official OASIS UBL 2.1 XSDs, EN 16931 ISO Schematron,
//!   and `gdpdu-01-08-2002.dtd`.
//! - [`mx_cfdi`]: Mexico SAT CFDI 4.0 XML, embedded SAT catalogs, IVA & retenciones, official Annex 20
//!   `cadena original`, real OpenSSL RSA-2048 X.509 test CSD signing & verification, pluggable
//!   [`MockPacTransport`] timbrado (`TimbreFiscalDigital` 1.1), validated offline by `xmllint` against
//!   vendored official SAT `cfdv40.xsd`, `catCFDI.xsd`, `tdCFDI.xsd`, and `TimbreFiscalDigitalv11.xsd`.

pub mod de_eu;
pub mod mx_cfdi;
pub mod us_tax;
pub mod xml_util;

use std::collections::BTreeMap;

use bomcad_erp_core::{CompliancePack, ErpError, ErpResult};

pub use de_eu::{
    DeEuCompliancePack, DeSellerPaymentConfig, EuEInvoiceProfile, GobdAccountRow, GobdExportBundle,
    GobdExportRequest, GobdPartnerRow, GobdStockMovementRow,
};
pub use mx_cfdi::{
    CsdCredentials, MockPacTransport, MxCfdiPack, MxWithholdingTax, sat_catalogs,
    verify_csd_signature,
};
pub use us_tax::{
    DEFAULT_US_RATE_TABLE_CSV, ExemptionCertificate, ExemptionKind, NexusConfig, NexusType,
    StateNexus, UsJurisdictionFilingLine, UsRateTable, UsSalesTaxArtifact, UsSalesTaxPack,
    UsSalesTaxReturn, UsTaxRateEntry,
};

/// Registry mapping ISO jurisdiction codes (`"US"`, `"DE"`, `"MX"`, ...) to live [`CompliancePack`]
/// implementations.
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

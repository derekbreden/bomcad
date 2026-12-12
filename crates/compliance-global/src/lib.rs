//! Global statutory e-invoicing compliance packs (`bomcad-compliance-global`) validated against
//! real, vendored official schemas:
//!
//! - [`br_nfe`]: **Brazil SEFAZ NF-e 4.00** (`jurisdiction_code = "BR"`): real CNPJ mod-11
//!   validation, IBGE UF/municipality codes, 44-digit Chave de Acesso mod-11 generator & verifier,
//!   Brazilian ICMS/IPI/PIS/COFINS/CFOP/NCM tax engine, XMLDSig `<Signature>` signed with an
//!   OpenSSL RSA-2048 X.509 test A1 certificate (`verify_nfe_signature`), [`MockSefazTransport`]
//!   authorization into `<nfeProc>` / `<protNFe>` (`cStat=100`, `nProt`), and offline validation
//!   via `xmllint --nonet --noout --schema` against official SEFAZ PL_009 `nfe_v4.00.xsd` and
//!   `procNFe_v4.00.xsd`.
//! - [`in_gst`]: **India NIC GST e-Invoice v1.1** (`jurisdiction_code = "IN"`): real 15-character
//!   GSTIN format & GSTN mod-36 check-character validation, automatic intra-state (`CGST+SGST`) vs.
//!   inter-state (`IGST`) vs. export (`EXPWOP`) calculation, real NIC v1.1 JSON Schema validation
//!   via `jsonschema`, `SHA-256` IRN computation, and [`MockNicIrpTransport`] OpenSSL RSA-2048
//!   RS256 JWT signing & verification (`SignedInvoice` + `SignedQRCode`).

pub mod br_nfe;
pub mod in_gst;
pub mod util;

pub use br_nfe::{
    BrNfePack, BrOperationKind, ChaveAcessoParts, DEFAULT_NCM, DEFAULT_SP_IE, IBGE_STATES,
    IbgeState, MockSefazTransport, NFE_NAMESPACE, NFE_VERSION, XMLDSIG_NAMESPACE,
    compute_chave_dv, compute_cnpj_with_check_digits, generate_chave_acesso, iso2_to_bacen_country,
    lookup_ibge_state, lookup_ibge_state_by_code, normalize_cnpj, resolve_ibge_municipality,
    resolve_icms_rate, validate_cnpj, validate_ncm, verify_chave_acesso, verify_nfe_signature,
};
pub use in_gst::{
    DEFAULT_HSN_CODE, EXPORT_BUYER_GSTIN, EXPORT_STATE_CODE, IN_STATES, InGstPack, InSupplyKind,
    InState, MockNicIrpTransport, NIC_EINVOICE_VERSION, NicIrpRegisteredEnvelope,
    compute_gstin_check_char, compute_irn, indian_financial_year, lookup_in_state,
    make_valid_gstin, sign_rs256_jwt, unit_to_gst_uqc, validate_gstin, validate_hsn,
    verify_rs256_jwt,
};
pub use util::{DigestAlgorithm, RsaX509Credentials, XmlLintOutcome};

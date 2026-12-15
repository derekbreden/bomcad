use std::collections::BTreeMap;
use std::str::FromStr;

use bomcad_compliance::{
    CfdiCancellationFolio, CfdiCancellationMotivo, CfdiCancellationRequest,
    CfdiPaymentSupplementRequest, ComplianceRegistry, CsdCredentials, DeEuCompliancePack,
    FEC_HEADERS, FacturXProfile, FatturaPaFormat, FecExportRequest, FecJournalMetadata,
    FrFacturXPack, ItFatturaPaPack, MockPacTransport, MxCfdiPack, NexusConfig, Pagos20PaymentEntry,
    Pagos20RelatedDocTax, Pagos20RelatedDocument, UsRateTable, UsSalesTaxPack,
    compute_fr_vat_id_from_siren, sat_catalogs, validate_codice_destinatario,
    validate_codice_fiscale, validate_fec_export, validate_fr_vat_id, validate_partita_iva,
    validate_siren, validate_siret, verify_cancellation_xml, verify_csd_signature,
};
use bomcad_erp_core::{
    CompanyCode, ComplianceArtifact, CompliancePack, Currency, EInvoiceTransport, FiscalPeriod,
    InvoiceKind, JournalEntry, JournalLine, PartId, PartyTaxInfo, TaxInvoice, TaxInvoiceLine, Unit,
};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;

mod france;
mod germany;
mod italy;
mod mexico_cancellations;
mod mexico_invoices;
mod mexico_payments;
mod registry;
mod shared_rules;
mod united_states;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).expect("valid decimal literal")
}

fn dt(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, min, s).unwrap()
}

fn mx_seller() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "BOMCAD MANUFACTURA MEXICO SA DE CV".into(),
        tax_id: "BMM200101AB1".into(),
        country_iso2: "MX".into(),
        postal_code: "64000".into(),
        state: "NL".into(),
        city: "Monterrey".into(),
        street: "Av. Constitucion 1500".into(),
        tax_regime: Some("601".into()),
        email: Some("facturacion@bomcad-mx.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn mx_buyer() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "AUTOMOTRIZ DEL NORTE SA DE CV".into(),
        tax_id: "ANO150512CD9".into(),
        country_iso2: "MX".into(),
        postal_code: "66220".into(),
        state: "NL".into(),
        city: "San Pedro Garza Garcia".into(),
        street: "Calzada del Valle 400".into(),
        tax_regime: Some("601".into()),
        email: Some("cxp@automotriz-norte.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn fr_seller() -> PartyTaxInfo {
    // SIREN 732829320 (Luhn valid), FR key = (12 + 3*(732829320 % 97)) % 97 = 44 -> FR44732829320
    PartyTaxInfo {
        legal_name: "BOMCAD Precision France SAS".into(),
        tax_id: "FR44732829320".into(),
        country_iso2: "FR".into(),
        postal_code: "75008".into(),
        state: "IDF".into(),
        city: "Paris".into(),
        street: "25 Rue du Faubourg Saint-Honore".into(),
        tax_regime: None,
        email: Some("facturation@bomcad-fr.example".into()),
        electronic_address: Some("facturation@bomcad-fr.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

fn fr_buyer() -> PartyTaxInfo {
    // SIREN 552100554 (Luhn valid): check key = (12 + 3*(552100554 % 97)) % 97 = 32 -> FR32552100554
    let vat = compute_fr_vat_id_from_siren("552100554").unwrap();
    PartyTaxInfo {
        legal_name: "Aeronautique Lyon Composants SAS".into(),
        tax_id: vat,
        country_iso2: "FR".into(),
        postal_code: "69002".into(),
        state: "ARA".into(),
        city: "Lyon".into(),
        street: "14 Rue de la Republique".into(),
        tax_regime: None,
        email: Some("ap@aero-lyon.example".into()),
        electronic_address: Some("ap@aero-lyon.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

fn de_buyer() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "Rheinmetall Maschinenbau GmbH".into(),
        tax_id: "DE298765432".into(),
        country_iso2: "DE".into(),
        postal_code: "40476".into(),
        state: "NW".into(),
        city: "Duesseldorf".into(),
        street: "Rheinmetall Platz 1".into(),
        tax_regime: None,
        email: Some("rechnungen@rhein-mb.example".into()),
        electronic_address: Some("rechnungen@rhein-mb.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

fn it_seller() -> PartyTaxInfo {
    // Valid Italian Partita IVA: 12345670157 (office 015 Milan, check digit 7)
    PartyTaxInfo {
        legal_name: "BOMCAD Meccanica Italia S.r.l.".into(),
        tax_id: "IT12345670157".into(),
        country_iso2: "IT".into(),
        postal_code: "20121".into(),
        state: "MI".into(),
        city: "Milano".into(),
        street: "Via Monte Napoleone 12".into(),
        tax_regime: Some("RF01".into()),
        email: Some("fatturazione@bomcad-it.example".into()),
        electronic_address: Some("SUBM70N".into()),
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn it_buyer() -> PartyTaxInfo {
    // Valid Italian Partita IVA: 09876540155 (office 015 Milan, check digit 5)
    PartyTaxInfo {
        legal_name: "Automazione Industriale Torino S.p.A.".into(),
        tax_id: "IT09876540155".into(),
        country_iso2: "IT".into(),
        postal_code: "10121".into(),
        state: "TO".into(),
        city: "Torino".into(),
        street: "Corso Vittorio Emanuele II 44".into(),
        tax_regime: None,
        email: Some("fatture@automazione-to.pec.it".into()),
        electronic_address: Some("SUBM70N".into()),
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn us_buyer() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "Heartland Robotics Corp".into(),
        tax_id: "47-9876543".into(),
        country_iso2: "US".into(),
        postal_code: "68102".into(),
        state: "NE".into(),
        city: "Omaha".into(),
        street: "1500 Dodge St".into(),
        tax_regime: None,
        email: Some("ap@heartland-robotics.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn de_seller() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "BOMCAD Industrietechnik GmbH".into(),
        tax_id: "DE123456789".into(),
        country_iso2: "DE".into(),
        postal_code: "80331".into(),
        state: "BY".into(),
        city: "Muenchen".into(),
        street: "Marienplatz 10".into(),
        tax_regime: None,
        email: Some("billing@bomcad-de.example".into()),
        electronic_address: Some("billing@bomcad-de.example".into()),
        electronic_scheme: Some("EM".into()),
        exemption_certificate: None,
    }
}

fn de_domestic_invoice(
    invoice_id: &str,
    category: &str,
    qty: Decimal,
    unit_price: Decimal,
) -> TaxInvoice {
    TaxInvoice {
        invoice_id: invoice_id.into(),
        company: CompanyCode::new("DE01"),
        series: "DE".into(),
        folio: "8001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: dt(2026, 7, 10, 10, 0, 0),
        due_date: NaiveDate::from_ymd_opt(2026, 8, 9).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: de_seller(),
        buyer: de_buyer(),
        payment_terms: "30 Tage netto".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("P3-PART-01"),
            description: "Industrial Valve Assembly".into(),
            quantity: qty,
            unit: Unit::Ea,
            unit_price,
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: category.into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    }
}

fn resign_mx_cfdi_xml(xml: &str, csd: &CsdCredentials) -> String {
    let cadena = MxCfdiPack::build_cadena_original_from_xml(xml)
        .expect("reconstruct cadena original from tampered CFDI");
    let new_sello = csd.sign_sha256_base64(&cadena).expect("sign tampered CFDI");
    let marker = "Sello=\"";
    let start = xml.find(marker).expect("Sello attribute") + marker.len();
    let end = xml[start..].find('"').expect("closing quote") + start;
    format!("{}{new_sello}{}", &xml[..start], &xml[end..])
}

fn wrap_base64_lines(b64: &str, width: usize) -> String {
    let mut out = String::with_capacity(b64.len() + b64.len() / width * 5);
    for (idx, chunk) in b64.as_bytes().chunks(width).enumerate() {
        if idx > 0 {
            out.push_str("\n    ");
        }
        out.push_str(std::str::from_utf8(chunk).unwrap());
    }
    out
}

fn replace_xml_attr_value(xml: &str, attr_name: &str, new_val: &str) -> String {
    let needle = format!("{attr_name}=\"");
    let start = xml.find(&needle).expect("attribute present") + needle.len();
    let end = xml[start..].find('"').expect("closing quote") + start;
    format!("{}{}{}", &xml[..start], new_val, &xml[end..])
}

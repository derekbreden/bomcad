use super::*;

#[test]
fn mx_cfdi_cancellation_motivos_01_to_04_signed_xmldsig_pac_acuse_and_negative_guards() {
    let pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();

    let orig_uuid = "A1B2C3D4-E5F6-4789-ABCD-0123456789AB";
    let subst_uuid = "F9E8D7C6-B5A4-4321-9876-FEDCBA987654";
    let uuid_m02 = "11111111-2222-4333-8444-555555555555";
    let uuid_m03 = "22222222-3333-4444-8555-666666666666";
    let uuid_m04 = "33333333-4444-4555-8666-777777777777";

    // 1. Motivo 01 (ErrorsWithRelation) WITH mandatory FolioSustitucion
    let req_01 = CfdiCancellationRequest {
        rfc_emisor: "BMM200101AB1".into(),
        fecha: dt(2026, 6, 20, 11, 15, 0),
        folios: vec![CfdiCancellationFolio {
            uuid: orig_uuid.into(),
            motivo: CfdiCancellationMotivo::ErrorsWithRelation,
            folio_sustitucion: Some(subst_uuid.into()),
        }],
    };
    let cancel_art_01 = pack.generate_cancellation(&req_01).unwrap();
    let cancel_xml_01 = String::from_utf8(cancel_art_01.content.clone()).unwrap();
    assert!(cancel_xml_01.contains("Motivo=\"01\""));
    assert!(cancel_xml_01.contains(&format!("FolioSustitucion=\"{subst_uuid}\"")));
    assert!(cancel_xml_01.contains("<ds:Signature"));
    assert!(cancel_art_01.validation.as_ref().unwrap().valid);

    // First PAC cancellation -> EstatusUUID="201" + valid PAC XMLDSig on Acuse
    let acuse_01 = pac.cancel_cfdi(&cancel_art_01).unwrap();
    assert_eq!(acuse_01.rfc_emisor, "BMM200101AB1");
    assert_eq!(acuse_01.folios.len(), 1);
    assert_eq!(acuse_01.folios[0].uuid, orig_uuid);
    assert_eq!(acuse_01.folios[0].estatus_uuid, "201");
    assert_eq!(acuse_01.folios[0].motivo, "01");
    assert_eq!(
        acuse_01.folios[0].folio_sustitucion.as_deref(),
        Some(subst_uuid)
    );
    assert!(acuse_01.xml.contains("<EstatusUUID>201</EstatusUUID>"));
    assert!(pac.verify_acuse_signature(&acuse_01).unwrap());

    // Duplicate PAC cancellation of the same UUID -> EstatusUUID="202" (previamente cancelado)
    let acuse_01_dup = pac.cancel_cfdi(&cancel_art_01).unwrap();
    assert_eq!(acuse_01_dup.folios[0].estatus_uuid, "202");
    assert!(acuse_01_dup.xml.contains("<EstatusUUID>202</EstatusUUID>"));

    // 2. Motivos 02, 03, and 04 in a multi-folio signed cancellation request
    let req_02_04 = CfdiCancellationRequest {
        rfc_emisor: "BMM200101AB1".into(),
        fecha: dt(2026, 6, 20, 11, 20, 0),
        folios: vec![
            CfdiCancellationFolio {
                uuid: uuid_m02.into(),
                motivo: CfdiCancellationMotivo::ErrorsWithoutRelation,
                folio_sustitucion: None,
            },
            CfdiCancellationFolio {
                uuid: uuid_m03.into(),
                motivo: CfdiCancellationMotivo::OperationNotCarriedOut,
                folio_sustitucion: None,
            },
            CfdiCancellationFolio {
                uuid: uuid_m04.into(),
                motivo: CfdiCancellationMotivo::GlobalInvoiceNominative,
                folio_sustitucion: None,
            },
        ],
    };
    let cancel_art_02 = pack.generate_cancellation(&req_02_04).unwrap();
    assert!(cancel_art_02.validation.as_ref().unwrap().valid);
    let acuse_02 = pac.cancel_cfdi(&cancel_art_02).unwrap();
    assert_eq!(acuse_02.folios.len(), 3);
    assert!(acuse_02.folios.iter().all(|f| f.estatus_uuid == "201"));

    // 3. Negative guard: Motivo 01 WITHOUT FolioSustitucion MUST be rejected!
    let bad_req_01 = CfdiCancellationRequest {
        rfc_emisor: "BMM200101AB1".into(),
        fecha: dt(2026, 6, 20, 11, 30, 0),
        folios: vec![CfdiCancellationFolio {
            uuid: "44444444-5555-4666-8777-888888888888".into(),
            motivo: CfdiCancellationMotivo::ErrorsWithRelation,
            folio_sustitucion: None,
        }],
    };
    let err = pack
        .generate_cancellation(&bad_req_01)
        .expect_err("Motivo 01 without FolioSustitucion must fail");
    assert!(err.to_string().contains("FolioSustitucion"));

    // 4. Negative guard: Tampered cancellation XML (stripped FolioSustitucion) rejected by verifier & PAC!
    let tampered_cancel_xml =
        cancel_xml_01.replace(&format!(" FolioSustitucion=\"{subst_uuid}\""), "");
    let tampered_report = verify_cancellation_xml(&tampered_cancel_xml).unwrap();
    assert!(!tampered_report.valid);
    assert!(
        tampered_report
            .errors
            .iter()
            .any(|e| e.contains("FolioSustitucion"))
    );
    assert!(tampered_report.errors.iter().any(|e| e.contains("XMLDSig")));
    let tampered_art = ComplianceArtifact {
        content: tampered_cancel_xml.into_bytes(),
        ..cancel_art_01
    };
    assert!(pac.cancel_cfdi(&tampered_art).is_err());
}

#[test]
fn mx_cancellation_and_acuse_reject_same_line_and_comment_injection() {
    // (A) Injecting a forged <Folio .../> on the SAME line immediately before <ds:Signature in a
    //     signed <Cancelacion> must fail verify_cancellation_xml and MockPacTransport::cancel_cfdi.
    // (B) Injecting a forged <Folios>...</Folios> on the SAME line immediately before <ds:Signature
    //     in a PAC-signed <Acuse> must fail verify_acuse_signature.
    // (C) Commented-out <ds:Signature> decoys and malformed <Cancelacion> XML must be rejected.
    let pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();

    let legit_uuid = "11111111-2222-3333-4444-555555555555";
    let forged_uuid = "DEADBEEF-CAFE-BABE-FACE-999999999999";

    let cancel_art = pack
        .generate_cancellation(&CfdiCancellationRequest {
            rfc_emisor: "BMM200101AB1".into(),
            fecha: dt(2026, 6, 20, 12, 0, 0),
            folios: vec![CfdiCancellationFolio {
                uuid: legit_uuid.into(),
                motivo: CfdiCancellationMotivo::ErrorsWithoutRelation,
                folio_sustitucion: None,
            }],
        })
        .expect("generate baseline cancellation");
    assert!(cancel_art.validation.as_ref().unwrap().valid);

    let orig_cancel_xml = String::from_utf8(cancel_art.content.clone()).unwrap();

    // Attack A1: Same-line injection immediately before <ds:Signature in <Cancelacion>
    let injected_cancel_xml = orig_cancel_xml.replacen(
        "<ds:Signature",
        &format!("<Folios><Folio UUID=\"{forged_uuid}\" Motivo=\"02\"/></Folios><ds:Signature"),
        1,
    );
    let rep_a1 = verify_cancellation_xml(&injected_cancel_xml).unwrap();
    assert!(
        !rep_a1.valid,
        "same-line forged <Folio> before <ds:Signature MUST fail verify_cancellation_xml"
    );
    assert!(
        rep_a1.errors.iter().any(|e| e.contains("[XMLDSig]")),
        "expected [XMLDSig] error, got {:?}",
        rep_a1.errors
    );
    let injected_cancel_art = ComplianceArtifact {
        content: injected_cancel_xml.into_bytes(),
        ..cancel_art.clone()
    };
    assert!(
        pac.cancel_cfdi(&injected_cancel_art).is_err(),
        "MockPacTransport::cancel_cfdi MUST reject same-line forged <Cancelacion>"
    );

    // Attack A2: Same-line injection with bare <Folio/> right before <ds:Signature
    let injected_cancel_bare = orig_cancel_xml.replacen(
        "<ds:Signature",
        &format!("<Folio UUID=\"{forged_uuid}\" Motivo=\"02\"/><ds:Signature"),
        1,
    );
    assert!(
        !verify_cancellation_xml(&injected_cancel_bare)
            .unwrap()
            .valid,
        "same-line bare <Folio/> injection before <ds:Signature MUST fail"
    );

    // Attack A3: Commented-out valid <ds:Signature> before a corrupted live <ds:Signature>
    let sig_start = orig_cancel_xml.find("<ds:Signature").unwrap();
    let sig_end = orig_cancel_xml.find("</ds:Signature>").unwrap() + "</ds:Signature>".len();
    let orig_sig = &orig_cancel_xml[sig_start..sig_end];
    let bad_sig = orig_sig.replacen("<ds:SignatureValue>", "<ds:SignatureValue>AAAA", 1);
    let comment_sig_cancel = format!(
        "{}<!-- {orig_sig} -->{bad_sig}{}",
        &orig_cancel_xml[..sig_start],
        &orig_cancel_xml[sig_end..]
    );
    assert!(
        !verify_cancellation_xml(&comment_sig_cancel).unwrap().valid,
        "commented-out valid <ds:Signature> decoy MUST NOT rescue tampered live <ds:Signature>"
    );

    // Attack A4: Malformed XML inside <Cancelacion> caught by xmllint --nonet --noout -
    let malformed_cancel = orig_cancel_xml.replacen("</Folios>", "</Folios><unclosed>", 1);
    let malformed_rep = verify_cancellation_xml(&malformed_cancel).unwrap();
    assert!(!malformed_rep.valid);
    assert!(
        malformed_rep
            .errors
            .iter()
            .any(|e| e.contains("[Cancelacion-XML]")),
        "expected [Cancelacion-XML] well-formedness error from xmllint, got {:?}",
        malformed_rep.errors
    );

    // Attack B1: Same-line injection immediately before <ds:Signature in PAC-signed <Acuse>
    let acuse = pac
        .cancel_cfdi(&cancel_art)
        .expect("legitimate cancel_cfdi");
    assert!(pac.verify_acuse_signature(&acuse).unwrap());

    let mut forged_acuse = acuse.clone();
    forged_acuse.xml = acuse.xml.replacen(
        "<ds:Signature",
        &format!(
            "<Folios><UUID>{forged_uuid}</UUID><EstatusUUID>201</EstatusUUID></Folios><ds:Signature"
        ),
        1,
    );
    assert!(
        !pac.verify_acuse_signature(&forged_acuse).unwrap(),
        "same-line forged <Folios> before <ds:Signature in <Acuse> MUST fail verify_acuse_signature"
    );

    // Attack B2: Commented-out valid <ds:Signature> decoy on <Acuse>
    let ac_sig_start = acuse.xml.find("<ds:Signature").unwrap();
    let ac_sig_end = acuse.xml.find("</ds:Signature>").unwrap() + "</ds:Signature>".len();
    let ac_orig_sig = &acuse.xml[ac_sig_start..ac_sig_end];
    let ac_bad_sig = ac_orig_sig.replacen("<ds:SignatureValue>", "<ds:SignatureValue>AAAA", 1);
    let mut comment_acuse = acuse.clone();
    comment_acuse.xml = format!(
        "{}<!-- {ac_orig_sig} -->{ac_bad_sig}{}",
        &acuse.xml[..ac_sig_start],
        &acuse.xml[ac_sig_end..]
    );
    assert!(
        !pac.verify_acuse_signature(&comment_acuse).unwrap(),
        "commented-out valid <ds:Signature> decoy on <Acuse> MUST fail verify_acuse_signature"
    );
}

#[test]
fn mx_cancelacion_enforces_xmlns_fecha_and_folios_nesting() {
    // Real-signed <Cancelacion> payloads missing xmlns="http://cancelacfd.sat.gob.mx", having
    // malformed @Fecha ("NOT-A-DATE"), or lacking the <Folios> wrapper around <Folio> MUST be
    // rejected by verify_cancellation_xml and MxCfdiPack::validate_artifact.
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use bomcad_compliance::{CsdCredentials, xml_util::canonicalize_xml_c14n};
    use sha2::{Digest, Sha256};

    let csd = CsdCredentials::generate_rsa2048("BMM200101AB1", "TEST", "30001000000500003416")
        .expect("generate test CSD");
    let sign_xml = |unsigned: &str, default_ns_sig: bool| -> String {
        let c14n = canonicalize_xml_c14n(unsigned).expect("c14n unsigned");
        let digest = BASE64.encode(Sha256::digest(&c14n));
        let (signed_info_for_c14n, sig_block_fn): (String, Box<dyn Fn(&str) -> String>) =
            if default_ns_sig {
                let si = format!(
                    "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\"><CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><Reference URI=\"\"><Transforms><Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></Transforms><DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><DigestValue>{digest}</DigestValue></Reference></SignedInfo>"
                );
                let si_inner = si.replacen(
                    "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
                    "<SignedInfo>",
                    1,
                );
                let cert = csd.cert_der_b64.clone();
                (
                    si,
                    Box::new(move |sv: &str| {
                        format!(
                            "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<SignatureValue>{sv}</SignatureValue><KeyInfo><X509Data><X509Certificate>{cert}</X509Certificate></X509Data></KeyInfo></Signature>"
                        )
                    }),
                )
            } else {
                let si = format!(
                    "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\"><ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><ds:Reference URI=\"\"><ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><ds:Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></ds:Transforms><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
                );
                let si_inner = si.replacen(
                    "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">",
                    "<ds:SignedInfo>",
                    1,
                );
                let cert = csd.cert_der_b64.clone();
                (
                    si,
                    Box::new(move |sv: &str| {
                        format!(
                            "<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<ds:SignatureValue>{sv}</ds:SignatureValue><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{cert}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></ds:Signature>"
                        )
                    }),
                )
            };
        let c14n_si = canonicalize_xml_c14n(&signed_info_for_c14n).expect("c14n SignedInfo");
        let sig_val = csd
            .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
            .expect("sign SignedInfo");
        let pos = unsigned.rfind("</Cancelacion>").unwrap();
        format!(
            "{}{}{}",
            &unsigned[..pos],
            sig_block_fn(&sig_val),
            &unsigned[pos..]
        )
    };

    let uuid = "11111111-2222-3333-4444-555555555555";
    let mx_pack = MxCfdiPack::new();

    // 1. Exact repro: missing xmlns, invalid Fecha, unwrapped <Folio> — validly signed!
    let bad_all = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion RfcEmisor=\"BMM200101AB1\" Fecha=\"NOT-A-DATE\"><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Cancelacion>\n"
        ),
        false,
    );
    let rep_all = mx_pack
        .validate_artifact(&ComplianceArtifact {
            format: "mx-cfdi-cancelacion-xml".into(),
            filename: "cancel.xml".into(),
            mime_type: "application/xml".into(),
            content: bad_all.into_bytes(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        })
        .unwrap();
    assert!(
        !rep_all.valid,
        "malformed signed Cancelacion MUST be rejected"
    );
    assert!(
        rep_all.errors.iter().any(|e| e.contains("xmlns")),
        "expected missing xmlns error, got {:?}",
        rep_all.errors
    );
    assert!(
        rep_all.errors.iter().any(|e| e.contains("Fecha")),
        "expected invalid Fecha error, got {:?}",
        rep_all.errors
    );
    assert!(
        rep_all.errors.iter().any(|e| e.contains("<Folios>")),
        "expected unwrapped <Folio> nesting error, got {:?}",
        rep_all.errors
    );

    // 2. Individual failure checks: missing xmlns alone, bad Fecha alone, unwrapped Folio alone.
    let no_xmlns = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><Folios><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Folios></Cancelacion>\n"
        ),
        false,
    );
    assert!(!verify_cancellation_xml(&no_xmlns).unwrap().valid);

    let bad_fecha = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-99-99T99:99:99\"><Folios><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Folios></Cancelacion>\n"
        ),
        false,
    );
    assert!(!verify_cancellation_xml(&bad_fecha).unwrap().valid);

    let unwrapped_folio = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Cancelacion>\n"
        ),
        false,
    );
    assert!(!verify_cancellation_xml(&unwrapped_folio).unwrap().valid);

    // 3. Valid <Cancelacion> using unprefixed default-namespace <Signature xmlns="...xmldsig#">
    //    preceded by an XML comment decoy <!--<ds:Signature>not-real</ds:Signature>--> passes!
    let default_ns_valid = sign_xml(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><!--<ds:Signature>not-real</ds:Signature>--><Folios><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Folios></Cancelacion>\n"
        ),
        true,
    );
    let rep_valid = verify_cancellation_xml(&default_ns_valid).unwrap();
    assert!(
        rep_valid.valid,
        "valid Cancelacion with default-ns <Signature> and comment decoy must pass, got {:?}",
        rep_valid.errors
    );
}

#[test]
fn mx_cancelacion_and_acuse_verify_root_declared_xmlns_ds_and_custom_prefix() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use bomcad_compliance::{AcuseCancelacion, CsdCredentials, xml_util::canonicalize_xml_c14n};
    use sha2::{Digest, Sha256};

    let csd = CsdCredentials::generate_rsa2048("BMM200101AB1", "TEST", "30001000000500003416")
        .expect("generate test CSD");
    let uuid = "11111111-2222-3333-4444-555555555555";

    let sign_with_root_prefix = |unsigned: &str, closing_tag: &str, prefix: &str| -> String {
        let c14n = canonicalize_xml_c14n(unsigned).expect("c14n unsigned");
        let digest = BASE64.encode(Sha256::digest(&c14n));
        let si_for_c14n = format!(
            "<{prefix}:SignedInfo xmlns:{prefix}=\"http://www.w3.org/2000/09/xmldsig#\">\
             <{prefix}:CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>\
             <{prefix}:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/>\
             <{prefix}:Reference URI=\"\">\
             <{prefix}:Transforms>\
             <{prefix}:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/>\
             <{prefix}:Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>\
             </{prefix}:Transforms>\
             <{prefix}:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/>\
             <{prefix}:DigestValue>{digest}</{prefix}:DigestValue>\
             </{prefix}:Reference>\
             </{prefix}:SignedInfo>"
        );
        let c14n_si = canonicalize_xml_c14n(&si_for_c14n).expect("c14n SignedInfo");
        let sig_val = csd
            .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
            .expect("sign SignedInfo");
        let si_inner = si_for_c14n.replacen(
            &format!("<{prefix}:SignedInfo xmlns:{prefix}=\"http://www.w3.org/2000/09/xmldsig#\">"),
            &format!("<{prefix}:SignedInfo>"),
            1,
        );
        // NOTE: NO xmlns:{prefix} on <{prefix}:Signature> — it is inherited from the root element!
        let sig_block = format!(
            "<{prefix}:Signature>{si_inner}<{prefix}:SignatureValue>{sig_val}</{prefix}:SignatureValue><{prefix}:KeyInfo><{prefix}:X509Data><{prefix}:X509Certificate>{}</{prefix}:X509Certificate></{prefix}:X509Data></{prefix}:KeyInfo></{prefix}:Signature>",
            csd.cert_der_b64
        );
        let pos = unsigned.rfind(closing_tag).unwrap();
        format!("{}{sig_block}{}", &unsigned[..pos], &unsigned[pos..])
    };

    let pac = MockPacTransport::new();
    for prefix in ["ds", "sig"] {
        // 1. <Cancelacion> with xmlns:{prefix} declared on root element
        let cancel_unsigned = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cancelacion xmlns=\"http://cancelacfd.sat.gob.mx\" xmlns:{prefix}=\"http://www.w3.org/2000/09/xmldsig#\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><Folios><Folio UUID=\"{uuid}\" Motivo=\"02\"/></Folios></Cancelacion>\n"
        );
        let cancel_xml = sign_with_root_prefix(&cancel_unsigned, "</Cancelacion>", prefix);
        let cancel_rep = verify_cancellation_xml(&cancel_xml).unwrap();
        assert!(
            cancel_rep.valid,
            "<Cancelacion> with root-declared xmlns:{prefix} MUST pass verification, got {:?}",
            cancel_rep.errors
        );

        // 2. <Acuse> with xmlns:{prefix} declared on root element
        let acuse_unsigned = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" xmlns:{prefix}=\"http://www.w3.org/2000/09/xmldsig#\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-10T12:00:00\"><Folios><UUID>{uuid}</UUID><EstatusUUID>201</EstatusUUID></Folios></Acuse>\n"
        );
        let acuse_xml = sign_with_root_prefix(&acuse_unsigned, "</Acuse>", prefix);
        let acuse = AcuseCancelacion {
            rfc_emisor: "BMM200101AB1".into(),
            fecha: "2026-07-10T12:00:00".into(),
            folios: Vec::new(),
            xml: acuse_xml,
            digital_signature: String::new(),
        };
        assert!(
            pac.verify_acuse_signature(&acuse).unwrap(),
            "<Acuse> with root-declared xmlns:{prefix} MUST verify via MockPacTransport"
        );
    }
}

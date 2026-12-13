//! Printable Certificate of Conformance (CoC) PDF generator (`render_coc_pdf`)
//! integrating serialized lot genealogy, BOMCAD 3D `fit` clearance proof measurements (mm),
//! and physical QA inspection records from `bomcad-quality`.

use bomcad_erp_core::{LotId, PartId, Qty, Revision, SerialNo, WbsId};
use bomcad_quality::{CheckVerdict, DigitalCheckKind, InspectionRecord, InspectionVerdict};
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{format_fixed, format_qty, PartyAddress, PdfError, PdfResult};

/// Frozen as-built component lot/serial consumed during assembly of a serialized unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsBuiltComponentLot {
    pub bom_position: String,
    pub part_id: PartId,
    pub revision: Revision,
    pub description: String,
    pub lot_id: LotId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_serial_no: Option<SerialNo>,
    pub supplier_or_plant: String,
    pub quantity: Qty,
}

/// Quality Assurance authority sign-off block on the Certificate of Conformance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QaSignOff {
    pub qa_engineer_name: String,
    pub qa_title: String,
    pub inspector_id: String,
    pub signed_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_standard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atex_or_cert_ref: Option<String>,
}

/// Complete payload for generating a serialized Certificate of Conformance PDF.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CertificateOfConformanceData {
    pub certificate_id: String,
    pub issue_date: NaiveDate,
    pub serial_no: SerialNo,
    pub part_id: PartId,
    pub part_description: String,
    pub revision: Revision,
    pub work_order_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    pub manufacturer: PartyAddress,
    pub customer: PartyAddress,
    pub as_built_genealogy: Vec<AsBuiltComponentLot>,
    /// Physical + BOMCAD digital CAD (`fit`/`rule`/`print`) inspection records proving conformance.
    pub inspections: Vec<InspectionRecord>,
    pub conformance_statement: String,
    pub qa_sign_off: QaSignOff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_uri_override: Option<String>,
    #[serde(default = "default_a4")]
    pub page_size_a4: bool,
}

fn default_a4() -> bool {
    true
}

/// Validates Honest Certificate of Conformance invariants prior to PDF generation.
///
/// Refuses (`Err(PdfError::InvalidInput)`) if:
/// - `certificate_id`, `serial_no`, or QA authority sign-off (`qa_engineer_name` / `inspector_id`) is empty;
/// - `inspections` contains zero recorded physical measurements (`measurements.is_empty()` across all records);
/// - any inspection record lacks an explicit `inspector_id` or valid `inspected_at` date.
pub fn validate_coc_doc(data: &CertificateOfConformanceData) -> PdfResult<()> {
    if data.certificate_id.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "certificate_id cannot be empty".into(),
        ));
    }
    if data.serial_no.0.trim().is_empty() {
        return Err(PdfError::InvalidInput("serial_no cannot be empty".into()));
    }
    if data.qa_sign_off.qa_engineer_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "honest CoC gate: qa_sign_off.qa_engineer_name cannot be empty".into(),
        ));
    }
    if data.qa_sign_off.inspector_id.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "honest CoC gate: qa_sign_off.inspector_id cannot be empty".into(),
        ));
    }
    if !(1970..=2999).contains(&data.qa_sign_off.signed_date.year()) {
        return Err(PdfError::InvalidInput(format!(
            "honest CoC gate: qa_sign_off.signed_date '{}' is not a valid calendar date",
            data.qa_sign_off.signed_date
        )));
    }

    let total_physical: usize = data
        .inspections
        .iter()
        .map(|rec| rec.measurements.len())
        .sum();
    if total_physical == 0 {
        return Err(PdfError::InvalidInput(
            "honest CoC gate: cannot render Certificate of Conformance without recorded physical inspection measurements".into(),
        ));
    }

    for rec in &data.inspections {
        if rec.inspector_id.trim().is_empty() {
            return Err(PdfError::InvalidInput(format!(
                "honest CoC gate: inspection '{}' lacks an explicit inspector_id",
                rec.id
            )));
        }
        if !(1970..=2999).contains(&rec.inspected_at.year()) {
            return Err(PdfError::InvalidInput(format!(
                "honest CoC gate: inspection '{}' lacks a valid inspection date ({})",
                rec.id, rec.inspected_at
            )));
        }
    }

    Ok(())
}

/// Resolves the quality-standard header badge honestly: never stamps `ISO 9001` / `ISO 9001:2015`
/// unless the certifying company explicitly supplies its certification number in `atex_or_cert_ref`.
pub fn resolved_quality_standard_badge(qa: &QaSignOff) -> Option<String> {
    let std_label = qa.quality_standard.as_deref()?.trim();
    if std_label.is_empty() {
        return None;
    }
    let lower = std_label.to_ascii_lowercase();
    let claims_iso_9001 = lower.contains("iso 9001") || lower.contains("iso9001");
    let has_cert_number = qa
        .atex_or_cert_ref
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if claims_iso_9001 && !has_cert_number {
        return None;
    }
    Some(std_label.to_string())
}

/// Renders a Certificate of Conformance PDF for a serialized industrial unit including
/// shipped `SerialNo`, frozen as-built component lot genealogy, BOMCAD 3D `fit` clearance
/// proof measurements (mm), physical QA inspection measurements, pass/fail badges,
/// QA sign-off block, Code128 serial barcode, and verification QR code.
pub fn render_coc_pdf(data: &CertificateOfConformanceData) -> PdfResult<Vec<u8>> {
    validate_coc_doc(data)?;

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let all_inspections_pass = !data.inspections.is_empty()
        && data
            .inspections
            .iter()
            .all(|r| r.verdict == InspectionVerdict::Pass);
    let any_inspection_fail = data
        .inspections
        .iter()
        .any(|r| r.verdict == InspectionVerdict::Fail);

    let (overall_label, overall_style) = if any_inspection_fail {
        ("NON-CONFORMANT · FAIL", BadgeStyle::Fail)
    } else if all_inspections_pass {
        ("CONFORMANT · PASS", BadgeStyle::Pass)
    } else {
        ("PENDING QA VERIFICATION", BadgeStyle::Warn)
    };

    let mut meta = DocumentMeta::new(
        format!("Certificate of Conformance {} (S/N {})", data.certificate_id, data.serial_no),
        format!(
            "CoC {} · S/N {} · Part {} Rev {} · {}",
            data.certificate_id, data.serial_no, data.part_id, data.revision, data.manufacturer.name
        ),
    );
    meta.subject = format!(
        "Certificate of Conformance for Serial {}",
        data.serial_no
    );
    meta.author = data.manufacturer.name.clone();
    meta.header_eyebrow = Some(data.manufacturer.name.clone());
    meta.show_barcode = true;

    let mut doc = PdfDocument::new(page_size, meta);

    let qr_uri = data.qr_uri_override.clone().unwrap_or_else(|| {
        format!(
            "bomcad://coc/{}?sn={}",
            data.certificate_id, data.serial_no
        )
    });
    let subtitle = format!(
        "Serialized Unit S/N {} · Part {} Rev {} — {}",
        data.serial_no, data.part_id, data.revision, data.part_description
    );

    let wbs_badge = data.wbs_id.as_ref().map(|w| format!("WBS: {w}"));
    let std_badge = resolved_quality_standard_badge(&data.qa_sign_off);
    let mut badges: Vec<(&str, BadgeStyle)> = vec![(overall_label, overall_style)];
    if let Some(ref wb) = wbs_badge {
        badges.push((wb.as_str(), BadgeStyle::Teal));
    }
    if let Some(ref sb) = std_badge {
        badges.push((sb.as_str(), BadgeStyle::Neutral));
    }

    doc.draw_header_banner(
        "CERTIFICATE OF CONFORMANCE",
        &data.certificate_id,
        &subtitle,
        &badges,
        Some(&qr_uri),
        Some(data.serial_no.as_str()),
    )?;

    // Key serialized asset metadata strip.
    let git_short = data
        .git_commit
        .as_deref()
        .map(|s| s.chars().take(12).collect::<String>())
        .unwrap_or_else(|| "-".into());
    doc.draw_kv_strip(&[
        ("Shipped Serial No.", data.serial_no.0.clone()),
        ("Part / Revision", format!("{} Rev {}", data.part_id, data.revision)),
        ("Work Order", data.work_order_id.clone()),
        (
            "Sales Order / PO",
            format!(
                "{} / {}",
                data.sales_order_id.as_deref().unwrap_or("-"),
                data.customer_po.as_deref().unwrap_or("-")
            ),
        ),
        ("Issue Date", data.issue_date.to_string()),
        ("CAD Git Commit", git_short),
    ]);

    doc.draw_two_column_cards(
        "Manufacturer / Certifying Facility",
        &data.manufacturer.display_lines(),
        "Customer / Shipped To",
        &data.customer.display_lines(),
    );

    // 1. Frozen As-Built Component Lot Genealogy.
    doc.draw_section_heading("Frozen As-Built Component Lot Genealogy");
    let gen_cols = vec![
        TableColumn::new("Pos", 34.0, Align::Center),
        TableColumn::new("Part ID", 82.0, Align::Left),
        TableColumn::new("Rev", 30.0, Align::Center),
        TableColumn::new("Component Description", 136.0, Align::Left),
        TableColumn::new("Lot / Batch ID", 84.0, Align::Left),
        TableColumn::new("Child Serial", 74.0, Align::Left),
        TableColumn::new("Source", 54.0, Align::Left),
        TableColumn::new("Qty", 42.0, Align::Right),
    ];
    let mut gen_rows = Vec::with_capacity(data.as_built_genealogy.len());
    for c in &data.as_built_genealogy {
        gen_rows.push(TableRow::new(vec![
            CellContent::Monospace(c.bom_position.clone()),
            CellContent::Monospace(c.part_id.0.clone()),
            CellContent::Monospace(c.revision.0.clone()),
            CellContent::Text(c.description.clone()),
            CellContent::Monospace(c.lot_id.0.clone()),
            CellContent::Monospace(
                c.child_serial_no
                    .as_ref()
                    .map(|s| s.0.clone())
                    .unwrap_or_else(|| "-".into()),
            ),
            CellContent::Text(c.supplier_or_plant.clone()),
            CellContent::Monospace(format!("{} {}", format_qty(c.quantity.value), c.quantity.unit.code())),
        ]));
    }
    doc.draw_table(&gen_cols, &gen_rows);

    // 2. BOMCAD 3D Digital CAD Verification (`fit` clearance proof in mm, `rule`, `print`).
    let mut digital_rows = Vec::new();
    for rec in &data.inspections {
        for dc in &rec.digital_checks {
            let kind_str = match dc.kind {
                DigitalCheckKind::Fit => "3D FIT",
                DigitalCheckKind::Rule => "CAD RULE",
                DigitalCheckKind::Print => "PRINT",
            };
            let unit_label = dc.unit.map(|u| u.code()).unwrap_or("mm");
            let measured_str = dc
                .measured_value
                .map(|v| format!("{} {unit_label}", format_fixed(v, 3)))
                .unwrap_or_else(|| "-".into());
            let limits_str = match (dc.limit_min, dc.limit_max) {
                (Some(lo), Some(hi)) => {
                    format!("[{}, {}] {unit_label}", format_fixed(lo, 3), format_fixed(hi, 3))
                }
                (Some(lo), None) => format!(">= {} {unit_label}", format_fixed(lo, 3)),
                (None, Some(hi)) => format!("<= {} {unit_label}", format_fixed(hi, 3)),
                (None, None) => "-".into(),
            };
            let (badge_txt, badge_style) = match dc.verdict {
                CheckVerdict::Pass => ("PASS", BadgeStyle::Pass),
                CheckVerdict::Warn => ("WARN", BadgeStyle::Warn),
                CheckVerdict::Fail => ("FAIL", BadgeStyle::Fail),
            };
            let commit = dc
                .git_commit
                .as_deref()
                .or(rec.git_commit.as_deref())
                .map(|c| c.chars().take(8).collect::<String>())
                .unwrap_or_else(|| "-".into());

            digital_rows.push(TableRow::new(vec![
                CellContent::Monospace(dc.check_id.clone()),
                CellContent::Bold(kind_str.into()),
                CellContent::Text(if dc.notes.is_empty() {
                    dc.name.clone()
                } else {
                    format!("{}\n{}", dc.name, dc.notes)
                }),
                CellContent::Monospace(measured_str),
                CellContent::Monospace(limits_str),
                CellContent::Monospace(commit),
                CellContent::Badge(badge_txt.into(), badge_style),
            ]));
        }
    }

    if !digital_rows.is_empty() {
        doc.draw_section_heading("BOMCAD 3D Digital CAD Fit Clearance & Engineering Proofs");
        let dc_cols = vec![
            TableColumn::new("Check ID", 82.0, Align::Left),
            TableColumn::new("Kind", 48.0, Align::Center),
            TableColumn::new("Verification Check / Notes", 156.0, Align::Left),
            TableColumn::new("Measured", 64.0, Align::Right),
            TableColumn::new("Spec Limits", 86.0, Align::Right),
            TableColumn::new("Commit", 48.0, Align::Center),
            TableColumn::new("Verdict", 52.0, Align::Center),
        ];
        doc.draw_table(&dc_cols, &digital_rows);
    }

    // 3. Physical QA Inspection Measurements.
    let mut phys_rows = Vec::new();
    let mut delta_rows = Vec::new();
    for rec in &data.inspections {
        for r in &rec.evaluated_results {
            let unit = r.measured_in_plan_unit.unit.code();
            let (badge_txt, badge_style) = if r.passed {
                ("PASS", BadgeStyle::Pass)
            } else {
                ("FAIL", BadgeStyle::Fail)
            };
            let sample_tag = if r.is_coupon {
                format!("#{} (Coupon)", r.sample_no)
            } else {
                format!("#{}", r.sample_no)
            };
            let dev_prefix = if r.deviation > rust_decimal::Decimal::ZERO {
                "+"
            } else {
                ""
            };
            phys_rows.push(TableRow::new(vec![
                CellContent::Monospace(format!(
                    "{}\n{} · {}",
                    rec.id, rec.inspector_id, rec.inspected_at
                )),
                CellContent::Monospace(r.characteristic_id.clone()),
                CellContent::Text(sample_tag),
                CellContent::Monospace(format!("{} {unit}", format_fixed(r.nominal, 3))),
                CellContent::Monospace(format!(
                    "[{}, {}]",
                    format_fixed(r.min_limit, 3),
                    format_fixed(r.max_limit, 3)
                )),
                CellContent::Monospace(format!(
                    "{} {unit}",
                    format_fixed(r.measured_in_plan_unit.value, 3)
                )),
                CellContent::Monospace(format!(
                    "{dev_prefix}{}",
                    format_fixed(r.deviation, 3)
                )),
                CellContent::Badge(badge_txt.into(), badge_style),
            ]));
        }

        for d in &rec.coupon_vs_cad_deltas {
            let u = d.unit.code();
            let sign = if d.offset > rust_decimal::Decimal::ZERO {
                "+"
            } else {
                ""
            };
            delta_rows.push(TableRow::new(vec![
                CellContent::Monospace(d.check_id.clone()),
                CellContent::Monospace(d.characteristic_id.clone()),
                CellContent::Monospace(format!("{} {u}", format_fixed(d.cad_value, 3))),
                CellContent::Monospace(format!("{} {u}", format_fixed(d.physical_coupon_mean, 3))),
                CellContent::Monospace(format!("{sign}{} {u}", format_fixed(d.offset, 3))),
            ]));
        }
    }

    if !phys_rows.is_empty() {
        doc.draw_section_heading("Physical QA Inspection Measurements");
        let phys_cols = vec![
            TableColumn::new("Insp. ID", 78.0, Align::Left),
            TableColumn::new("Char ID", 72.0, Align::Left),
            TableColumn::new("Sample", 58.0, Align::Center),
            TableColumn::new("Nominal", 60.0, Align::Right),
            TableColumn::new("Limits [Min, Max]", 84.0, Align::Right),
            TableColumn::new("Measured", 62.0, Align::Right),
            TableColumn::new("Dev.", 46.0, Align::Right),
            TableColumn::new("Result", 48.0, Align::Center),
        ];
        doc.draw_table(&phys_cols, &phys_rows);
    }

    if !delta_rows.is_empty() {
        doc.draw_section_heading("BOMCAD 3D CAD vs. Physical Coupon Calibration Deltas");
        let delta_cols = vec![
            TableColumn::new("CAD Fit Check", 110.0, Align::Left),
            TableColumn::new("Linked Characteristic", 120.0, Align::Left),
            TableColumn::new("CAD Prediction", 100.0, Align::Right),
            TableColumn::new("Physical Coupon Mean", 110.0, Align::Right),
            TableColumn::new("Calibration Offset", 96.0, Align::Right),
        ];
        doc.draw_table(&delta_cols, &delta_rows);
    }

    // 4. Conformance Statement & QA Sign-Off Block.
    let mut statement_lines = vec![data.conformance_statement.clone()];
    if let Some(ref atex) = data.qa_sign_off.atex_or_cert_ref {
        statement_lines.push(format!("Certification / Directive Reference: {atex}"));
    }
    doc.draw_callout_box("Statement of Conformance", &statement_lines);

    doc.draw_signature_block(&[
        (
            "Quality Assurance Authority",
            Some(format!(
                "{} — {}",
                data.qa_sign_off.qa_engineer_name, data.qa_sign_off.qa_title
            )),
        ),
        ("Inspector ID", Some(data.qa_sign_off.inspector_id.clone())),
        (
            "QA Release Date",
            Some(data.qa_sign_off.signed_date.to_string()),
        ),
    ]);

    doc.finish()
}

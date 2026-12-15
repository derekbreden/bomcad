//! Pure-Rust AS9102 First Article Inspection (FAI) PDF generator (`render_as9102_fai_pdf`).
//!
//! Renders all three AS9102 accountability forms cleanly in one multi-page white-label PDF:
//! - **Form 1 — Part Number Accountability**: Part/drawing/revision identity, PO, WO, sub-assemblies, sign-off.
//! - **Form 2 — Product Accountability**: Raw materials + MTR Heat/Lot numbers, Special Processes
//!   (e.g., Type III Hard Anodizing, Passivation, Heat Treat) + cert numbers, Functional Tests.
//! - **Form 3 — Characteristic Accountability**: Balloon #, Drawing Zone, Requirement, Nominal,
//!   Tolerance, Measured Value, Gauge ID + Calibration Expiry verification, and Pass/Fail verdict.

use bomcad_erp_core::CompanyBranding;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::quote::branding_address_lines;
use crate::{format_measurement, PartyAddress, PdfError, PdfResult};

/// Sub-assembly reference entry listed on AS9102 Form 1 (fields 15-18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102SubAssembly {
    pub part_number: String,
    pub part_name: String,
    pub part_type: String,
    pub fai_report_number: String,
}

/// AS9102 Form 1 — Part Number Accountability header and approval details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102Form1 {
    pub fai_report_number: String,
    pub part_number: String,
    pub part_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    pub part_revision_level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawing_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawing_revision_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_changes: Option<String>,
    pub manufacturing_process_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_order_number: Option<String>,
    #[serde(default = "default_detail")]
    pub detail_or_assembly: String,
    #[serde(default = "default_full_fai")]
    pub full_or_partial_fai: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_for_fai: Option<String>,
    #[serde(default)]
    pub sub_assemblies: Vec<As9102SubAssembly>,
    /// The inspector who prepared the report, when the record names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_by: Option<String>,
    pub prepared_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_approval: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_approval_date: Option<NaiveDate>,
}

fn default_detail() -> String {
    "Detail".to_string()
}

fn default_full_fai() -> String {
    "Full FAI".to_string()
}

/// Raw material / Mill Test Report (MTR) traceability record on AS9102 Form 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102MaterialRecord {
    pub material_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specification_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier: Option<String>,
    /// Mill Test Report Heat / Melt / Lot number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heat_or_lot_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtr_certificate_number: Option<String>,
    /// The customer's approval of this supplier, when it is on record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_approved_supplier: Option<bool>,
}

/// Special process record (Anodizing, Heat Treat, Plating, NDT, Passivation) on AS9102 Form 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102SpecialProcessRecord {
    pub process_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specification_number: Option<String>,
    pub processor_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate_number: Option<String>,
    /// The customer's approval of this processor, when it is on record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_approved_processor: Option<bool>,
}

/// Functional test procedure & report record on AS9102 Form 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102FunctionalTestRecord {
    pub test_procedure_number: String,
    pub acceptance_report_number: String,
    pub result: String,
}

/// AS9102 Form 2 — Product Accountability (Raw Material/MTR, Special Processes, Functional Tests).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102Form2 {
    #[serde(default)]
    pub materials: Vec<As9102MaterialRecord>,
    #[serde(default)]
    pub special_processes: Vec<As9102SpecialProcessRecord>,
    #[serde(default)]
    pub functional_tests: Vec<As9102FunctionalTestRecord>,
    #[serde(default)]
    pub comments: Vec<String>,
}

/// Single inspected drawing characteristic row on AS9102 Form 3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102Characteristic {
    pub char_no: String,
    pub reference_location: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub characteristic_designator: Option<String>,
    pub requirement_description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub nominal: Decimal,
    /// Upper tolerance magnitude (`+tol`, e.g., `0.025`).
    #[serde(with = "rust_decimal::serde::str")]
    pub tolerance_plus: Decimal,
    /// Lower tolerance magnitude (`-tol`, e.g., `0.025` or `-0.025` — magnitude is subtracted from nominal).
    #[serde(with = "rust_decimal::serde::str")]
    pub tolerance_minus: Decimal,
    pub unit: String,
    /// The recorded measurement; `None` while the characteristic has not been measured.
    #[serde(default, with = "rust_decimal::serde::str_option", skip_serializing_if = "Option::is_none")]
    pub measured: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_description: Option<String>,
    /// The gauge's calibration due date, when the gauge is in the registry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_expiry: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_conformance_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// What the record says about one characteristic on the inspection date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharacteristicResult {
    Pass,
    Fail,
    /// Measured with a gauge whose calibration had run out.
    CalibrationExpired,
    NotMeasured,
}

impl As9102Characteristic {
    pub fn min_limit(&self) -> Decimal {
        self.nominal - self.tolerance_minus.abs()
    }

    pub fn max_limit(&self) -> Decimal {
        self.nominal + self.tolerance_plus.abs()
    }

    pub fn result_on(&self, inspection_date: NaiveDate) -> CharacteristicResult {
        let Some(measured) = self.measured else {
            return CharacteristicResult::NotMeasured;
        };
        if self.calibration_expiry.is_some_and(|due| due < inspection_date) {
            return CharacteristicResult::CalibrationExpired;
        }
        if measured >= self.min_limit() && measured <= self.max_limit() {
            CharacteristicResult::Pass
        } else {
            CharacteristicResult::Fail
        }
    }
}

/// Complete AS9102 First Article Inspection (FAI) package payload (Forms 1, 2, and 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102FaiDoc {
    pub branding: CompanyBranding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer: Option<PartyAddress>,
    pub inspection_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspector_name: Option<String>,
    pub form1: As9102Form1,
    pub form2: As9102Form2,
    pub form3_characteristics: Vec<As9102Characteristic>,
    #[serde(default)]
    pub page_size_a4: bool,
}

/// Renders a complete AS9102 First Article Inspection Report PDF covering Form 1 (Part Number
/// Accountability), Form 2 (Product Accountability: MTR Heat # & Special Processes), and
/// Form 3 (Characteristic Accountability: Nominal, Tol, Measured, Gauge ID + Cal Expiry, Pass/Fail).
pub fn render_as9102_fai_pdf(data: &As9102FaiDoc) -> PdfResult<Vec<u8>> {
    if data.branding.legal_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "branding.legal_name cannot be empty".into(),
        ));
    }
    if data.form1.fai_report_number.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "form1.fai_report_number cannot be empty".into(),
        ));
    }
    if data.form1.part_number.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "form1.part_number cannot be empty".into(),
        ));
    }
    if data.form3_characteristics.is_empty() {
        return Err(PdfError::InvalidInput(
            "AS9102 Form 3 requires at least one characteristic".into(),
        ));
    }
    if data
        .form3_characteristics
        .iter()
        .any(|ch| ch.char_no.trim().is_empty())
    {
        return Err(PdfError::InvalidInput(
            "AS9102 Form 3 characteristic char_no cannot be empty".into(),
        ));
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let results: Vec<CharacteristicResult> = data
        .form3_characteristics
        .iter()
        .map(|c| c.result_on(data.inspection_date))
        .collect();
    let count = |r: CharacteristicResult| results.iter().filter(|x| **x == r).count();
    let (passed, failed, expired, open) = (
        count(CharacteristicResult::Pass),
        count(CharacteristicResult::Fail),
        count(CharacteristicResult::CalibrationExpired),
        count(CharacteristicResult::NotMeasured),
    );

    let mut meta = DocumentMeta::from_branding(
        format!(
            "AS9102 FAI {} — Part {} Rev {}",
            data.form1.fai_report_number, data.form1.part_number, data.form1.part_revision_level
        ),
        format!(
            "{} · AS9102 FAI {} · Part {} Rev {}",
            data.branding.legal_name,
            data.form1.fai_report_number,
            data.form1.part_number,
            data.form1.part_revision_level
        ),
        &data.branding,
    );
    meta.subject = format!(
        "AS9102 First Article Inspection Report {}",
        data.form1.fai_report_number
    );

    let mut doc = PdfDocument::new(page_size, meta);

    let (overall_badge, overall_style, verdict) = if failed > 0 {
        ("FAI NON-CONFORMANT · FAIL", BadgeStyle::Fail, "FAIL")
    } else if expired > 0 {
        ("FAI FAIL · GAUGE CAL EXPIRED", BadgeStyle::Fail, "FAIL")
    } else if open > 0 {
        ("FAI INCOMPLETE", BadgeStyle::Warn, "INCOMPLETE")
    } else {
        ("FAI COMPLETE · PASS", BadgeStyle::Pass, "PASS")
    };
    let fai_type_badge = format!(
        "{} · {}",
        data.form1.full_or_partial_fai.to_ascii_uppercase(),
        data.form1.detail_or_assembly.to_ascii_uppercase()
    );
    let mut subtitle = format!(
        "Part {} Rev {} — {}",
        data.form1.part_number, data.form1.part_revision_level, data.form1.part_name
    );
    if let Some(drawing) = data.form1.drawing_number.as_deref() {
        subtitle.push_str(&format!(" · Drawing {drawing}"));
        if let Some(rev) = data.form1.drawing_revision_level.as_deref() {
            subtitle.push_str(&format!(" Rev {rev}"));
        }
    }

    doc.draw_header_banner(
        "AS9102 FIRST ARTICLE INSPECTION",
        &data.form1.fai_report_number,
        &subtitle,
        &[
            (overall_badge, overall_style),
            (fai_type_badge.as_str(), BadgeStyle::Teal),
        ],
        Some(&data.form1.fai_report_number),
    )?;

    // =========================================================================
    // FORM 1 — PART NUMBER ACCOUNTABILITY
    // =========================================================================
    doc.draw_section_heading("AS9102 Form 1 — Part Number Accountability");
    doc.draw_kv_strip(&[
        ("1. Part Number", data.form1.part_number.clone()),
        ("2. Part Name", data.form1.part_name.clone()),
        (
            "3. Serial No.",
            data.form1
                .serial_number
                .clone()
                .unwrap_or_else(|| "N/A".into()),
        ),
        ("4. FAI Report No.", data.form1.fai_report_number.clone()),
        ("5. Part Rev", data.form1.part_revision_level.clone()),
    ]);
    doc.draw_kv_strip(&[
        (
            "6. Drawing No.",
            data.form1.drawing_number.clone().unwrap_or_default(),
        ),
        (
            "7. Drawing Rev",
            data.form1.drawing_revision_level.clone().unwrap_or_default(),
        ),
        (
            "9. Mfg Process / WO",
            data.form1.manufacturing_process_ref.clone(),
        ),
        (
            "12. Customer PO",
            data.form1
                .purchase_order_number
                .clone()
                .unwrap_or_else(|| "-".into()),
        ),
        ("Inspection Date", data.inspection_date.to_string()),
    ]);

    let mut org_lines = branding_address_lines(&data.branding);
    if let Some(ref sc) = data.form1.supplier_code {
        org_lines.push(format!("Supplier Code: {sc}"));
    }
    match data.customer.as_ref() {
        Some(customer) => doc.draw_two_column_cards(
            "10. Organization / Manufacturer",
            &org_lines,
            "Customer",
            &customer.display_lines(),
        ),
        None => doc.draw_card("10. Organization / Manufacturer", &org_lines),
    }

    let mut form1_notes = Vec::new();
    if let Some(ref chg) = data.form1.additional_changes
        && !chg.trim().is_empty()
    {
        form1_notes.push(format!("8. Additional Changes: {}", chg.trim()));
    }
    if let Some(ref reason) = data.form1.reason_for_fai
        && !reason.trim().is_empty()
    {
        form1_notes.push(format!("14. Reason for Full/Partial FAI: {}", reason.trim()));
    }
    if !form1_notes.is_empty() {
        doc.draw_callout_box("Form 1 Change & Baseline Accountability", &form1_notes);
    }

    if !data.form1.sub_assemblies.is_empty() {
        doc.draw_section_heading("Form 1 — Assembly / Sub-Part Index");
        let sub_cols = vec![
            TableColumn::new("15. Part Number", 130.0, Align::Left),
            TableColumn::new("16. Part Name", 190.0, Align::Left),
            TableColumn::new("17. Part Type", 90.0, Align::Center),
            TableColumn::new("18. FAI Report No.", 130.0, Align::Left),
        ];
        let sub_rows: Vec<TableRow> = data
            .form1
            .sub_assemblies
            .iter()
            .map(|s| {
                TableRow::new(vec![
                    CellContent::Monospace(s.part_number.clone()),
                    CellContent::Text(s.part_name.clone()),
                    CellContent::Text(s.part_type.clone()),
                    CellContent::Monospace(s.fai_report_number.clone()),
                ])
            })
            .collect();
        doc.draw_table(&sub_cols, &sub_rows);
    }

    // =========================================================================
    // FORM 2 — PRODUCT ACCOUNTABILITY (MATERIALS / MTR HEAT # & SPECIAL PROCESSES)
    // =========================================================================
    doc.draw_section_heading(
        "AS9102 Form 2 — Product Accountability (Raw Material / MTR & Special Processes)",
    );

    // Materials & MTR Heat Traceability Table
    let mat_cols = vec![
        TableColumn::new("5. Material / Alloy", 122.0, Align::Left),
        TableColumn::new("6. Specification", 106.0, Align::Left),
        TableColumn::new("8. Supplier", 90.0, Align::Left),
        TableColumn::new("Heat / Lot #", 86.0, Align::Left),
        TableColumn::new("10. MTR Cert #", 86.0, Align::Left),
        TableColumn::new("9. Appr.", 50.0, Align::Center),
    ];
    let approval = |approved: Option<bool>| match approved {
        Some(true) => CellContent::Badge("YES".into(), BadgeStyle::Pass),
        Some(false) => CellContent::Badge("NO".into(), BadgeStyle::Warn),
        None => CellContent::Text(String::new()),
    };
    let mat_rows: Vec<TableRow> = if data.form2.materials.is_empty() {
        vec![TableRow::texts(["None recorded", "", "", "", "", ""])]
    } else {
        data.form2
            .materials
            .iter()
            .map(|m| {
                let name = match m.material_code.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(code) => format!("{} [{}]", m.material_name, code),
                    None => m.material_name.clone(),
                };
                TableRow::new(vec![
                    CellContent::Text(name),
                    CellContent::Monospace(m.specification_number.clone().unwrap_or_default()),
                    CellContent::Text(m.supplier.clone().unwrap_or_default()),
                    CellContent::Monospace(m.heat_or_lot_number.clone().unwrap_or_default()),
                    CellContent::Monospace(m.mtr_certificate_number.clone().unwrap_or_default()),
                    approval(m.customer_approved_supplier),
                ])
            })
            .collect()
    };
    doc.draw_table(&mat_cols, &mat_rows);

    // Special Processes Table (Anodizing, Heat Treat, Plating, NDT)
    doc.draw_section_heading("Form 2 — Special Processes (Anodizing, Heat Treat, Finishing & NDT)");
    let proc_cols = vec![
        TableColumn::new("Special Process", 136.0, Align::Left),
        TableColumn::new("Specification", 132.0, Align::Left),
        TableColumn::new("Special Processor", 118.0, Align::Left),
        TableColumn::new("Cert / Compliance #", 104.0, Align::Left),
        TableColumn::new("Appr.", 50.0, Align::Center),
    ];
    let proc_rows: Vec<TableRow> = if data.form2.special_processes.is_empty() {
        vec![TableRow::texts(["None recorded", "", "", "", ""])]
    } else {
        data.form2
            .special_processes
            .iter()
            .map(|p| {
                TableRow::new(vec![
                    CellContent::Bold(p.process_name.clone()),
                    CellContent::Monospace(p.specification_number.clone().unwrap_or_default()),
                    CellContent::Text(p.processor_name.clone()),
                    CellContent::Monospace(p.certificate_number.clone().unwrap_or_default()),
                    approval(p.customer_approved_processor),
                ])
            })
            .collect()
    };
    doc.draw_table(&proc_cols, &proc_rows);

    if !data.form2.functional_tests.is_empty() {
        doc.draw_section_heading("Form 2 — Functional Test Procedures");
        let ft_cols = vec![
            TableColumn::new("11. Functional Test Procedure #", 180.0, Align::Left),
            TableColumn::new("12. Acceptance Report #", 180.0, Align::Left),
            TableColumn::new("Result", 180.0, Align::Left),
        ];
        let ft_rows: Vec<TableRow> = data
            .form2
            .functional_tests
            .iter()
            .map(|f| {
                TableRow::new(vec![
                    CellContent::Monospace(f.test_procedure_number.clone()),
                    CellContent::Monospace(f.acceptance_report_number.clone()),
                    CellContent::Bold(f.result.clone()),
                ])
            })
            .collect();
        doc.draw_table(&ft_cols, &ft_rows);
    }

    if !data.form2.comments.is_empty() {
        doc.draw_callout_box("13. Form 2 Comments", &data.form2.comments);
    }

    // =========================================================================
    // FORM 3 — CHARACTERISTIC ACCOUNTABILITY
    // =========================================================================
    doc.draw_section_heading(&match data.inspector_name.as_deref() {
        Some(name) => format!(
            "AS9102 Form 3 — Characteristic Accountability (Inspector: {name} · {})",
            data.inspection_date
        ),
        None => format!(
            "AS9102 Form 3 — Characteristic Accountability ({})",
            data.inspection_date
        ),
    });
    let char_cols = vec![
        TableColumn::new("5. #", 32.0, Align::Center),
        TableColumn::new("6. Zone", 46.0, Align::Center),
        TableColumn::new("8. Requirement", 122.0, Align::Left),
        TableColumn::new("Nominal", 56.0, Align::Right),
        TableColumn::new("Tol (+ / -)", 70.0, Align::Right),
        TableColumn::new("9. Measured", 62.0, Align::Right),
        TableColumn::new("10. Gauge ID & Cal Exp", 98.0, Align::Left),
        TableColumn::new("Result", 54.0, Align::Center),
    ];

    let mut char_rows = Vec::with_capacity(data.form3_characteristics.len());
    for (ch, result) in data.form3_characteristics.iter().zip(&results) {

        let mut req_text = ch.requirement_description.clone();
        if let Some(ref des) = ch.characteristic_designator
            && !des.trim().is_empty()
        {
            req_text = format!("[{}] {}", des.trim(), req_text);
        }
        if let Some(ref ncr) = ch.non_conformance_number
            && !ncr.trim().is_empty()
        {
            req_text.push_str(&format!("\nNCR: {}", ncr.trim()));
        }
        if let Some(ref notes) = ch.notes
            && !notes.trim().is_empty()
        {
            req_text.push_str(&format!("\n{}", notes.trim()));
        }

        let (nominal, tol_str) = if ch.unit.is_empty() && ch.measured.is_none() {
            ("—".to_owned(), "—".to_owned())
        } else {
            (
                format!("{} {}", format_measurement(ch.nominal), ch.unit),
                format!(
                    "+{} / -{}",
                    format_measurement(ch.tolerance_plus.abs()),
                    format_measurement(ch.tolerance_minus.abs())
                ),
            )
        };
        let gauge_cell = [
            ch.gauge_id.clone(),
            ch.gauge_description
                .clone()
                .filter(|s| !s.trim().is_empty()),
            ch.calibration_expiry.map(|due| format!("Cal: {due}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
        let (verdict_txt, verdict_style) = match result {
            CharacteristicResult::Pass => ("PASS", BadgeStyle::Pass),
            CharacteristicResult::Fail => ("FAIL", BadgeStyle::Fail),
            CharacteristicResult::CalibrationExpired => ("CAL EXP", BadgeStyle::Fail),
            CharacteristicResult::NotMeasured => ("OPEN", BadgeStyle::Warn),
        };
        let measured_cell = match ch.measured {
            Some(v) => format!("{} {}", format_measurement(v), ch.unit),
            None => "Not measured".to_string(),
        };

        char_rows.push(TableRow::new(vec![
            CellContent::Bold(ch.char_no.clone()),
            CellContent::Monospace(ch.reference_location.clone()),
            CellContent::Text(req_text),
            CellContent::Monospace(nominal),
            CellContent::Monospace(tol_str),
            CellContent::Monospace(measured_cell),
            CellContent::Monospace(gauge_cell),
            CellContent::Badge(verdict_txt.into(), verdict_style),
        ]));
    }
    doc.draw_table(&char_cols, &char_rows);

    let mut totals = vec![
        (
            "Characteristics",
            data.form3_characteristics.len().to_string(),
            false,
        ),
        ("Passed", passed.to_string(), false),
        ("Failed / Expired Cal", (failed + expired).to_string(), false),
    ];
    if open > 0 {
        totals.push(("Not Yet Measured", open.to_string(), false));
    }
    totals.push(("OVERALL AS9102 FAI VERDICT", verdict.to_string(), true));
    doc.draw_totals_box(&totals);

    // Form 1 / FAI Sign-Off Block.
    doc.draw_signature_block(&[
        (
            "19. Prepared By (QA / Inspector)",
            data.form1
                .prepared_by
                .as_ref()
                .map(|name| format!("{name} ({})", data.form1.prepared_date)),
        ),
        (
            "21. Reviewed By",
            data.form1.reviewed_by.as_ref().map(|r| match data.form1.reviewed_date {
                Some(d) => format!("{r} ({d})"),
                None => r.clone(),
            }),
        ),
        (
            "23. Customer Approval",
            data.form1
                .customer_approval
                .as_ref()
                .map(|c| match data.form1.customer_approval_date {
                    Some(d) => format!("{c} ({d})"),
                    None => c.clone(),
                }),
        ),
    ]);

    doc.finish()
}

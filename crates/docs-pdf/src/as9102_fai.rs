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
use crate::{format_fixed, PartyAddress, PdfError, PdfResult};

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
    pub drawing_number: String,
    pub drawing_revision_level: String,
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
    pub prepared_by: String,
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
    pub specification_number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_code: Option<String>,
    pub supplier: String,
    /// Mill Test Report Heat / Melt / Lot number.
    pub heat_or_lot_number: String,
    pub mtr_certificate_number: String,
    #[serde(default = "default_true")]
    pub customer_approved_supplier: bool,
}

/// Special process record (Anodizing, Heat Treat, Plating, NDT, Passivation) on AS9102 Form 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102SpecialProcessRecord {
    pub process_name: String,
    pub specification_number: String,
    pub processor_name: String,
    pub certificate_number: String,
    #[serde(default = "default_true")]
    pub customer_approved_processor: bool,
}

/// Functional test procedure & report record on AS9102 Form 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102FunctionalTestRecord {
    pub test_procedure_number: String,
    pub acceptance_report_number: String,
    pub result: String,
}

fn default_true() -> bool {
    true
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
    #[serde(with = "rust_decimal::serde::str")]
    pub measured: Decimal,
    pub gauge_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_description: Option<String>,
    pub calibration_expiry: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_conformance_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl As9102Characteristic {
    pub fn min_limit(&self) -> Decimal {
        self.nominal - self.tolerance_minus.abs()
    }

    pub fn max_limit(&self) -> Decimal {
        self.nominal + self.tolerance_plus.abs()
    }

    pub fn is_in_tolerance(&self) -> bool {
        self.measured >= self.min_limit() && self.measured <= self.max_limit()
    }

    pub fn is_gauge_calibrated_on(&self, inspection_date: NaiveDate) -> bool {
        self.calibration_expiry >= inspection_date
    }

    pub fn passed_on(&self, inspection_date: NaiveDate) -> bool {
        self.is_in_tolerance() && self.is_gauge_calibrated_on(inspection_date)
    }
}

/// Complete AS9102 First Article Inspection (FAI) package payload (Forms 1, 2, and 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102FaiDoc {
    pub branding: CompanyBranding,
    pub customer: PartyAddress,
    pub inspection_date: NaiveDate,
    pub inspector_name: String,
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
    if data.inspector_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "inspector_name cannot be empty".into(),
        ));
    }
    if data.form3_characteristics.is_empty() {
        return Err(PdfError::InvalidInput(
            "AS9102 Form 3 requires at least one measured characteristic".into(),
        ));
    }
    for ch in &data.form3_characteristics {
        if ch.char_no.trim().is_empty() {
            return Err(PdfError::InvalidInput(
                "AS9102 Form 3 characteristic char_no cannot be empty".into(),
            ));
        }
        if ch.gauge_id.trim().is_empty() {
            return Err(PdfError::InvalidInput(format!(
                "AS9102 Form 3 characteristic '{}' requires an explicit calibrated gauge_id",
                ch.char_no
            )));
        }
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let all_pass = data
        .form3_characteristics
        .iter()
        .all(|c| c.passed_on(data.inspection_date));
    let any_expired_cal = data
        .form3_characteristics
        .iter()
        .any(|c| !c.is_gauge_calibrated_on(data.inspection_date));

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

    let (overall_badge, overall_style) = if all_pass {
        ("FAI COMPLETE · PASS", BadgeStyle::Pass)
    } else if any_expired_cal {
        ("FAI FAIL · GAUGE CAL EXPIRED", BadgeStyle::Fail)
    } else {
        ("FAI NON-CONFORMANT · FAIL", BadgeStyle::Fail)
    };
    let fai_type_badge = format!(
        "{} · {}",
        data.form1.full_or_partial_fai.to_ascii_uppercase(),
        data.form1.detail_or_assembly.to_ascii_uppercase()
    );
    let subtitle = format!(
        "Part {} Rev {} — {} · Drawing {} Rev {}",
        data.form1.part_number,
        data.form1.part_revision_level,
        data.form1.part_name,
        data.form1.drawing_number,
        data.form1.drawing_revision_level
    );

    doc.draw_header_banner(
        "AS9102 FIRST ARTICLE INSPECTION",
        &data.form1.fai_report_number,
        &subtitle,
        &[
            (overall_badge, overall_style),
            (fai_type_badge.as_str(), BadgeStyle::Teal),
        ],
        None,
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
        ("6. Drawing No.", data.form1.drawing_number.clone()),
        ("7. Drawing Rev", data.form1.drawing_revision_level.clone()),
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
    doc.draw_two_column_cards(
        "10. Organization / Manufacturer",
        &org_lines,
        "Customer",
        &data.customer.display_lines(),
    );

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
    let mat_rows: Vec<TableRow> = if data.form2.materials.is_empty() {
        vec![TableRow::texts([
            "No raw material records listed",
            "-",
            "-",
            "-",
            "-",
            "-",
        ])]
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
                    CellContent::Monospace(m.specification_number.clone()),
                    CellContent::Text(m.supplier.clone()),
                    CellContent::Monospace(m.heat_or_lot_number.clone()),
                    CellContent::Monospace(m.mtr_certificate_number.clone()),
                    CellContent::Badge(
                        if m.customer_approved_supplier {
                            "YES"
                        } else {
                            "NO"
                        }
                        .into(),
                        if m.customer_approved_supplier {
                            BadgeStyle::Pass
                        } else {
                            BadgeStyle::Warn
                        },
                    ),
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
        vec![TableRow::texts([
            "None required by drawing",
            "-",
            "-",
            "-",
            "-",
        ])]
    } else {
        data.form2
            .special_processes
            .iter()
            .map(|p| {
                TableRow::new(vec![
                    CellContent::Bold(p.process_name.clone()),
                    CellContent::Monospace(p.specification_number.clone()),
                    CellContent::Text(p.processor_name.clone()),
                    CellContent::Monospace(p.certificate_number.clone()),
                    CellContent::Badge(
                        if p.customer_approved_processor {
                            "YES"
                        } else {
                            "NO"
                        }
                        .into(),
                        if p.customer_approved_processor {
                            BadgeStyle::Pass
                        } else {
                            BadgeStyle::Warn
                        },
                    ),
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
    doc.draw_section_heading(&format!(
        "AS9102 Form 3 — Characteristic Accountability (Inspector: {} · {})",
        data.inspector_name, data.inspection_date
    ));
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

    let mut pass_count = 0usize;
    let mut fail_count = 0usize;
    let mut char_rows = Vec::with_capacity(data.form3_characteristics.len());
    for ch in &data.form3_characteristics {
        let in_tol = ch.is_in_tolerance();
        let cal_ok = ch.is_gauge_calibrated_on(data.inspection_date);
        let passed = in_tol && cal_ok;
        if passed {
            pass_count += 1;
        } else {
            fail_count += 1;
        }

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

        let tol_str = format!(
            "+{} / -{}",
            format_fixed(ch.tolerance_plus.abs(), 3),
            format_fixed(ch.tolerance_minus.abs(), 3)
        );
        let gauge_cell = match ch.gauge_description.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(desc) => format!("{}\n{}\nCal: {}", ch.gauge_id, desc, ch.calibration_expiry),
            None => format!("{}\nCal: {}", ch.gauge_id, ch.calibration_expiry),
        };
        let (verdict_txt, verdict_style) = if passed {
            ("PASS", BadgeStyle::Pass)
        } else if !cal_ok {
            ("CAL EXP", BadgeStyle::Fail)
        } else {
            ("FAIL", BadgeStyle::Fail)
        };

        char_rows.push(TableRow::new(vec![
            CellContent::Bold(ch.char_no.clone()),
            CellContent::Monospace(ch.reference_location.clone()),
            CellContent::Text(req_text),
            CellContent::Monospace(format!("{} {}", format_fixed(ch.nominal, 3), ch.unit)),
            CellContent::Monospace(tol_str),
            CellContent::Monospace(format!("{} {}", format_fixed(ch.measured, 3), ch.unit)),
            CellContent::Monospace(gauge_cell),
            CellContent::Badge(verdict_txt.into(), verdict_style),
        ]));
    }
    doc.draw_table(&char_cols, &char_rows);

    doc.draw_totals_box(&[
        (
            "Total Characteristics Inspected",
            data.form3_characteristics.len().to_string(),
            false,
        ),
        ("Characteristics Passed", pass_count.to_string(), false),
        ("Characteristics Failed / Expired Cal", fail_count.to_string(), false),
        (
            "OVERALL AS9102 FAI VERDICT",
            if all_pass { "PASS" } else { "FAIL" }.to_string(),
            true,
        ),
    ]);

    // Form 1 / FAI Sign-Off Block.
    doc.draw_signature_block(&[
        (
            "19. Prepared By (QA / Inspector)",
            Some(format!("{} ({})", data.form1.prepared_by, data.form1.prepared_date)),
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

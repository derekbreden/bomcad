//! Printable Quality Management PDFs:
//! - [`render_ncr_report_pdf`]: Formal Non-Conformance Report / Material Review Board (MRB) Report PDF.
//! - [`render_capa_8d_pdf`]: Structured 8D Corrective & Preventive Action (CAPA) Report PDF.

use bomcad_erp_core::CompanyBranding;
use bomcad_quality::{Capa, CapaStatus, Disposition, Ncr, NcrSeverity, NcrStatus};
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{format_money, format_qty, PdfError, PdfResult};

/// Complete payload for rendering a Non-Conformance Report (NCR) / MRB Disposition PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NcrReportPdfDoc {
    pub branding: CompanyBranding,
    pub ncr: Ncr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_name: Option<String>,
    /// Quarantine inventory GL account reference (defaults to `"1340 Quarantine Inventory"`).
    #[serde(default = "default_quarantine_gl")]
    pub quarantine_gl_account: String,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

fn default_quarantine_gl() -> String {
    "1340 Quarantine Inventory".to_string()
}

/// Complete payload for rendering an 8D CAPA Report PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capa8dReportPdfDoc {
    pub branding: CompanyBranding,
    pub capa: Capa,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

/// Renders a formal NCR / MRB Report PDF covering part/lot/serial traceability, affected quantity,
/// quarantined financial value & GL `1340` reference, defect codes, problem description, linked
/// work order/inspection evidence, and MRB disposition decision & rationale.
pub fn render_ncr_report_pdf(data: &NcrReportPdfDoc) -> PdfResult<Vec<u8>> {
    let ncr = &data.ncr;
    if ncr.id.as_str().trim().is_empty() {
        return Err(PdfError::InvalidInput("NCR id cannot be empty".into()));
    }
    if data.branding.legal_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "branding.legal_name cannot be empty".into(),
        ));
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let mut meta = DocumentMeta::from_branding(
        format!("NCR / MRB Report {} — {}", ncr.id, ncr.part_id),
        format!(
            "{} · NCR {} · Part {} Rev {}",
            data.branding.legal_name, ncr.id, ncr.part_id, ncr.revision
        ),
        &data.branding,
    );
    meta.show_barcode = true;
    meta.subject = format!("Non-Conformance Report {} ({})", ncr.id, ncr.part_id);

    let mut doc = PdfDocument::new(page_size, meta);

    let (sev_lbl, sev_style) = match ncr.severity {
        NcrSeverity::Critical => ("SEVERITY: CRITICAL", BadgeStyle::Fail),
        NcrSeverity::Major => ("SEVERITY: MAJOR", BadgeStyle::Warn),
        NcrSeverity::Minor => ("SEVERITY: MINOR", BadgeStyle::Neutral),
    };
    let (status_lbl, status_style) = match ncr.status {
        NcrStatus::Closed => ("CLOSED", BadgeStyle::Pass),
        NcrStatus::Dispositioned => ("DISPOSITIONED", BadgeStyle::Teal),
        NcrStatus::Open => ("QUARANTINED / OPEN", BadgeStyle::Fail),
    };

    let part_desc = data
        .part_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|n| format!(" ({n})"))
        .unwrap_or_default();
    let subtitle = format!(
        "Part {} Rev {}{} · Plant {} · Opened {}",
        ncr.part_id, ncr.revision, part_desc, ncr.plant, ncr.opened_at
    );
    let qr_uri = format!("bomcad://quality/ncrs/{}", ncr.id);

    doc.draw_header_banner(
        "NON-CONFORMANCE & MRB REPORT",
        ncr.id.as_str(),
        &subtitle,
        &[(status_lbl, status_style), (sev_lbl, sev_style)],
        Some(&qr_uri),
        Some(ncr.id.as_str()),
    )?;

    let quarantined_val = ncr.total_quarantined_value();
    let lot_serial = match (&ncr.lot_id, &ncr.serial_no) {
        (Some(l), Some(s)) => format!("Lot {} / S/N {}", l, s),
        (Some(l), None) => format!("Lot {}", l),
        (None, Some(s)) => format!("S/N {}", s),
        (None, None) => "Not Lot/Serial Tracked".to_string(),
    };
    let gl_ref = if data.quarantine_gl_account.trim().is_empty() {
        format!("1340 Quarantine (from {})", ncr.source_inventory_account)
    } else {
        format!(
            "{} (from GL {})",
            data.quarantine_gl_account.trim(),
            ncr.source_inventory_account
        )
    };

    doc.draw_kv_strip(&[
        ("NCR #", ncr.id.as_str().to_string()),
        (
            "Part / Revision",
            format!("{} Rev {}", ncr.part_id, ncr.revision),
        ),
        ("Lot / Serial", lot_serial),
        (
            "Affected Qty",
            format!("{} {}", format_qty(ncr.affected_qty.value), ncr.affected_qty.unit),
        ),
        ("Quarantined Value", format_money(quarantined_val)),
        ("GL Inventory Ref", gl_ref),
    ]);

    // Traceability & Linked Records card.
    let trace_left = vec![
        format!("Plant / Facility: {}", ncr.plant),
        format!(
            "Linked Work Order: {}",
            ncr.work_order_id.as_deref().unwrap_or("None")
        ),
        format!(
            "Linked Inspection: {}",
            ncr.inspection_record_id.as_deref().unwrap_or("None")
        ),
        format!(
            "Project / WBS: {}",
            ncr.wbs_id
                .as_ref()
                .map(|w| w.as_str())
                .unwrap_or("None")
        ),
    ];
    let trace_right = vec![
        format!(
            "Opened By: {}",
            clean_person(&ncr.opened_by, &data.branding.legal_name)
        ),
        format!("Opened Date: {}", ncr.opened_at),
        format!(
            "Linked CAPA: {}",
            ncr.capa_id
                .as_ref()
                .map(|c| c.as_str())
                .unwrap_or("None assigned")
        ),
        format!(
            "Defect Codes: {}",
            if ncr.defect_codes.is_empty() {
                "Unspecified".to_string()
            } else {
                ncr.defect_codes.join(", ")
            }
        ),
    ];
    doc.draw_two_column_cards(
        "Production & Inspection Traceability",
        &trace_left,
        "Quality Control Summary",
        &trace_right,
    );

    // Problem Description.
    let mut prob_lines = vec![ncr.description.clone()];
    for n in &data.notes {
        let t = n.trim();
        if !t.is_empty() {
            prob_lines.push(t.to_string());
        }
    }
    doc.draw_callout_box("Non-Conformance Problem Description", &prob_lines);

    // MRB Disposition Decision section.
    doc.draw_section_heading("Material Review Board (MRB) Disposition");
    let disp_cols = vec![
        TableColumn::new("Disposition", 96.0, Align::Center),
        TableColumn::new("Decided By", 96.0, Align::Left),
        TableColumn::new("Date", 68.0, Align::Center),
        TableColumn::new("Concession / Routing / RMA", 136.0, Align::Left),
        TableColumn::new("Financial Impact", 84.0, Align::Right),
        TableColumn::new("Status", 60.0, Align::Center),
    ];
    let disp_rows = if let Some(ref d) = ncr.disposition {
        let (d_lbl, d_style) = match d.disposition {
            Disposition::UseAsIs => ("USE AS IS", BadgeStyle::Warn),
            Disposition::Rework => ("REWORK", BadgeStyle::Teal),
            Disposition::Scrap => ("SCRAP", BadgeStyle::Fail),
            Disposition::ReturnToVendor => ("RETURN TO VENDOR", BadgeStyle::Warn),
        };
        let mut ref_parts = Vec::new();
        if let Some(ref appr) = d.concession_approver
            && !appr.trim().is_empty()
        {
            ref_parts.push(format!("Concession: {}", clean_person(appr, &data.branding.legal_name)));
        }
        if let Some(ref rt) = d.rework_routing_id
            && !rt.trim().is_empty()
        {
            ref_parts.push(format!("Rework Routing: {rt}"));
        }
        if let Some(ref rma) = d.vendor_rma_ref
            && !rma.trim().is_empty()
        {
            ref_parts.push(format!("Vendor RMA: {rma}"));
        }
        let ref_str = if ref_parts.is_empty() {
            "-".to_string()
        } else {
            ref_parts.join(" · ")
        };
        let impact_str = d
            .financial_impact
            .map(format_money)
            .unwrap_or_else(|| format_money(quarantined_val));

        vec![TableRow::new(vec![
            CellContent::Badge(d_lbl.to_string(), d_style),
            CellContent::Text(clean_person(&d.decided_by, &data.branding.legal_name)),
            CellContent::Monospace(d.decided_at.to_string()),
            CellContent::Text(ref_str),
            CellContent::Monospace(impact_str),
            CellContent::Badge("FINAL".to_string(), BadgeStyle::Pass),
        ])]
    } else {
        vec![TableRow::new(vec![
            CellContent::Badge("PENDING MRB".to_string(), BadgeStyle::Warn),
            CellContent::Text("-".into()),
            CellContent::Monospace("-".into()),
            CellContent::Text("Material held in GL 1340 Quarantine pending MRB review".into()),
            CellContent::Monospace(format_money(quarantined_val)),
            CellContent::Badge("OPEN".to_string(), BadgeStyle::Fail),
        ])]
    };
    doc.draw_table(&disp_cols, &disp_rows);

    if let Some(ref d) = ncr.disposition
        && !d.rationale.trim().is_empty()
    {
        doc.draw_callout_box("MRB Disposition Rationale", &[d.rationale.clone()]);
    }

    let opened_by = clean_person(&ncr.opened_by, &data.branding.legal_name);
    let decided_by = ncr
        .disposition
        .as_ref()
        .map(|d| clean_person(&d.decided_by, &data.branding.legal_name));
    let concession = ncr
        .disposition
        .as_ref()
        .and_then(|d| d.concession_approver.as_deref())
        .map(|a| clean_person(a, &data.branding.legal_name));

    doc.draw_signature_block(&[
        ("Originator / Quality Inspector", Some(opened_by)),
        ("MRB Chair / Disposition Approver", decided_by),
        ("Customer / Engineering Concession", concession),
    ]);

    doc.finish()
}

/// Renders a structured 8D CAPA Report PDF covering D1 Team through D8 Team Recognition,
/// Corrective Actions table (with linked ECOs), Preventive Actions, and Objective Effectiveness
/// Verification & Sign-Off.
pub fn render_capa_8d_pdf(data: &Capa8dReportPdfDoc) -> PdfResult<Vec<u8>> {
    let capa = &data.capa;
    if capa.id.as_str().trim().is_empty() {
        return Err(PdfError::InvalidInput("CAPA id cannot be empty".into()));
    }
    if data.branding.legal_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "branding.legal_name cannot be empty".into(),
        ));
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let mut meta = DocumentMeta::from_branding(
        format!("8D CAPA Report {}", capa.id),
        format!("{} · 8D CAPA {}", data.branding.legal_name, capa.id),
        &data.branding,
    );
    meta.show_barcode = true;
    meta.subject = format!("8D Corrective & Preventive Action Report {}", capa.id);

    let mut doc = PdfDocument::new(page_size, meta);

    let (status_lbl, status_style) = match capa.status {
        CapaStatus::Closed => ("CLOSED — VERIFIED", BadgeStyle::Pass),
        CapaStatus::Open => ("OPEN", BadgeStyle::Warn),
    };
    let ver_badge = match &capa.verification {
        Some(v) if v.effective => ("EFFECTIVE", BadgeStyle::Pass),
        Some(_) => ("INEFFECTIVE", BadgeStyle::Fail),
        None => ("VERIFICATION PENDING", BadgeStyle::Neutral),
    };

    let ncr_list = if capa.ncr_ids.is_empty() {
        "None linked".to_string()
    } else {
        capa.ncr_ids
            .iter()
            .map(|n| n.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let subtitle = format!("Plant {} · Linked NCRs: {}", capa.plant, ncr_list);
    let qr_uri = format!("bomcad://quality/capas/{}", capa.id);

    doc.draw_header_banner(
        "8D CAPA REPORT",
        capa.id.as_str(),
        &subtitle,
        &[(status_lbl, status_style), ver_badge],
        Some(&qr_uri),
        Some(capa.id.as_str()),
    )?;

    let opened_by = clean_person(&capa.opened_by, &data.branding.legal_name);
    doc.draw_kv_strip(&[
        ("CAPA #", capa.id.as_str().to_string()),
        ("Plant", capa.plant.as_str().to_string()),
        ("Opened Date", capa.opened_at.to_string()),
        ("Opened By", opened_by.clone()),
        ("Linked NCRs", ncr_list.clone()),
        ("Status", status_lbl.to_string()),
    ]);

    let d8 = capa.disciplines_8d.as_ref();

    // D1 Team
    let d1_text = d8
        .and_then(|x| x.d1_team.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("CAPA Lead: {opened_by} (Quality, Engineering, Operations)"));
    doc.draw_callout_box("D1 — Cross-Functional Problem-Solving Team", &[d1_text]);

    // D2 Problem Description
    let d2_text = d8
        .and_then(|x| x.d2_problem_statement.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("Non-conformance event(s) {ncr_list} escalated to formal CAPA."));
    doc.draw_callout_box("D2 — Problem Statement", &[d2_text]);

    // D3 Interim Containment
    let d3_text = d8
        .and_then(|x| x.d3_containment.as_deref())
        .or(capa.containment_action.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            "Suspect material quarantined in GL 1340; 100% containment sort initiated.".to_string()
        });
    doc.draw_callout_box("D3 — Interim Containment Action", &[d3_text]);

    // D4 Root Cause Analysis
    let mut d4_lines = vec![format!("Verified Root Cause: {}", capa.root_cause)];
    if let Some(method) = d8
        .and_then(|x| x.d4_root_cause_method.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        d4_lines.push(format!("Analysis Methodology (5-Why / Fishbone): {method}"));
    }
    doc.draw_callout_box("D4 — Root Cause Analysis", &d4_lines);

    // D5 & D6 Permanent Corrective Actions Table
    doc.draw_section_heading("D5 / D6 — Permanent Corrective Actions & Implementation");
    if let Some(chosen) = d8
        .and_then(|x| x.d5_chosen_corrective_action.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        doc.draw_callout_box("D5 — Chosen Permanent Corrective Action", &[chosen.to_string()]);
    }
    let ca_cols = vec![
        TableColumn::new("Action ID", 52.0, Align::Left),
        TableColumn::new("Corrective Action", 162.0, Align::Left),
        TableColumn::new("Owner", 72.0, Align::Left),
        TableColumn::new("Due Date", 62.0, Align::Center),
        TableColumn::new("Completed", 62.0, Align::Center),
        TableColumn::new("Linked ECO", 82.0, Align::Left),
        TableColumn::new("Status", 48.0, Align::Center),
    ];
    let ca_rows: Vec<TableRow> = if capa.corrective_actions.is_empty() {
        vec![TableRow::texts([
            "-",
            "No corrective actions assigned yet.",
            "-",
            "-",
            "-",
            "-",
            "OPEN",
        ])]
    } else {
        capa.corrective_actions
            .iter()
            .map(|a| {
                let (st_lbl, st_style) = if a.completed_at.is_some() {
                    ("DONE", BadgeStyle::Pass)
                } else {
                    ("OPEN", BadgeStyle::Warn)
                };
                TableRow::new(vec![
                    CellContent::Monospace(a.action_id.clone()),
                    CellContent::Text(a.description.clone()),
                    CellContent::Text(clean_person(&a.owner, &data.branding.legal_name)),
                    CellContent::Monospace(a.due_date.to_string()),
                    CellContent::Monospace(
                        a.completed_at
                            .map(|d| d.to_string())
                            .unwrap_or_else(|| "-".to_string()),
                    ),
                    CellContent::Monospace(
                        a.linked_eco_id
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("-")
                            .to_string(),
                    ),
                    CellContent::Badge(st_lbl.to_string(), st_style),
                ])
            })
            .collect()
    };
    doc.draw_table(&ca_cols, &ca_rows);

    if let Some(impl_notes) = d8
        .and_then(|x| x.d6_implementation_notes.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        doc.draw_callout_box("D6 — Implementation & Validation Notes", &[impl_notes.to_string()]);
    }

    // D7 Preventive Actions
    let mut d7_lines: Vec<String> = Vec::new();
    if let Some(prev_summary) = d8
        .and_then(|x| x.d7_preventive_measures.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        d7_lines.push(prev_summary.to_string());
    }
    for (idx, act) in capa.preventive_actions.iter().enumerate() {
        let t = act.trim();
        if !t.is_empty() {
            d7_lines.push(format!("{}. {t}", idx + 1));
        }
    }
    if d7_lines.is_empty() {
        d7_lines.push("Update FMEA, control plans, and standard work instructions across sibling part families.".to_string());
    }
    doc.draw_callout_box("D7 — Preventive Actions (Systemic Recurrence Prevention)", &d7_lines);

    // Objective Effectiveness Verification
    doc.draw_section_heading("Objective Effectiveness Verification");
    let ver_lines = match &capa.verification {
        Some(v) => {
            let mut ls = vec![
                format!(
                    "Result: {}   |   Verified By: {}   |   Date: {}",
                    if v.effective {
                        "EFFECTIVE — Recurrence Eliminated"
                    } else {
                        "INEFFECTIVE — Further Corrective Action Required"
                    },
                    clean_person(&v.verified_by, &data.branding.legal_name),
                    v.verified_at
                ),
                format!("Verification Method: {}", v.method),
            ];
            if !v.evidence_inspection_ids.is_empty() {
                ls.push(format!(
                    "Objective Evidence Inspection IDs: {}",
                    v.evidence_inspection_ids.join(", ")
                ));
            }
            if !v.notes.trim().is_empty() {
                ls.push(format!("Verification Notes: {}", v.notes.trim()));
            }
            ls
        }
        None => vec![
            "Effectiveness verification is pending objective post-implementation QA inspection evidence."
                .to_string(),
        ],
    };
    doc.draw_callout_box("Verification Evidence & Conclusion", &ver_lines);

    // D8 Team Recognition & Closure
    let mut d8_lines = Vec::new();
    if let Some(recog) = d8
        .and_then(|x| x.d8_team_recognition.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        d8_lines.push(recog.to_string());
    } else if capa.status == CapaStatus::Closed {
        d8_lines.push("Cross-functional team recognized for root-cause elimination and verified closure.".to_string());
    } else {
        d8_lines.push("Pending final effectiveness verification and team closure review.".to_string());
    }
    for n in &data.notes {
        let t = n.trim();
        if !t.is_empty() {
            d8_lines.push(t.to_string());
        }
    }
    doc.draw_callout_box("D8 — Team Recognition & Closure", &d8_lines);

    let verified_by = capa
        .verification
        .as_ref()
        .map(|v| clean_person(&v.verified_by, &data.branding.legal_name));
    let verified_date = capa.verification.as_ref().map(|v| v.verified_at.to_string());
    doc.draw_signature_block(&[
        ("CAPA Champion / Lead", Some(opened_by)),
        ("Quality Assurance Verification", verified_by),
        ("Closure Date", verified_date),
    ]);

    doc.finish()
}

fn clean_person(raw: &str, fallback: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("local-owner") {
        fallback.to_string()
    } else {
        t.to_string()
    }
}

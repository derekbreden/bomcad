//! Printable Quality Management PDFs:
//! - [`render_ncr_report_pdf`]: Formal Non-Conformance Report / Material Review Board (MRB) Report PDF.
//! - [`render_capa_8d_pdf`]: Structured 8D Corrective & Preventive Action (CAPA) Report PDF.

use std::collections::BTreeSet;
use std::str::FromStr;

use bomcad_erp_core::{CompanyBranding, Currency, Money};
use bomcad_quality::{Capa, CapaStatus, Disposition, Ncr, NcrSeverity, NcrStatus};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BORDER_LIGHT, BadgeStyle, CellContent, DocumentMeta, Font, PageSize, PdfDocument,
    SLATE_MUTED, TableColumn, TableRow, ZEBRA_BG, wrap_text,
};
use crate::{format_money, format_qty, PdfError, PdfResult};

/// Complete payload for rendering a Non-Conformance Report (NCR) / MRB Disposition PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NcrReportPdfDoc {
    pub branding: CompanyBranding,
    pub ncr: Ncr,
    /// The plant's name as the record holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant_name: Option<String>,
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

fn is_uuid_36(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, ch)| match idx {
        8 | 13 | 18 | 23 => *ch == b'-',
        _ => ch.is_ascii_hexdigit(),
    })
}

fn format_journal_ref_for_pdf(raw: &str) -> String {
    let trimmed = raw.trim();
    if is_uuid_36(trimmed) {
        return format!("JE-{}", trimmed[28..].to_ascii_uppercase());
    }
    if trimmed.len() > 37 {
        let split_at = trimmed.len() - 36;
        if trimmed.is_char_boundary(split_at)
            && trimmed.as_bytes()[split_at - 1] == b'-'
            && is_uuid_36(&trimmed[split_at..])
        {
            let prefix = &trimmed[..split_at];
            let short_tail = trimmed[trimmed.len() - 8..].to_ascii_uppercase();
            return format!("{prefix}{short_tail}");
        }
    }
    trimmed.to_string()
}

/// Stock-ledger quarantine state replayed from `qm.ncr_meta` events for an NCR report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NcrQuarantineInfo {
    pub quarantined_in_stock_ledger: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantine_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantine_warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantined_qty: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantined_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gl_journal_entry_id: Option<String>,
    #[serde(default)]
    pub quarantine_released: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposition_journal_entry_id: Option<String>,
}

/// Complete payload for rendering an 8D CAPA Report PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capa8dReportPdfDoc {
    pub branding: CompanyBranding,
    pub capa: Capa,
    /// The plant's name as the record holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant_name: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

/// Renders a formal NCR / MRB Report PDF covering part/lot/serial traceability, affected quantity,
/// quarantined financial value & GL `1340` reference, defect codes, problem description, linked
/// work order/inspection evidence, and MRB disposition decision & rationale.
pub fn render_ncr_report_pdf(data: &NcrReportPdfDoc) -> PdfResult<Vec<u8>> {
    render_ncr_report_pdf_with_quarantine(data, None)
}

/// Renders a formal NCR / MRB Report PDF hydrated with stock-ledger quarantine state so the
/// header badge, quarantined value, and GL treatment reflect actual inventory transfers.
pub fn render_ncr_report_pdf_with_quarantine(
    data: &NcrReportPdfDoc,
    quarantine: Option<&NcrQuarantineInfo>,
) -> PdfResult<Vec<u8>> {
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

    let is_not_in_stock = quarantine.is_some_and(|q| {
        !q.quarantined_in_stock_ledger
            || q.quarantine_status
                .as_deref()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("not_in_stock"))
    });
    let quarantine_status_norm = quarantine
        .and_then(|q| q.quarantine_status.as_deref())
        .map(|s| s.trim().to_ascii_lowercase());

    let (sev_lbl, sev_style) = match ncr.severity {
        NcrSeverity::Critical => ("SEVERITY: CRITICAL", BadgeStyle::Fail),
        NcrSeverity::Major => ("SEVERITY: MAJOR", BadgeStyle::Warn),
        NcrSeverity::Minor => ("SEVERITY: MINOR", BadgeStyle::Neutral),
    };
    let (status_lbl, status_style) = match ncr.status {
        NcrStatus::Closed => ("CLOSED", BadgeStyle::Pass),
        NcrStatus::Dispositioned => match quarantine_status_norm.as_deref() {
            Some("released") => ("DISPOSITIONED \u{2014} RELEASED", BadgeStyle::Pass),
            Some("scrapped") => ("DISPOSITIONED \u{2014} SCRAPPED", BadgeStyle::Fail),
            Some("returned_to_vendor") => ("DISPOSITIONED \u{2014} RTV", BadgeStyle::Warn),
            Some("rework") => ("DISPOSITIONED \u{2014} REWORK", BadgeStyle::Teal),
            _ => ("DISPOSITIONED", BadgeStyle::Teal),
        },
        NcrStatus::Open if is_not_in_stock => {
            ("OPEN \u{2014} NOT IN SHELF STOCK", BadgeStyle::Warn)
        }
        NcrStatus::Open => ("QUARANTINED / OPEN", BadgeStyle::Fail),
    };

    let subtitle = format!(
        "Part {} Rev {} · Opened {}",
        ncr.part_id, ncr.revision, ncr.opened_at
    );

    doc.draw_header_banner(
        "NON-CONFORMANCE & MRB REPORT",
        ncr.id.as_str(),
        &subtitle,
        &[(status_lbl, status_style), (sev_lbl, sev_style)],
        Some(ncr.id.as_str()),
    )?;

    let quarantined_val = if is_not_in_stock {
        Money::new(Decimal::ZERO, ncr.currency)
    } else if let Some(val) = quarantine
        .and_then(|q| q.quarantined_value.as_deref())
        .and_then(|raw| Decimal::from_str(raw.trim()).ok())
    {
        Money::new(val, ncr.currency)
    } else {
        ncr.total_quarantined_value()
    };

    let quarantined_val_display = if is_not_in_stock {
        if ncr.currency == Currency::USD {
            "$0.00 (Not in shelf stock)".to_string()
        } else {
            format!("{} (Not in shelf stock)", format_money(quarantined_val))
        }
    } else if let Some(q) = quarantine
        && q.quarantine_released
    {
        let rel_lbl = match quarantine_status_norm.as_deref() {
            Some("scrapped") => "Scrapped",
            Some("returned_to_vendor") => "Returned to Vendor",
            Some("rework") => "Issued to Rework",
            _ => "Released",
        };
        format!("{} ({rel_lbl})", format_money(quarantined_val))
    } else {
        format_money(quarantined_val)
    };

    let lot_serial = match (&ncr.lot_id, &ncr.serial_no) {
        (Some(l), Some(s)) => format!("Lot {} / S/N {}", l, s),
        (Some(l), None) => format!("Lot {}", l),
        (None, Some(s)) => format!("S/N {}", s),
        (None, None) => "Not Lot/Serial Tracked".to_string(),
    };
    let gl_ref = if is_not_in_stock {
        "None \u{2014} No GL 1340 transfer (lot not in unrestricted shelf stock)".to_string()
    } else {
        let mut base = if data.quarantine_gl_account.trim().is_empty() {
            format!("1340 Quarantine (from {})", ncr.source_inventory_account)
        } else {
            format!(
                "{} (from GL {})",
                data.quarantine_gl_account.trim(),
                ncr.source_inventory_account
            )
        };
        if let Some(q) = quarantine {
            if let Some(je) = q
                .gl_journal_entry_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let display_je = format_journal_ref_for_pdf(je);
                base.push_str(&format!(" · JE {display_je}"));
            }
            if q.quarantine_released
                && let Some(dje) = q
                    .disposition_journal_entry_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let display_dje = format_journal_ref_for_pdf(dje);
                base.push_str(&format!(" · Disp JE {display_dje}"));
            }
        }
        base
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
        ("Quarantined Value", quarantined_val_display),
        ("GL Inventory Ref", gl_ref),
    ]);

    // Traceability & Linked Records card.
    let trace_left = vec![
        format!(
            "Plant / Facility: {}",
            data.plant_name.as_deref().unwrap_or(ncr.plant.as_str())
        ),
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
    if let Some(warning) = quarantine
        .and_then(|q| q.quarantine_warning.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        prob_lines.push(format!("Stock Quarantine Notice: {warning}"));
    }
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
            CellContent::Text("Not yet documented".into()),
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
    let plant = data
        .plant_name
        .clone()
        .unwrap_or_else(|| capa.plant.as_str().to_string());
    let subtitle = format!("{plant} · Linked NCRs: {ncr_list}");

    doc.draw_header_banner(
        "8D CAPA REPORT",
        capa.id.as_str(),
        &subtitle,
        &[(status_lbl, status_style), ver_badge],
        Some(capa.id.as_str()),
    )?;

    let mut linked_eco_set: BTreeSet<String> = BTreeSet::new();
    for action in &capa.corrective_actions {
        if let Some(eco) = action
            .linked_eco_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            linked_eco_set.insert(eco.to_string());
        }
    }
    let mut general_notes: Vec<String> = Vec::new();
    for n in &data.notes {
        let t = n.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = strip_prefix_ignore_ascii_case(t, "linked eco:") {
            for part in rest.split(',') {
                let eco = part.trim();
                if !eco.is_empty() {
                    linked_eco_set.insert(eco.to_string());
                }
            }
        } else {
            general_notes.push(t.to_string());
        }
    }
    let linked_ecos: Vec<String> = linked_eco_set.into_iter().collect();
    let default_linked_eco = linked_ecos.first().cloned();

    let opened_by = clean_person(&capa.opened_by, &data.branding.legal_name);
    let mut kv_items = vec![
        ("CAPA #", capa.id.as_str().to_string()),
        ("Plant", plant.clone()),
        ("Opened Date", capa.opened_at.to_string()),
        ("Opened By", opened_by.clone()),
        ("Linked NCRs", ncr_list.clone()),
        ("Status", status_lbl.to_string()),
    ];
    if !linked_ecos.is_empty() {
        kv_items.push(("Linked ECO", linked_ecos.join(", ")));
    }
    doc.draw_kv_strip(&kv_items);

    let d8 = capa.disciplines_8d.as_ref();

    // D1 Team
    match d8
        .and_then(|x| x.d1_team.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(text) => doc.draw_callout_box(
            "D1 — Cross-Functional Problem-Solving Team",
            &[text.to_string()],
        ),
        None => draw_muted_callout_box(
            &mut doc,
            "D1 — Cross-Functional Problem-Solving Team",
            "Not yet documented",
        ),
    }

    // D2 Problem Description
    match d8
        .and_then(|x| x.d2_problem_statement.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(text) => doc.draw_callout_box("D2 — Problem Statement", &[text.to_string()]),
        None => draw_muted_callout_box(&mut doc, "D2 — Problem Statement", "Not yet documented"),
    }

    // D3 Interim Containment
    match d8
        .and_then(|x| x.d3_containment.as_deref())
        .or(capa.containment_action.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(text) => doc.draw_callout_box("D3 — Interim Containment Action", &[text.to_string()]),
        None => draw_muted_callout_box(
            &mut doc,
            "D3 — Interim Containment Action",
            "Not yet documented",
        ),
    }

    // D4 Root Cause Analysis
    let mut d4_lines = Vec::new();
    if !capa.root_cause.trim().is_empty() {
        d4_lines.push(format!("Root Cause: {}", capa.root_cause.trim()));
    }
    if let Some(method) = d8
        .and_then(|x| x.d4_root_cause_method.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        d4_lines.push(format!("Analysis Methodology (5-Why / Fishbone): {method}"));
    }
    if d4_lines.is_empty() {
        draw_muted_callout_box(&mut doc, "D4 — Root Cause Analysis", "Not yet documented");
    } else {
        doc.draw_callout_box("D4 — Root Cause Analysis", &d4_lines);
    }

    // D5 & D6 Permanent Corrective Actions Table
    doc.draw_section_heading("D5 / D6 — Permanent Corrective Actions & Implementation");
    let mut d5_lines: Vec<String> = Vec::new();
    if let Some(chosen) = d8
        .and_then(|x| x.d5_chosen_corrective_action.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        d5_lines.push(chosen.to_string());
    }
    if !linked_ecos.is_empty() {
        d5_lines.push(format!("Linked ECO: {}", linked_ecos.join(", ")));
    }
    if !d5_lines.is_empty() {
        doc.draw_callout_box("D5 — Chosen Permanent Corrective Action", &d5_lines);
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
            "Not yet documented",
            "-",
            "-",
            "-",
            default_linked_eco.as_deref().unwrap_or("-"),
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
                let eco_cell = a
                    .linked_eco_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(default_linked_eco.as_deref())
                    .unwrap_or("-")
                    .to_string();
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
                    CellContent::Monospace(eco_cell),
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
        draw_muted_callout_box(
            &mut doc,
            "D7 — Preventive Actions (Systemic Recurrence Prevention)",
            "Not yet documented",
        );
    } else {
        doc.draw_callout_box("D7 — Preventive Actions (Systemic Recurrence Prevention)", &d7_lines);
    }

    // Objective Effectiveness Verification
    doc.draw_section_heading("Objective Effectiveness Verification");
    match &capa.verification {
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
            doc.draw_callout_box("Verification Evidence & Conclusion", &ls);
        }
        None => draw_muted_callout_box(
            &mut doc,
            "Verification Evidence & Conclusion",
            "Not yet documented",
        ),
    }

    // D8 Team Recognition & Closure
    let mut d8_lines = Vec::new();
    if let Some(recog) = d8
        .and_then(|x| x.d8_team_recognition.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        d8_lines.push(recog.to_string());
    }
    d8_lines.extend(general_notes);
    if d8_lines.is_empty() {
        draw_muted_callout_box(&mut doc, "D8 — Team Recognition & Closure", "Not yet documented");
    } else {
        doc.draw_callout_box("D8 — Team Recognition & Closure", &d8_lines);
    }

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

fn draw_muted_callout_box(doc: &mut PdfDocument, title: &str, text: &str) {
    let cw = doc.content_width();
    let inner_w = cw - 16.0;
    let font_size = 7.8;
    let line_h = 10.2;
    let lines = wrap_text(text, Font::Helvetica, font_size, inner_w);
    let h = 18.0 + lines.len().max(1) as f64 * line_h + 8.0;
    doc.ensure_space(h + 8.0);

    let x = doc.margin_left();
    let y_top = doc.cursor_y();
    let y_bottom = y_top - h;
    doc.draw_rect(x, y_bottom, cw, h, Some(ZEBRA_BG), Some((BORDER_LIGHT, 0.6)));
    doc.draw_rect(x, y_bottom, 3.0, h, Some(BORDER_LIGHT), None);
    doc.draw_text(
        x + 9.0,
        y_top - 13.0,
        &title.to_ascii_uppercase(),
        Font::HelveticaBold,
        7.5,
        SLATE_MUTED,
    );
    let mut ly = y_top - 25.0;
    for l in &lines {
        doc.draw_text(x + 9.0, ly, l, Font::Helvetica, font_size, SLATE_MUTED);
        ly -= line_h;
    }
    doc.set_cursor_y(y_bottom - 10.0);
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn clean_person(raw: &str, fallback: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("local-owner") {
        fallback.to_string()
    } else {
        t.to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use bomcad_erp_core::{CompanyCode, Currency, LotId, Money, PartId, PlantId, Qty, Revision, Unit};
    use bomcad_quality::{CapaId, CorrectiveAction, DispositionDecision, NcrId};
    use chrono::NaiveDate;
    use flate2::read::ZlibDecoder;

    use super::*;
    use crate::pdf_writer::decode_winansi_byte;

    fn extract_pdf_text(pdf: &[u8]) -> String {
        let mut raw = String::new();
        let mut pos = 0usize;
        while let Some(rel) = pdf[pos..].windows(6).position(|w| w == b"stream") {
            let st = pos + rel + 6;
            let data_start = if pdf.get(st) == Some(&b'\r') && pdf.get(st + 1) == Some(&b'\n') {
                st + 2
            } else if matches!(pdf.get(st), Some(b'\n' | b'\r')) {
                st + 1
            } else {
                pos = st;
                continue;
            };
            let Some(end_rel) = pdf[data_start..].windows(9).position(|w| w == b"endstream") else {
                break;
            };
            let mut chunk = &pdf[data_start..data_start + end_rel];
            if chunk.ends_with(b"\r\n") {
                chunk = &chunk[..chunk.len() - 2];
            } else if chunk.ends_with(b"\n") || chunk.ends_with(b"\r") {
                chunk = &chunk[..chunk.len() - 1];
            }
            let mut dec = ZlibDecoder::new(chunk);
            let mut buf = Vec::new();
            if dec.read_to_end(&mut buf).is_ok() {
                raw.push_str(&String::from_utf8_lossy(&buf));
            } else {
                raw.push_str(&String::from_utf8_lossy(chunk));
            }
            raw.push('\n');
            pos = data_start + end_rel + 9;
        }
        unescape_pdf_literals(&raw)
    }

    fn unescape_pdf_literals(input: &str) -> String {
        let bytes = input.as_bytes();
        let mut out = String::with_capacity(input.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'(' => {
                        out.push('(');
                        i += 2;
                    }
                    b')' => {
                        out.push(')');
                        i += 2;
                    }
                    b'\\' => {
                        out.push('\\');
                        i += 2;
                    }
                    b'0'..=b'3' if i + 3 < bytes.len()
                        && matches!(bytes[i + 2], b'0'..=b'7')
                        && matches!(bytes[i + 3], b'0'..=b'7') =>
                    {
                        let oct = &input[i + 1..i + 4];
                        if let Ok(val) = u8::from_str_radix(oct, 8) {
                            out.push(decode_winansi_byte(val));
                        }
                        i += 4;
                    }
                    _ => {
                        out.push(bytes[i] as char);
                        i += 1;
                    }
                }
            } else {
                out.push(bytes[i] as char);
                i += 1;
            }
        }
        out
    }

    #[test]
    fn capa_8d_pdf_prints_not_yet_documented_for_blank_d3_d7_and_displays_linked_eco() {
        let capa = Capa {
            id: CapaId::new("CAPA-2026-0042"),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("P100"),
            ncr_ids: vec![NcrId::new("NCR-2026-0010")],
            root_cause: "Spindle runout exceeded 0.02 mm tolerance on bore finish pass.".to_string(),
            containment_action: None,
            corrective_actions: vec![CorrectiveAction {
                action_id: "CA-1".to_string(),
                description: "Update CNC bore probing routine and spindle alignment check."
                    .to_string(),
                owner: "Dr. Alan Brooks".to_string(),
                due_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                completed_at: None,
                linked_eco_id: Some("ECO-2026-001".to_string()),
            }],
            preventive_actions: Vec::new(),
            status: CapaStatus::Open,
            opened_by: "Kelly Morales".to_string(),
            opened_at: NaiveDate::from_ymd_opt(2026, 5, 12).unwrap(),
            verification: None,
            disciplines_8d: None,
        };
        let bytes = render_capa_8d_pdf(&Capa8dReportPdfDoc {
            branding: CompanyBranding::minimal("Midwest Hydraulic Components Inc."),
            plant_name: None,
            capa,
            notes: Vec::new(),
            page_size_a4: false,
        })
        .expect("render 8D CAPA PDF");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("Not yet documented"));
        assert!(!text.contains("100% containment sort initiated"));
        assert!(!text.contains("Update FMEA, control plans"));
        assert!(text.contains("Linked ECO: ECO-2026-001"));
        assert!(text.contains("CA-1"));
        assert!(text.contains("ECO-2026-001"));
    }

    fn sample_ncr() -> Ncr {
        Ncr {
            id: NcrId::new("NCR-2026-0088"),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("P100"),
            inspection_record_id: Some("INSP-099".to_string()),
            part_id: PartId::new("MHC-SPOOL-01"),
            revision: Revision::new("B"),
            lot_id: Some(LotId::new("LOT-INCOMING-04")),
            serial_no: None,
            affected_qty: Qty::new(Decimal::from(5), Unit::Ea),
            unit_cost: Decimal::from(49),
            currency: Currency::USD,
            source_inventory_account: "1320".to_string(),
            severity: NcrSeverity::Major,
            description: "Spool diameter out of tolerance by +0.04 mm.".to_string(),
            defect_codes: vec!["DIM-OD".to_string()],
            status: NcrStatus::Open,
            opened_by: "Kelly Morales".to_string(),
            opened_at: NaiveDate::from_ymd_opt(2026, 5, 14).unwrap(),
            disposition: None,
            capa_id: None,
            wbs_id: None,
            work_order_id: Some("WO-2026-101".to_string()),
        }
    }

    #[test]
    fn ncr_pdf_reports_not_in_shelf_stock_without_gl_1340_transfer() {
        let ncr = sample_ncr();
        let doc = NcrReportPdfDoc {
            branding: CompanyBranding::minimal("Midwest Hydraulic Components Inc."),
            plant_name: None,
            ncr,
            part_name: Some("Hardened Valve Spool".to_string()),
            quarantine_gl_account: "1340 Quarantine Inventory".to_string(),
            notes: Vec::new(),
            page_size_a4: false,
        };
        let quarantine = NcrQuarantineInfo {
            quarantined_in_stock_ledger: false,
            quarantine_status: Some("not_in_stock".to_string()),
            quarantine_warning: Some(
                "No unrestricted shelf stock of 'MHC-SPOOL-01' (lot 'LOT-INCOMING-04') was available for 5 ea."
                    .to_string(),
            ),
            quarantined_qty: Some("0".to_string()),
            quarantined_value: Some("0".to_string()),
            gl_journal_entry_id: None,
            quarantine_released: false,
            disposition_journal_entry_id: None,
        };

        let bytes =
            render_ncr_report_pdf_with_quarantine(&doc, Some(&quarantine)).expect("render NCR PDF");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("OPEN \u{2014} NOT IN SHELF STOCK"));
        assert!(!text.contains("QUARANTINED / OPEN"));
        assert!(text.contains("$0.00 (Not in shelf stock)"));
        assert!(!text.contains("245.00"));
        assert!(text.contains("None \u{2014} No GL 1340 transfer"));
        assert!(text.contains("unrestricted shelf stock"));
        assert!(!text.contains("1340 Quarantine Inventory (from GL 1320)"));
        assert!(text.contains("No unrestricted shelf stock of 'MHC-SPOOL-01'"));
    }

    #[test]
    fn ncr_pdf_reports_real_quarantine_value_journal_entry_and_mrb_release() {
        let mut ncr = sample_ncr();
        ncr.status = NcrStatus::Dispositioned;
        ncr.disposition = Some(DispositionDecision {
            disposition: Disposition::UseAsIs,
            decided_by: "Marcus Patel".to_string(),
            decided_at: NaiveDate::from_ymd_opt(2026, 5, 16).unwrap(),
            rationale: "Accepted under engineering concession.".to_string(),
            concession_approver: Some("Dr. Alan Brooks".to_string()),
            rework_routing_id: None,
            vendor_rma_ref: None,
            financial_impact: Some(Money::new(Decimal::from(245), Currency::USD)),
        });
        let doc = NcrReportPdfDoc {
            branding: CompanyBranding::minimal("Midwest Hydraulic Components Inc."),
            plant_name: None,
            ncr,
            part_name: Some("Hardened Valve Spool".to_string()),
            quarantine_gl_account: "1340 Quarantine Inventory".to_string(),
            notes: Vec::new(),
            page_size_a4: false,
        };
        let quarantine = NcrQuarantineInfo {
            quarantined_in_stock_ledger: true,
            quarantine_status: Some("released".to_string()),
            quarantine_warning: None,
            quarantined_qty: Some("5".to_string()),
            quarantined_value: Some("245.00".to_string()),
            gl_journal_entry_id: Some("JE-Q-1001".to_string()),
            quarantine_released: true,
            disposition_journal_entry_id: Some("JE-REL-1002".to_string()),
        };

        let bytes =
            render_ncr_report_pdf_with_quarantine(&doc, Some(&quarantine)).expect("render NCR PDF");
        let text = extract_pdf_text(&bytes);

        assert!(text.contains("DISPOSITIONED \u{2014} RELEASED"));
        assert!(text.contains("245.00 USD (Released)"));
        assert!(text.contains("JE JE-Q-1001"));
        assert!(text.contains("Disp JE JE-REL-1002"));
    }

    #[test]
    fn ncr_pdf_renders_sequential_voucher_ids_and_abbreviates_uuid_refs() {
        assert_eq!(format_journal_ref_for_pdf("JE-2026-0042"), "JE-2026-0042");
        assert_eq!(
            format_journal_ref_for_pdf("JE-RTV-NCR-2026-0001-0001"),
            "JE-RTV-NCR-2026-0001-0001"
        );
        assert_eq!(
            format_journal_ref_for_pdf("JE-01a2770b-4e8c-7f12-9b3a-5c6d7e8f9012"),
            "JE-7E8F9012"
        );
        assert_eq!(
            format_journal_ref_for_pdf("JE-REV-01a2770b-4e8c-7f12-9b3a-5c6d7e8f9012"),
            "JE-REV-7E8F9012"
        );
        assert_eq!(
            format_journal_ref_for_pdf("01a2770b-4e8c-7f12-9b3a-5c6d7e8f9012"),
            "JE-7E8F9012"
        );
        assert_eq!(
            format_journal_ref_for_pdf("JE-ÜBER-2026-0001-0002-0003-0004-0005-0006"),
            "JE-ÜBER-2026-0001-0002-0003-0004-0005-0006"
        );

        let doc = NcrReportPdfDoc {
            branding: CompanyBranding::minimal("Midwest Hydraulic Components Inc."),
            plant_name: None,
            ncr: sample_ncr(),
            part_name: Some("Hardened Valve Spool".to_string()),
            quarantine_gl_account: "1340 Quarantine Inventory".to_string(),
            notes: Vec::new(),
            page_size_a4: false,
        };

        let seq_quarantine = NcrQuarantineInfo {
            quarantined_in_stock_ledger: true,
            quarantine_status: Some("released".to_string()),
            quarantine_warning: None,
            quarantined_qty: Some("5".to_string()),
            quarantined_value: Some("245.00".to_string()),
            gl_journal_entry_id: Some("JE-2026-0042".to_string()),
            quarantine_released: true,
            disposition_journal_entry_id: Some("JE-2026-0043".to_string()),
        };
        let seq_pdf = render_ncr_report_pdf_with_quarantine(&doc, Some(&seq_quarantine))
            .expect("render sequential voucher NCR PDF");
        let seq_text = extract_pdf_text(&seq_pdf);
        assert!(seq_text.contains("JE-2026-0042"));
        assert!(seq_text.contains("JE-2026-0043"));
        assert!(!seq_text.contains("01a2770b"));

        let uuid_quarantine = NcrQuarantineInfo {
            quarantined_in_stock_ledger: true,
            quarantine_status: Some("released".to_string()),
            quarantine_warning: None,
            quarantined_qty: Some("5".to_string()),
            quarantined_value: Some("245.00".to_string()),
            gl_journal_entry_id: Some("JE-01a2770b-4e8c-7f12-9b3a-5c6d7e8f9012".to_string()),
            quarantine_released: true,
            disposition_journal_entry_id: Some(
                "JE-REV-01a2770b-99aa-7c01-8123-abcdef123456".to_string(),
            ),
        };
        let uuid_pdf = render_ncr_report_pdf_with_quarantine(&doc, Some(&uuid_quarantine))
            .expect("render abbreviated uuid NCR PDF");
        let uuid_text = extract_pdf_text(&uuid_pdf);
        assert!(uuid_text.contains("JE-7E8F9012"));
        assert!(uuid_text.contains("JE-REV-EF123456"));
        assert!(!uuid_text.contains("01a2770b"));
        assert!(!uuid_text.contains("4e8c-7f12"));
        assert!(!uuid_text.contains("99aa-7c01"));
    }
}

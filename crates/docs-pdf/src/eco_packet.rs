//! Formal Engineering Change Order / Notice (ECO / ECN) Release Package PDF generator
//! (`render_eco_release_packet_pdf`).

use bomcad_erp_core::CompanyBranding;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{format_qty, PdfError, PdfResult};

/// One redline BOM delta line in an ECO / ECN release package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoBomDeltaLine {
    /// `"add"`, `"remove"`, `"replace_part"`, or `"change_qty"`.
    pub action: String,
    pub part_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_part_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub qty_per: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One redline routing delta line in an ECO / ECN release package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoRoutingDeltaLine {
    pub action: String,
    pub seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_center: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub setup_min: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub run_min_per_unit: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One CCB stage approval or review sign-off record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoApprovalSignoff {
    pub stage_name: String,
    pub role: String,
    pub reviewer: String,
    pub decision: String,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// One engineering release checklist verification item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoChecklistEntry {
    pub label: String,
    pub required: bool,
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

/// Manufacturing & supply-chain blast-radius / impact analysis summary for an ECO.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoImpactSummary {
    #[serde(default)]
    pub open_work_orders: Vec<String>,
    #[serde(default)]
    pub open_purchase_orders: Vec<String>,
    #[serde(default)]
    pub stale_nc_programs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_impact_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_impact_summary: Option<String>,
}

/// Complete payload for rendering a formal ECO / ECN Release Package PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoReleasePacketDoc {
    pub eco_id: String,
    pub branding: CompanyBranding,
    pub title: String,
    pub reason: String,
    pub priority: String,
    pub status: String,
    pub part_id: String,
    pub from_rev: String,
    pub to_rev: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_date: Option<NaiveDate>,
    #[serde(default)]
    pub affected_parts: Vec<String>,
    #[serde(default)]
    pub bom_deltas: Vec<EcoBomDeltaLine>,
    #[serde(default)]
    pub routing_deltas: Vec<EcoRoutingDeltaLine>,
    #[serde(default)]
    pub impact: EcoImpactSummary,
    #[serde(default)]
    pub approvals: Vec<EcoApprovalSignoff>,
    #[serde(default)]
    pub checklist: Vec<EcoChecklistEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafted_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ncr_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_capa_id: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

/// Resolved approver and document-control release signers for the ECO packet signature block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoPacketSigners {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccb_chair: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_control: Option<String>,
}

/// Renders a formal ECO / ECN Release Package PDF covering revision cutover, redline BOM &
/// routing deltas, blast-radius impact analysis, CCB stage approvals, and checklist verification.
pub fn render_eco_release_packet_pdf(data: &EcoReleasePacketDoc) -> PdfResult<Vec<u8>> {
    render_eco_release_packet_pdf_with_signers(data, None)
}

/// Renders a formal ECO / ECN Release Package PDF with explicit CCB Chair and Document Control
/// release signers populated in the signature block when approvals or implementation exist.
pub fn render_eco_release_packet_pdf_with_signers(
    data: &EcoReleasePacketDoc,
    signers: Option<&EcoPacketSigners>,
) -> PdfResult<Vec<u8>> {
    if data.eco_id.trim().is_empty() {
        return Err(PdfError::InvalidInput("eco_id cannot be empty".into()));
    }
    if data.branding.legal_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "branding.legal_name cannot be empty".into(),
        ));
    }
    if data.part_id.trim().is_empty() {
        return Err(PdfError::InvalidInput("part_id cannot be empty".into()));
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let mut meta = DocumentMeta::from_branding(
        format!("ECO Release Package {} — {}", data.eco_id, data.part_id),
        format!(
            "{} · ECO/ECN {} · {} ({} -> {})",
            data.branding.legal_name, data.eco_id, data.part_id, data.from_rev, data.to_rev
        ),
        &data.branding,
    );
    meta.show_barcode = true;
    meta.subject = format!("Engineering Change Order {} ({})", data.eco_id, data.title);

    let mut doc = PdfDocument::new(page_size, meta);

    let status_upper = if data.status.trim().is_empty() {
        "DRAFT".to_string()
    } else {
        data.status.trim().replace('_', " ").to_ascii_uppercase()
    };
    let status_style = match status_upper.as_str() {
        "IMPLEMENTED" | "RELEASED" | "APPROVED" => BadgeStyle::Pass,
        "REJECTED" | "CANCELLED" => BadgeStyle::Fail,
        "PENDING APPROVAL" | "IN REVIEW" | "CHANGES REQUESTED" => BadgeStyle::Warn,
        _ => BadgeStyle::Teal,
    };
    let is_released_or_implemented = matches!(status_upper.as_str(), "IMPLEMENTED" | "RELEASED");

    let prio_upper = if data.priority.trim().is_empty() {
        "STANDARD".to_string()
    } else {
        data.priority.trim().to_ascii_uppercase()
    };
    let prio_style = match prio_upper.as_str() {
        "CRITICAL" | "URGENT" | "SAFETY" | "HIGH" => BadgeStyle::Fail,
        "EXPEDITE" | "ELEVATED" => BadgeStyle::Warn,
        _ => BadgeStyle::Neutral,
    };
    let prio_badge = format!("PRIORITY: {prio_upper}");

    let subtitle = format!(
        "{} · Part {} (Rev {} -> Rev {})",
        data.title, data.part_id, data.from_rev, data.to_rev
    );
    let qr_uri = format!("bomcad://ecm/ecos/{}", data.eco_id);

    doc.draw_header_banner(
        "ECO / ECN RELEASE PACKET",
        &data.eco_id,
        &subtitle,
        &[
            (status_upper.as_str(), status_style),
            (prio_badge.as_str(), prio_style),
        ],
        Some(&qr_uri),
        Some(&data.eco_id),
    )?;
    doc.advance_y(-4.0);

    let eff_date_str = data
        .effective_date
        .map(|d| d.to_string())
        .unwrap_or_else(|| "Upon Release".to_string());
    let mut kv = vec![
        ("ECO / ECN #", data.eco_id.clone()),
        ("Primary Part", data.part_id.clone()),
        (
            "Effective Revision",
            format!("Rev {} -> Rev {}", data.from_rev, data.to_rev),
        ),
        ("Effective Date", eff_date_str),
        ("Priority", prio_upper),
        ("Status", status_upper),
    ];
    if let Some(ref ncr) = data.source_ncr_id
        && !ncr.trim().is_empty()
    {
        kv.push(("Linked NCR", ncr.trim().to_string()));
    }
    if let Some(ref capa) = data.source_capa_id
        && !capa.trim().is_empty()
    {
        kv.push(("Linked CAPA", capa.trim().to_string()));
    }
    doc.draw_kv_strip(&kv);
    doc.advance_y(-4.0);

    // Scope, Reason & Affected Parts.
    let mut summary_lines = vec![
        format!("Change Title: {}", data.title),
        format!(
            "Engineering Reason: {}",
            if data.reason.trim().is_empty() {
                "Controlled Engineering Revision"
            } else {
                data.reason.trim()
            }
        ),
    ];
    if !data.affected_parts.is_empty() {
        summary_lines.push(format!("Affected Parts: {}", data.affected_parts.join(", ")));
    }
    for n in &data.notes {
        let t = n.trim();
        if !t.is_empty() {
            summary_lines.push(t.to_string());
        }
    }
    doc.draw_callout_box("Change Scope & Engineering Rationale", &summary_lines);
    doc.advance_y(-4.0);

    // 1. Redline BOM Deltas Table.
    doc.draw_section_heading(&format!(
        "Redline BOM Deltas ({} change{})",
        data.bom_deltas.len(),
        if data.bom_deltas.len() == 1 { "" } else { "s" }
    ));
    let bom_cols = vec![
        TableColumn::new("Action", 72.0, Align::Center),
        TableColumn::new("Component Part", 104.0, Align::Left),
        TableColumn::new("Replacement Part", 104.0, Align::Left),
        TableColumn::new("Qty / UoM", 72.0, Align::Right),
        TableColumn::new("Redline Note", 188.0, Align::Left),
    ];
    let bom_rows: Vec<TableRow> = if data.bom_deltas.is_empty() {
        vec![TableRow::texts([
            "-",
            "No BOM structure modifications",
            "-",
            "-",
            "Drawing/specification or routing revision only.",
        ])]
    } else {
        data.bom_deltas
            .iter()
            .map(|d| {
                let (act_lbl, act_style) = match d.action.trim().to_ascii_lowercase().as_str() {
                    "add" => ("ADD", BadgeStyle::Pass),
                    "remove" | "delete" => ("REMOVE", BadgeStyle::Fail),
                    "replace" | "replace_part" => ("REPLACE", BadgeStyle::Warn),
                    _ => ("CHANGE QTY", BadgeStyle::Teal),
                };
                let qty_txt = match (d.qty_per, d.unit.as_deref()) {
                    (Some(q), Some(u)) if !u.trim().is_empty() => {
                        format!("{} {}", format_qty(q), u.trim())
                    }
                    (Some(q), _) => format_qty(q),
                    _ => "-".to_string(),
                };
                TableRow::new(vec![
                    CellContent::Badge(act_lbl.to_string(), act_style),
                    CellContent::Monospace(d.part_id.clone()),
                    CellContent::Monospace(
                        d.replacement_part_id
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("-")
                            .to_string(),
                    ),
                    CellContent::Monospace(qty_txt),
                    CellContent::Text(d.note.clone().unwrap_or_else(|| "-".to_string())),
                ])
            })
            .collect()
    };
    doc.draw_table(&bom_cols, &bom_rows);
    doc.advance_y(-4.0);

    // 2. Redline Routing Deltas Table.
    doc.draw_section_heading(&format!(
        "Redline Routing Deltas ({} change{})",
        data.routing_deltas.len(),
        if data.routing_deltas.len() == 1 { "" } else { "s" }
    ));
    let rt_cols = vec![
        TableColumn::new("Action", 68.0, Align::Center),
        TableColumn::new("Op Seq", 46.0, Align::Center),
        TableColumn::new("Operation", 122.0, Align::Left),
        TableColumn::new("Work Center", 92.0, Align::Left),
        TableColumn::new("Setup / Run (min)", 88.0, Align::Right),
        TableColumn::new("Note", 124.0, Align::Left),
    ];
    let rt_rows: Vec<TableRow> = if data.routing_deltas.is_empty() {
        vec![TableRow::texts([
            "-",
            "-",
            "No routing operation changes",
            "-",
            "-",
            "-",
        ])]
    } else {
        data.routing_deltas
            .iter()
            .map(|r| {
                let (act_lbl, act_style) = match r.action.trim().to_ascii_lowercase().as_str() {
                    "add" => ("ADD", BadgeStyle::Pass),
                    "remove" | "delete" => ("REMOVE", BadgeStyle::Fail),
                    _ => ("UPDATE", BadgeStyle::Warn),
                };
                let times = match (r.setup_min, r.run_min_per_unit) {
                    (Some(s), Some(run)) => format!("{} / {}", format_qty(s), format_qty(run)),
                    (Some(s), None) => format!("{} / -", format_qty(s)),
                    (None, Some(run)) => format!("- / {}", format_qty(run)),
                    (None, None) => "-".to_string(),
                };
                TableRow::new(vec![
                    CellContent::Badge(act_lbl.to_string(), act_style),
                    CellContent::Monospace(r.seq.to_string()),
                    CellContent::Text(r.op_name.clone().unwrap_or_else(|| "-".to_string())),
                    CellContent::Monospace(
                        r.work_center.clone().unwrap_or_else(|| "-".to_string()),
                    ),
                    CellContent::Monospace(times),
                    CellContent::Text(r.note.clone().unwrap_or_else(|| "-".to_string())),
                ])
            })
            .collect()
    };
    doc.draw_table(&rt_cols, &rt_rows);
    doc.advance_y(-4.0);

    // 3. Impact / Blast-Radius Analysis.
    let mut impact_lines = Vec::new();
    if data.impact.open_work_orders.is_empty()
        && data.impact.open_purchase_orders.is_empty()
        && data.impact.stale_nc_programs.is_empty()
    {
        impact_lines.push(
            "Active Exposure: Open Work Orders (0): None · Open Purchase Orders (0): None · Stale NC/CAM Programs (0): None"
                .to_string(),
        );
    } else {
        impact_lines.push(format!(
            "Open / Held Work Orders ({}): {}",
            data.impact.open_work_orders.len(),
            if data.impact.open_work_orders.is_empty() {
                "None impacted".to_string()
            } else {
                data.impact.open_work_orders.join(", ")
            }
        ));
        impact_lines.push(format!(
            "Open Purchase Orders ({}): {}",
            data.impact.open_purchase_orders.len(),
            if data.impact.open_purchase_orders.is_empty() {
                "None impacted".to_string()
            } else {
                data.impact.open_purchase_orders.join(", ")
            }
        ));
        impact_lines.push(format!(
            "Stale NC / CAM Programs ({}): {}",
            data.impact.stale_nc_programs.len(),
            if data.impact.stale_nc_programs.is_empty() {
                "None impacted".to_string()
            } else {
                data.impact.stale_nc_programs.join(", ")
            }
        ));
    }
    impact_lines.push(format!(
        "Cost Impact Summary: {}",
        data.impact
            .cost_impact_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Standard BOM cost rollup to be evaluated at implementation.")
    ));
    impact_lines.push(format!(
        "Schedule Impact Summary: {}",
        data.impact
            .schedule_impact_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Cutover planned per Effective Date; verify active shop-floor WIP.")
    ));
    doc.draw_callout_box(
        "Manufacturing & Supply-Chain Blast-Radius Impact",
        &impact_lines,
    );
    doc.advance_y(-4.0);

    // 4. CCB Stage Approvals & Sign-Offs Table.
    doc.draw_section_heading("Change Control Board (CCB) Stage Approvals & Sign-Offs");
    let app_cols = vec![
        TableColumn::new("Stage", 108.0, Align::Left),
        TableColumn::new("Role", 120.0, Align::Left),
        TableColumn::new("Reviewer", 74.0, Align::Left),
        TableColumn::new("Decision", 66.0, Align::Center),
        TableColumn::new("Timestamp", 64.0, Align::Left),
        TableColumn::new("Comment", 108.0, Align::Left),
    ];
    let app_rows: Vec<TableRow> = if data.approvals.is_empty() {
        vec![TableRow::texts([
            "Pending CCB Review",
            "-",
            "-",
            "PENDING",
            "-",
            "No stage sign-offs recorded yet.",
        ])]
    } else {
        data.approvals
            .iter()
            .map(|a| {
                let dec_upper = a.decision.trim().replace('_', " ").to_ascii_uppercase();
                let dec_style = match dec_upper.as_str() {
                    "APPROVED" | "APPROVE" | "SIGNED" => BadgeStyle::Pass,
                    "REJECTED" | "REJECT" => BadgeStyle::Fail,
                    "CHANGES REQUESTED" => BadgeStyle::Warn,
                    _ => BadgeStyle::Neutral,
                };
                let reviewer = clean_actor_label(&a.reviewer, &data.branding.legal_name);
                TableRow::new(vec![
                    CellContent::Bold(a.stage_name.clone()),
                    CellContent::Text(a.role.clone()),
                    CellContent::Text(reviewer),
                    CellContent::Badge(dec_upper, dec_style),
                    CellContent::Monospace(a.timestamp.clone()),
                    CellContent::Text(a.comment.clone().unwrap_or_else(|| "-".to_string())),
                ])
            })
            .collect()
    };
    doc.draw_table(&app_cols, &app_rows);
    doc.advance_y(-4.0);

    // 5. Release Checklist Verification Status.
    doc.draw_section_heading("Release Checklist Verification");
    let chk_cols = vec![
        TableColumn::new("Checklist Requirement", 242.0, Align::Left),
        TableColumn::new("Gate", 64.0, Align::Center),
        TableColumn::new("Status", 72.0, Align::Center),
        TableColumn::new("Verified By", 90.0, Align::Left),
        TableColumn::new("Date", 72.0, Align::Left),
    ];
    let chk_rows: Vec<TableRow> = if data.checklist.is_empty() {
        vec![TableRow::texts([
            "No custom workflow checklist items attached.",
            "-",
            "-",
            "-",
            "-",
        ])]
    } else {
        data.checklist
            .iter()
            .map(|c| {
                let (st_lbl, st_style) = if c.completed {
                    ("VERIFIED", BadgeStyle::Pass)
                } else if c.required {
                    ("REQUIRED", BadgeStyle::Warn)
                } else {
                    ("OPEN", BadgeStyle::Neutral)
                };
                TableRow::new(vec![
                    CellContent::Text(c.label.clone()),
                    CellContent::Text(if c.required { "Mandatory" } else { "Optional" }.into()),
                    CellContent::Badge(st_lbl.to_string(), st_style),
                    CellContent::Text(
                        c.completed_by
                            .as_deref()
                            .map(|s| clean_actor_label(s, &data.branding.legal_name))
                            .unwrap_or_else(|| "-".to_string()),
                    ),
                    CellContent::Monospace(
                        c.completed_at
                            .as_deref()
                            .map(|s| s.chars().take(10).collect())
                            .unwrap_or_else(|| "-".to_string()),
                    ),
                ])
            })
            .collect()
    };
    doc.draw_table(&chk_cols, &chk_rows);
    doc.advance_y(-6.0);

    let originator = data
        .drafted_by
        .as_deref()
        .map(|s| clean_actor_label(s, &data.branding.legal_name));
    let fallback_ccb = data
        .approvals
        .iter()
        .rev()
        .find(|a| {
            let dec = a.decision.trim().replace('_', " ").to_ascii_uppercase();
            let rev = a.reviewer.trim();
            matches!(dec.as_str(), "APPROVED" | "APPROVE" | "SIGNED")
                && !rev.is_empty()
                && rev != "-"
        })
        .map(|a| {
            let name = clean_actor_label(&a.reviewer, &data.branding.legal_name);
            let date_prefix: String = a.timestamp.trim().chars().take(10).collect();
            if date_prefix.len() == 10 && date_prefix.chars().nth(4) == Some('-') {
                format!("{name} ({date_prefix})")
            } else {
                name
            }
        });
    let ccb_chair = signers
        .and_then(|s| s.ccb_chair.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| fallback_ccb.clone());
    let doc_control = signers
        .and_then(|s| s.document_control.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            if is_released_or_implemented {
                let base = fallback_ccb.or_else(|| originator.clone())?;
                if base.contains('(') {
                    Some(base)
                } else if let Some(eff) = data.effective_date {
                    Some(format!("{base} ({eff})"))
                } else {
                    Some(base)
                }
            } else {
                None
            }
        });
    doc.draw_signature_block(&[
        ("Originating Engineer", originator),
        ("Change Control Board Chair", ccb_chair),
        ("Document Control Release", doc_control),
    ]);

    doc.finish()
}

fn clean_actor_label(raw: &str, fallback: &str) -> String {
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
                    b'0'..=b'3'
                        if i + 3 < bytes.len()
                            && matches!(bytes[i + 2], b'0'..=b'7')
                            && matches!(bytes[i + 3], b'0'..=b'7') =>
                    {
                        if let Ok(val) = u8::from_str_radix(&input[i + 1..i + 4], 8) {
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

    fn sample_eco_doc(status: &str) -> EcoReleasePacketDoc {
        EcoReleasePacketDoc {
            eco_id: "ECO-2026-040".to_string(),
            branding: CompanyBranding::minimal("Midwest Hydraulic Components Inc."),
            title: "Upgrade Seal Groove Chamfer".to_string(),
            reason: "Eliminate seal weeping under 3000 PSI cycle test.".to_string(),
            priority: "high".to_string(),
            status: status.to_string(),
            part_id: "MHC-VALVE-BODY".to_string(),
            from_rev: "A".to_string(),
            to_rev: "B".to_string(),
            effective_date: NaiveDate::from_ymd_opt(2026, 5, 20),
            affected_parts: vec!["MHC-VALVE-BODY".to_string()],
            bom_deltas: Vec::new(),
            routing_deltas: Vec::new(),
            impact: EcoImpactSummary::default(),
            approvals: vec![EcoApprovalSignoff {
                stage_name: "Engineering Review".to_string(),
                role: "Engineering".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: Some("Required upon submission".to_string()),
            }],
            checklist: vec![EcoChecklistEntry {
                label: "3D CAD model and drawing revision updated".to_string(),
                required: true,
                completed: false,
                completed_by: None,
                completed_at: None,
            }],
            drafted_by: Some("Dr. Alan Brooks".to_string()),
            source_ncr_id: None,
            source_capa_id: None,
            notes: Vec::new(),
            page_size_a4: false,
        }
    }

    #[test]
    fn eco_packet_keeps_release_signers_blank_in_draft_and_populates_when_implemented() {
        let draft = sample_eco_doc("draft");
        let draft_pdf = render_eco_release_packet_pdf_with_signers(
            &draft,
            Some(&EcoPacketSigners::default()),
        )
        .expect("render draft ECO packet");
        let draft_text = extract_pdf_text(&draft_pdf);
        assert!(draft_text.contains("Engineering Review"));
        assert!(draft_text.contains("3D CAD model and drawing revision updated"));
        assert!(!draft_text.contains("Pending CCB Review"));
        assert!(!draft_text.contains("No custom workflow checklist items attached."));
        assert!(draft_text.contains("Dr. Alan Brooks"));

        let mut released = sample_eco_doc("implemented");
        released.approvals = vec![EcoApprovalSignoff {
            stage_name: "Engineering Review".to_string(),
            role: "Engineering".to_string(),
            reviewer: "Elena Rostova".to_string(),
            decision: "approved".to_string(),
            timestamp: "2026-05-18T14:00:00Z".to_string(),
            comment: Some("Approved after pressure cycle check.".to_string()),
        }];
        let released_pdf = render_eco_release_packet_pdf_with_signers(
            &released,
            Some(&EcoPacketSigners {
                ccb_chair: Some("Elena Rostova (2026-05-18)".to_string()),
                document_control: Some("Dana Admin (2026-05-19)".to_string()),
            }),
        )
        .expect("render implemented ECO packet");
        let released_text = extract_pdf_text(&released_pdf);
        assert!(released_text.contains("Elena Rostova (2026-05-18)"));
        assert!(released_text.contains("Dana Admin (2026-05-19)"));
    }

    #[test]
    fn draft_eco_packet_with_standard_ccb_and_checklist_fits_on_single_page() {
        let mut draft = sample_eco_doc("draft");
        draft.bom_deltas = vec![EcoBomDeltaLine {
            action: "replace_part".to_string(),
            part_id: "SEAL-BUNA-214".to_string(),
            replacement_part_id: Some("SEAL-VITON-214".to_string()),
            qty_per: Some(Decimal::from(2)),
            unit: Some("EA".to_string()),
            note: Some("Upgrade to high-temp Viton elastomer".to_string()),
        }];
        draft.routing_deltas = Vec::new();
        draft.impact = EcoImpactSummary {
            open_work_orders: Vec::new(),
            open_purchase_orders: Vec::new(),
            stale_nc_programs: Vec::new(),
            cost_impact_summary: Some(
                "Material +$2.40/unit · Labor $0.00/unit · Setup $0.00/batch · Total Cost Delta (0 SO): $0.00 · Margin Delta: $0.00"
                    .to_string(),
            ),
            schedule_impact_summary: Some(
                "Max Delivery Slip: 0 day(s) (Material LT +0d, Routing +0d) · 0 open WO(s), 0 open PO(s), 0 impacted SO(s) (0 special-order), 0 stale NC program(s)."
                    .to_string(),
            ),
        };
        draft.approvals = vec![
            EcoApprovalSignoff {
                stage_name: "Engineering Review".to_string(),
                role: "Engineering".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: Some("Required upon submission".to_string()),
            },
            EcoApprovalSignoff {
                stage_name: "Quality Review".to_string(),
                role: "Quality".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: Some("Required upon submission".to_string()),
            },
            EcoApprovalSignoff {
                stage_name: "Manufacturing Release".to_string(),
                role: "Manufacturing".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: Some("Required upon submission".to_string()),
            },
        ];
        draft.checklist = vec![
            EcoChecklistEntry {
                label: "3D CAD model and drawing revision updated".to_string(),
                required: true,
                completed: false,
                completed_by: None,
                completed_at: None,
            },
            EcoChecklistEntry {
                label: "BOM redlines and effectivity date (DATUV) verified".to_string(),
                required: true,
                completed: false,
                completed_by: None,
                completed_at: None,
            },
            EcoChecklistEntry {
                label: "Open work order and purchase order blast radius reviewed".to_string(),
                required: true,
                completed: false,
                completed_by: None,
                completed_at: None,
            },
            EcoChecklistEntry {
                label: "Inspection plan / FAI impact assessed".to_string(),
                required: false,
                completed: false,
                completed_by: None,
                completed_at: None,
            },
        ];

        let pdf = render_eco_release_packet_pdf_with_signers(
            &draft,
            Some(&EcoPacketSigners::default()),
        )
        .expect("render 1-page draft ECO packet");
        let text = extract_pdf_text(&pdf);
        assert!(text.contains("Page 1 of 1"), "expected single-page packet");
        assert!(!text.contains("Page 2 of 2"));
        assert!(text.contains("ORIGINATING ENGINEER"));
        assert!(text.contains("CHANGE CONTROL BOARD CHAIR"));
        assert!(text.contains("DOCUMENT CONTROL RELEASE"));

        // Empty-redline draft also fits on a single page.
        let mut empty_redline = draft.clone();
        empty_redline.bom_deltas.clear();
        let empty_pdf = render_eco_release_packet_pdf_with_signers(
            &empty_redline,
            Some(&EcoPacketSigners::default()),
        )
        .expect("render empty-redline draft ECO packet");
        let empty_text = extract_pdf_text(&empty_pdf);
        assert!(empty_text.contains("Page 1 of 1"));
        assert!(!empty_text.contains("Page 2 of 2"));

        // Large ECOs with many redline changes continue paginating onto subsequent pages.
        let mut large = draft;
        large.bom_deltas = (1..=14)
            .map(|idx| EcoBomDeltaLine {
                action: "replace_part".to_string(),
                part_id: format!("COMP-OLD-{idx:02}"),
                replacement_part_id: Some(format!("COMP-NEW-{idx:02}")),
                qty_per: Some(Decimal::from(idx as i64)),
                unit: Some("EA".to_string()),
                note: Some(format!("Revision cutover item {idx}")),
            })
            .collect();
        let large_pdf = render_eco_release_packet_pdf_with_signers(
            &large,
            Some(&EcoPacketSigners::default()),
        )
        .expect("render multi-page ECO packet");
        let large_text = extract_pdf_text(&large_pdf);
        assert!(large_text.contains("Page 1 of 2"));
        assert!(large_text.contains("Page 2 of 2"));
    }
}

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

/// Renders a formal ECO / ECN Release Package PDF covering revision cutover, redline BOM &
/// routing deltas, blast-radius impact analysis, CCB stage approvals, and checklist verification.
pub fn render_eco_release_packet_pdf(data: &EcoReleasePacketDoc) -> PdfResult<Vec<u8>> {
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

    // 3. Impact / Blast-Radius Analysis.
    doc.draw_section_heading("Manufacturing & Supply-Chain Impact Analysis");
    let impact_lines = vec![
        format!(
            "Open / Held Work Orders ({}): {}",
            data.impact.open_work_orders.len(),
            if data.impact.open_work_orders.is_empty() {
                "None impacted".to_string()
            } else {
                data.impact.open_work_orders.join(", ")
            }
        ),
        format!(
            "Open Purchase Orders ({}): {}",
            data.impact.open_purchase_orders.len(),
            if data.impact.open_purchase_orders.is_empty() {
                "None impacted".to_string()
            } else {
                data.impact.open_purchase_orders.join(", ")
            }
        ),
        format!(
            "Stale NC / CAM Programs ({}): {}",
            data.impact.stale_nc_programs.len(),
            if data.impact.stale_nc_programs.is_empty() {
                "None impacted".to_string()
            } else {
                data.impact.stale_nc_programs.join(", ")
            }
        ),
        format!(
            "Cost Impact Summary: {}",
            data.impact
                .cost_impact_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Standard BOM cost rollup to be evaluated at implementation.")
        ),
        format!(
            "Schedule Impact Summary: {}",
            data.impact
                .schedule_impact_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Cutover planned per Effective Date; verify active shop-floor WIP.")
        ),
    ];
    doc.draw_callout_box("Blast-Radius & Cutover Impact", &impact_lines);

    // 4. CCB Stage Approvals & Sign-Offs Table.
    doc.draw_section_heading("Change Control Board (CCB) Stage Approvals & Sign-Offs");
    let app_cols = vec![
        TableColumn::new("Stage", 96.0, Align::Left),
        TableColumn::new("Role", 82.0, Align::Left),
        TableColumn::new("Reviewer", 94.0, Align::Left),
        TableColumn::new("Decision", 72.0, Align::Center),
        TableColumn::new("Timestamp", 88.0, Align::Left),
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

    let originator = data
        .drafted_by
        .as_deref()
        .map(|s| clean_actor_label(s, &data.branding.legal_name));
    doc.draw_signature_block(&[
        ("Originating Engineer", originator),
        ("Change Control Board Chair", None),
        ("Document Control Release", None),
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

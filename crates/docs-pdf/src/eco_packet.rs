//! Formal Engineering Change Order / Notice (ECO / ECN) Release Package PDF generator
//! (`render_eco_release_packet_pdf`).

use bomcad_erp_core::{CompanyBranding, Money};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    measure_text_width, truncate_to_width, wrap_text, Align, BadgeStyle, CellContent,
    DocumentMeta, Font, PageSize, PdfDocument, TableColumn, TableRow, BORDER_LIGHT, SLATE_DARK,
    SLATE_MUTED, TEAL_ACCENT, TEAL_LIGHT_BG, ZEBRA_BG,
};
use crate::{PdfError, PdfResult, format_amount, format_qty};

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

/// What an ECO touches in manufacturing and the supply chain, as its impact analysis found it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoImpactSummary {
    #[serde(default)]
    pub open_work_orders: Vec<String>,
    #[serde(default)]
    pub open_purchase_orders: Vec<String>,
    /// NC programs cut from the geometry the change replaces.
    #[serde(default)]
    pub stale_nc_programs: Vec<String>,
    #[serde(default)]
    pub material_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<EcoCostImpact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<EcoScheduleImpact>,
    #[serde(default)]
    pub impacted_orders: Vec<EcoImpactedOrder>,
}

/// The money an ECO moves, per unit and per batch, and across the open orders it touches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoCostImpact {
    pub material_per_unit: Money,
    pub labor_per_unit: Money,
    pub setup_per_batch: Money,
    pub cost_across_orders: Money,
    pub margin_across_orders: Money,
}

/// An open sales order the change reaches, and what the change does to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoImpactedOrder {
    pub order_id: String,
    pub special_order: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_change: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin_change: Option<Money>,
}

/// How far an ECO moves deliveries, and what moves them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoScheduleImpact {
    pub max_slip_days: u64,
    pub material_lead_time_days: u64,
    pub routing_days: u64,
}

fn plural(n: u64, word: &str) -> String {
    if n == 1 {
        format!("{n} {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn signed_money(m: Money) -> String {
    let sign = if m.amount > Decimal::ZERO {
        "+"
    } else if m.amount < Decimal::ZERO {
        "-"
    } else {
        ""
    };
    format!(
        "{sign}{} {}",
        format_amount(m.amount.abs(), m.currency),
        m.currency
    )
}

/// The impact section's lines: only what the analysis found, each said once.
fn impact_lines(impact: &EcoImpactSummary) -> Vec<String> {
    let mut lines = Vec::new();
    if !impact.open_work_orders.is_empty() {
        lines.push(format!(
            "Open work orders: {}",
            impact.open_work_orders.join(", ")
        ));
    }
    if !impact.open_purchase_orders.is_empty() {
        lines.push(format!(
            "Open purchase orders: {}",
            impact.open_purchase_orders.join(", ")
        ));
    }
    if !impact.stale_nc_programs.is_empty() {
        lines.push(format!(
            "NC programs to update: {}",
            impact.stale_nc_programs.join(", ")
        ));
    }
    lines.extend(impact.material_notes.iter().cloned());
    if let Some(c) = &impact.cost {
        let unchanged = [
            c.material_per_unit,
            c.labor_per_unit,
            c.setup_per_batch,
            c.cost_across_orders,
            c.margin_across_orders,
        ]
        .iter()
        .all(|m| m.amount.is_zero());
        if unchanged {
            lines.push("Estimated cost is unchanged.".to_string());
        } else {
            let mut line = format!(
                "Cost per unit: material {}, labor {}; setup {} per batch.",
                signed_money(c.material_per_unit),
                signed_money(c.labor_per_unit),
                signed_money(c.setup_per_batch)
            );
            if !impact.impacted_orders.is_empty() {
                line.push_str(&format!(
                    " Across open orders: cost {}, margin {}.",
                    signed_money(c.cost_across_orders),
                    signed_money(c.margin_across_orders)
                ));
            }
            lines.push(line);
        }
    }
    if let Some(sch) = &impact.schedule {
        if sch.max_slip_days == 0 {
            lines.push("The change adds no estimated production or supply time.".to_string());
        } else {
            let causes: Vec<String> = [
                ("material lead time", sch.material_lead_time_days),
                ("routing", sch.routing_days),
            ]
            .into_iter()
            .filter(|(_, days)| *days > 0)
            .map(|(cause, days)| format!("{cause} {}", plural(days, "day")))
            .collect();
            let mut line = format!(
                "Schedule: deliveries slip up to {}",
                plural(sch.max_slip_days, "day")
            );
            if !causes.is_empty() {
                line.push_str(&format!(" ({})", causes.join(", ")));
            }
            line.push('.');
            lines.push(line);
        }
    }
    lines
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
/// routing deltas, manufacturing and supply-chain impact, CCB stage approvals, and checklist verification.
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
        "Part {} · Rev {} to Rev {}",
        data.part_id, data.from_rev, data.to_rev
    );

    doc.draw_header_banner(
        "ECO / ECN RELEASE PACKET",
        &data.eco_id,
        &subtitle,
        &[
            (status_upper.as_str(), status_style),
            (prio_badge.as_str(), prio_style),
        ],
        Some(&data.eco_id),
    )?;
    doc.advance_y(-5.0);

    let eff_date_str = data
        .effective_date
        .map(|d| d.to_string())
        .unwrap_or_else(|| "Upon Release".to_string());
    let mut kv = vec![
        ("ECO / ECN #", data.eco_id.clone()),
        ("Primary Part", data.part_id.clone()),
        (
            "Revision",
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
    let title_line = if data.affected_parts.is_empty() {
        format!("Change Title: {}", data.title)
    } else {
        format!(
            "Change Title: {} · Affected Parts: {}",
            data.title,
            data.affected_parts.join(", ")
        )
    };
    let mut summary_lines = vec![
        title_line,
        format!(
            "Engineering Reason: {}",
            if data.reason.trim().is_empty() {
                "Controlled Engineering Revision"
            } else {
                data.reason.trim()
            }
        ),
    ];
    for n in &data.notes {
        let t = n.trim();
        if !t.is_empty() {
            summary_lines.push(t.to_string());
        }
    }
    draw_eco_callout_box(&mut doc, "Change Scope & Engineering Rationale", &summary_lines);

    // 1. Redline BOM Deltas.
    draw_eco_section_heading(
        &mut doc,
        &format!(
            "Redline BOM Deltas ({} change{})",
            data.bom_deltas.len(),
            if data.bom_deltas.len() == 1 { "" } else { "s" }
        ),
    );
    if data.bom_deltas.is_empty() {
        draw_eco_notice_strip(&mut doc, "No BOM changes.");
    } else {
        let bom_cols = vec![
            TableColumn::new("Action", 72.0, Align::Center),
            TableColumn::new("Component Part", 104.0, Align::Left),
            TableColumn::new("Replacement Part", 104.0, Align::Left),
            TableColumn::new("Qty / UoM", 72.0, Align::Right),
            TableColumn::new("Redline Note", 188.0, Align::Left),
        ];
        let bom_rows: Vec<TableRow> = data
            .bom_deltas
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
            .collect();
        draw_eco_table(&mut doc, &bom_cols, &bom_rows);
    }

    // 2. Redline Routing Deltas.
    draw_eco_section_heading(
        &mut doc,
        &format!(
            "Redline Routing Deltas ({} change{})",
            data.routing_deltas.len(),
            if data.routing_deltas.len() == 1 { "" } else { "s" }
        ),
    );
    if data.routing_deltas.is_empty() {
        draw_eco_notice_strip(&mut doc, "No routing changes.");
    } else {
        let routing_columns = vec![
            TableColumn::new("Action", 68.0, Align::Center),
            TableColumn::new("Op Seq", 46.0, Align::Center),
            TableColumn::new("Operation", 122.0, Align::Left),
            TableColumn::new("Work Center", 92.0, Align::Left),
            TableColumn::new("Setup / Run (min)", 88.0, Align::Right),
            TableColumn::new("Note", 124.0, Align::Left),
        ];
        let routing_rows: Vec<TableRow> = data
            .routing_deltas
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
            .collect();
        draw_eco_table(&mut doc, &routing_columns, &routing_rows);
    }

    // 3. Manufacturing and supply-chain impact.
    let impact = impact_lines(&data.impact);
    if !impact.is_empty() {
        draw_eco_callout_box(&mut doc, "Manufacturing & Supply-Chain Impact", &impact);
    }
    let orders = &data.impact.impacted_orders;
    if !orders.is_empty() {
        draw_eco_section_heading(
            &mut doc,
            &format!("Open Orders Affected ({})", orders.len()),
        );
        let cols = vec![
            TableColumn::new("Order", 72.0, Align::Left),
            TableColumn::new("Kind", 56.0, Align::Left),
            TableColumn::new("Customer", 112.0, Align::Left),
            TableColumn::new("Qty", 36.0, Align::Right),
            TableColumn::new("Requested", 58.0, Align::Center),
            TableColumn::new("Projected", 58.0, Align::Center),
            TableColumn::new("Cost Change", 70.0, Align::Right),
            TableColumn::new("Margin Change", 78.0, Align::Right),
        ];
        let date = |d: Option<NaiveDate>| d.map(|d| d.to_string()).unwrap_or_else(|| "-".into());
        let money = |m: Option<Money>| m.map(signed_money).unwrap_or_else(|| "Pending".into());
        let rows: Vec<TableRow> = orders
            .iter()
            .map(|o| {
                TableRow::new(vec![
                    CellContent::Monospace(o.order_id.clone()),
                    CellContent::Text(
                        if o.special_order {
                            "Special order"
                        } else {
                            "Sales order"
                        }
                        .to_string(),
                    ),
                    CellContent::Text(o.customer.clone().unwrap_or_else(|| "-".into())),
                    CellContent::Monospace(o.qty.map(format_qty).unwrap_or_else(|| "-".into())),
                    CellContent::Monospace(date(o.requested)),
                    CellContent::Monospace(
                        o.projected
                            .map(|d| d.to_string())
                            .unwrap_or_else(|| "Pending".into()),
                    ),
                    CellContent::Monospace(money(o.cost_change)),
                    CellContent::Monospace(money(o.margin_change)),
                ])
            })
            .collect();
        draw_eco_table(&mut doc, &cols, &rows);
    }

    // 4. CCB Stage Approvals & Sign-Offs Table.
    draw_eco_section_heading(&mut doc, "Change Control Board (CCB) Stage Approvals & Sign-Offs");
    let app_cols = vec![
        TableColumn::new("Stage", 102.0, Align::Left),
        TableColumn::new("Role", 94.0, Align::Left),
        TableColumn::new("Reviewer", 78.0, Align::Left),
        TableColumn::new("Decision", 74.0, Align::Center),
        TableColumn::new("Timestamp", 80.0, Align::Left),
        TableColumn::new("Comment", 112.0, Align::Left),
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
                    CellContent::Monospace(format_compact_timestamp(&a.timestamp)),
                    CellContent::Text(a.comment.clone().unwrap_or_else(|| "-".to_string())),
                ])
            })
            .collect()
    };
    draw_eco_table(&mut doc, &app_cols, &app_rows);

    // 5. Release Checklist Verification Status.
    draw_eco_section_heading(&mut doc, "Release Checklist Verification");
    let chk_cols = vec![
        TableColumn::new("Checklist Requirement", 250.0, Align::Left),
        TableColumn::new("Gate", 60.0, Align::Center),
        TableColumn::new("Status", 68.0, Align::Center),
        TableColumn::new("Verified By", 92.0, Align::Left),
        TableColumn::new("Date", 70.0, Align::Left),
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
    draw_eco_table(&mut doc, &chk_cols, &chk_rows);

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
    draw_eco_signature_block(
        &mut doc,
        &[
            ("Originating Engineer", originator),
            ("Change Control Board Chair", ccb_chair),
            ("Document Control Release", doc_control),
        ],
    );

    doc.finish()
}

fn draw_eco_section_heading(doc: &mut PdfDocument, title: &str) {
    doc.ensure_space(38.0);
    let x = doc.margin_left();
    let y = doc.cursor_y();
    doc.draw_rect(x, y - 10.0, 3.0, 10.0, Some(TEAL_ACCENT), None);
    doc.draw_text(
        x + 7.0,
        y - 8.2,
        &title.to_ascii_uppercase(),
        Font::HelveticaBold,
        8.5,
        SLATE_DARK,
    );
    doc.draw_line(x, y - 12.5, doc.margin_right(), y - 12.5, BORDER_LIGHT, 0.6);
    doc.set_cursor_y(y - 16.5);
}

fn draw_eco_notice_strip(doc: &mut PdfDocument, text: &str) {
    let h = 16.0;
    doc.ensure_space(h + 6.0);
    let x = doc.margin_left();
    let cw = doc.content_width();
    let y_bottom = doc.cursor_y() - h;
    doc.draw_rect(
        x,
        y_bottom,
        cw,
        h,
        Some(ZEBRA_BG),
        Some((BORDER_LIGHT, 0.5)),
    );
    doc.draw_text(
        x + 6.0,
        y_bottom + 5.0,
        &truncate_to_width(text, Font::Helvetica, 7.5, cw - 12.0),
        Font::Helvetica,
        7.5,
        SLATE_MUTED,
    );
    doc.set_cursor_y(y_bottom - 6.0);
}

fn draw_eco_callout_box(doc: &mut PdfDocument, title: &str, paragraphs: &[String]) {
    if paragraphs.is_empty() {
        return;
    }
    let x = doc.margin_left();
    let cw = doc.content_width();
    let inner_w = cw - 16.0;
    let font_size = 7.6;
    let line_h = 9.6;
    let mut lines = Vec::new();
    for p in paragraphs {
        lines.extend(wrap_text(p, Font::Helvetica, font_size, inner_w));
    }
    let h = 16.0 + lines.len() as f64 * line_h + 4.0;
    doc.ensure_space(h + 6.0);

    let y_top = doc.cursor_y();
    let y_bottom = y_top - h;
    doc.draw_rect(
        x,
        y_bottom,
        cw,
        h,
        Some(ZEBRA_BG),
        Some((BORDER_LIGHT, 0.6)),
    );
    doc.draw_rect(x, y_bottom, 3.0, h, Some(TEAL_ACCENT), None);
    doc.draw_text(
        x + 9.0,
        y_top - 11.5,
        &title.to_ascii_uppercase(),
        Font::HelveticaBold,
        7.3,
        TEAL_ACCENT,
    );
    let mut ly = y_top - 22.0;
    for l in &lines {
        doc.draw_text(x + 9.0, ly, l, Font::Helvetica, font_size, SLATE_DARK);
        ly -= line_h;
    }
    doc.set_cursor_y(y_bottom - 6.0);
}

fn draw_eco_table_header(
    doc: &mut PdfDocument,
    columns: &[TableColumn],
    col_widths: &[f64],
    header_h: f64,
    pad_x: f64,
) {
    let x = doc.margin_left();
    let y_top = doc.cursor_y();
    let y_bottom = y_top - header_h;
    doc.draw_rect(
        x,
        y_bottom,
        doc.content_width(),
        header_h,
        Some(TEAL_LIGHT_BG),
        None,
    );
    doc.draw_line(x, y_bottom, doc.margin_right(), y_bottom, TEAL_ACCENT, 1.1);

    let mut cx = x;
    for (col, &cw) in columns.iter().zip(col_widths.iter()) {
        let fitted = truncate_to_width(
            &col.header.to_ascii_uppercase(),
            Font::HelveticaBold,
            6.8,
            cw - 2.0 * pad_x,
        );
        doc.draw_text_aligned(
            cx + pad_x,
            y_bottom + 4.8,
            cw - 2.0 * pad_x,
            &fitted,
            Font::HelveticaBold,
            6.8,
            TEAL_ACCENT,
            col.align,
        );
        cx += cw;
    }
    doc.set_cursor_y(y_bottom);
}

fn draw_eco_table(doc: &mut PdfDocument, columns: &[TableColumn], rows: &[TableRow]) {
    if columns.is_empty() {
        return;
    }
    let header_h = 16.0;
    let pad_x = 4.0;
    let pad_y = 3.0;
    let font_size = 7.5;
    let line_h = 9.2;

    let sum_w: f64 = columns.iter().map(|c| c.width).sum();
    let scale = if sum_w > 0.0 {
        doc.content_width() / sum_w
    } else {
        1.0
    };
    let col_widths: Vec<f64> = columns.iter().map(|c| c.width * scale).collect();

    doc.ensure_space(header_h + 20.0);
    draw_eco_table_header(doc, columns, &col_widths, header_h, pad_x);

    let x_left = doc.margin_left();
    for (row_idx, row) in rows.iter().enumerate() {
        let mut wrapped_cells: Vec<Vec<String>> = Vec::with_capacity(columns.len());
        let mut max_lines = 1usize;

        for (ci, col_w) in col_widths.iter().enumerate() {
            let inner_w = (col_w - 2.0 * pad_x).max(12.0);
            let cell = row.cells.get(ci);
            let lines = match cell {
                Some(CellContent::Text(t)) => wrap_text(t, Font::Helvetica, font_size, inner_w),
                Some(CellContent::Bold(t)) => {
                    wrap_text(t, Font::HelveticaBold, font_size, inner_w)
                }
                Some(CellContent::Monospace(t)) => {
                    wrap_text(t, Font::Courier, font_size - 0.3, inner_w)
                }
                Some(CellContent::Badge(t, _)) => vec![t.clone()],
                Some(CellContent::WriteBox { label, .. }) => vec![label.clone()],
                None => vec![String::new()],
            };
            max_lines = max_lines.max(lines.len().max(1));
            wrapped_cells.push(lines);
        }

        let has_badge = row
            .cells
            .iter()
            .any(|c| matches!(c, CellContent::Badge(_, _)));
        let min_row_h = if has_badge { 16.5 } else { 15.0 };
        let row_h = (max_lines as f64 * line_h + 2.0 * pad_y).max(min_row_h);

        if doc.ensure_space(row_h + 4.0) {
            draw_eco_table_header(doc, columns, &col_widths, header_h, pad_x);
        }

        let y_top = doc.cursor_y();
        let y_bottom = y_top - row_h;

        let bg = row.highlight.or(if row_idx % 2 == 1 {
            Some(ZEBRA_BG)
        } else {
            None
        });
        if let Some(fill) = bg {
            doc.draw_rect(x_left, y_bottom, doc.content_width(), row_h, Some(fill), None);
        }

        let mut cx = x_left;
        for (ci, col) in columns.iter().enumerate() {
            let cw = col_widths[ci];
            let cell = row.cells.get(ci);
            match cell {
                Some(CellContent::Badge(label, style)) => {
                    let (bbg, bfg) = style.colors();
                    let bfont = Font::HelveticaBold;
                    let bsize = 6.5;
                    let bw = (measure_text_width(label, bfont, bsize) + 7.0).min(cw - 4.0);
                    let bh = 11.5;
                    let bx = match col.align {
                        Align::Left => cx + pad_x,
                        Align::Center => cx + (cw - bw) * 0.5,
                        Align::Right => cx + cw - pad_x - bw,
                    };
                    let by = y_bottom + (row_h - bh) * 0.5;
                    doc.draw_rect(bx, by, bw, bh, Some(bbg), Some((bfg, 0.5)));
                    doc.draw_text_aligned(
                        bx,
                        by + 3.2,
                        bw,
                        label,
                        bfont,
                        bsize,
                        bfg,
                        Align::Center,
                    );
                }
                Some(CellContent::Bold(_)) => {
                    let mut ly = y_top - pad_y - font_size;
                    for line in &wrapped_cells[ci] {
                        doc.draw_text_aligned(
                            cx + pad_x,
                            ly,
                            cw - 2.0 * pad_x,
                            line,
                            Font::HelveticaBold,
                            font_size,
                            SLATE_DARK,
                            col.align,
                        );
                        ly -= line_h;
                    }
                }
                Some(CellContent::Monospace(_)) => {
                    let mut ly = y_top - pad_y - (font_size - 0.3);
                    for line in &wrapped_cells[ci] {
                        doc.draw_text_aligned(
                            cx + pad_x,
                            ly,
                            cw - 2.0 * pad_x,
                            line,
                            Font::Courier,
                            font_size - 0.3,
                            SLATE_DARK,
                            col.align,
                        );
                        ly -= line_h;
                    }
                }
                Some(CellContent::Text(_)) | Some(CellContent::WriteBox { .. }) | None => {
                    let mut ly = y_top - pad_y - font_size;
                    for line in &wrapped_cells[ci] {
                        doc.draw_text_aligned(
                            cx + pad_x,
                            ly,
                            cw - 2.0 * pad_x,
                            line,
                            Font::Helvetica,
                            font_size,
                            SLATE_DARK,
                            col.align,
                        );
                        ly -= line_h;
                    }
                }
            }
            cx += cw;
        }

        doc.draw_line(
            x_left,
            y_bottom,
            doc.margin_right(),
            y_bottom,
            BORDER_LIGHT,
            0.4,
        );
        doc.set_cursor_y(y_bottom);
    }

    doc.advance_y(6.0);
}

fn draw_eco_signature_block(doc: &mut PdfDocument, slots: &[(&str, Option<String>)]) {
    if slots.is_empty() {
        return;
    }
    let block_h = 40.0;
    doc.ensure_space(block_h + 4.0);
    let x_left = doc.margin_left();
    let gap = 16.0;
    let n = slots.len() as f64;
    let slot_w = (doc.content_width() - gap * (n - 1.0)) / n;
    let y_top = doc.cursor_y();
    let line_y = y_top - 23.0;

    for (i, (label, value)) in slots.iter().enumerate() {
        let x = x_left + i as f64 * (slot_w + gap);
        if let Some(val) = value {
            doc.draw_text(
                x + 2.0,
                line_y + 5.5,
                &truncate_to_width(val, Font::Helvetica, 7.8, slot_w - 4.0),
                Font::Helvetica,
                7.8,
                SLATE_DARK,
            );
        }
        doc.draw_line(x, line_y, x + slot_w, line_y, SLATE_DARK, 0.7);
        doc.draw_text(
            x,
            line_y - 10.5,
            &label.to_ascii_uppercase(),
            Font::HelveticaBold,
            6.8,
            SLATE_MUTED,
        );
    }
    doc.set_cursor_y(y_top - block_h);
}

fn format_compact_timestamp(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 16
        && t.as_bytes()[..16].is_ascii()
        && t.as_bytes()[4] == b'-'
        && t.as_bytes()[7] == b'-'
        && matches!(t.as_bytes()[10], b'T' | b' ')
    {
        format!("{} {}", &t[..10], &t[11..16])
    } else {
        t.to_string()
    }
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

    use std::str::FromStr;

    use bomcad_erp_core::Currency;

    use super::*;
    use crate::pdf_writer::decode_winansi_byte;

    fn usd(amount: &str) -> Money {
        Money::new(Decimal::from_str(amount).expect("amount"), Currency::USD)
    }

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
                comment: None,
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
            material_notes: Vec::new(),
            cost: Some(EcoCostImpact {
                material_per_unit: usd("2.40"),
                labor_per_unit: usd("0"),
                setup_per_batch: usd("0"),
                cost_across_orders: usd("0"),
                margin_across_orders: usd("0"),
            }),
            schedule: Some(EcoScheduleImpact::default()),
            impacted_orders: Vec::new(),
        };
        draft.approvals = vec![
            EcoApprovalSignoff {
                stage_name: "Engineering Review".to_string(),
                role: "Engineering".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: None,
            },
            EcoApprovalSignoff {
                stage_name: "Quality Review".to_string(),
                role: "Quality".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: None,
            },
            EcoApprovalSignoff {
                stage_name: "Manufacturing Release".to_string(),
                role: "Manufacturing".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: None,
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
                label: "BOM redlines and effective date verified".to_string(),
                required: true,
                completed: false,
                completed_by: None,
                completed_at: None,
            },
            EcoChecklistEntry {
                label: "Open work orders and purchase orders reviewed for this change".to_string(),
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

    fn count_pdf_pages(pdf: &[u8]) -> usize {
        const MARKER: &[u8] = b"/Type /Page ";
        pdf.windows(MARKER.len()).filter(|w| *w == MARKER).count()
    }

    #[test]
    fn eco_packet_with_impacted_so_open_wo_four_ccb_stages_and_five_checklist_items_fits_page_one()
    {
        let mut doc = sample_eco_doc("pending_approval");
        doc.bom_deltas = vec![EcoBomDeltaLine {
            action: "replace_part".to_string(),
            part_id: "SEAL-BUNA-214".to_string(),
            replacement_part_id: Some("SEAL-VITON-214".to_string()),
            qty_per: Some(Decimal::from(2)),
            unit: Some("EA".to_string()),
            note: Some("Upgrade to high-temp Viton elastomer".to_string()),
        }];
        doc.impact = EcoImpactSummary {
            open_work_orders: vec!["WO-2026-410".to_string()],
            open_purchase_orders: Vec::new(),
            stale_nc_programs: Vec::new(),
            material_notes: Vec::new(),
            cost: Some(EcoCostImpact {
                material_per_unit: usd("4.80"),
                labor_per_unit: usd("0"),
                setup_per_batch: usd("0"),
                cost_across_orders: usd("48.00"),
                margin_across_orders: usd("-48.00"),
            }),
            schedule: Some(EcoScheduleImpact {
                max_slip_days: 4,
                material_lead_time_days: 4,
                routing_days: 0,
            }),
            impacted_orders: vec![EcoImpactedOrder {
                order_id: "SO-2026-8001".to_string(),
                special_order: true,
                customer: Some("Northstar Heavy Equipment".to_string()),
                qty: Some(Decimal::from(10)),
                requested: NaiveDate::from_ymd_opt(2026, 6, 1),
                projected: NaiveDate::from_ymd_opt(2026, 6, 5),
                cost_change: Some(usd("48.00")),
                margin_change: Some(usd("-48.00")),
            }],
        };
        doc.approvals = vec![
            EcoApprovalSignoff {
                stage_name: "Engineering Review".to_string(),
                role: "Engineering".to_string(),
                reviewer: "Kelly Morales".to_string(),
                decision: "approved".to_string(),
                timestamp: "2026-05-18T14:20:00Z".to_string(),
                comment: Some("Verified chamfer clearance".to_string()),
            },
            EcoApprovalSignoff {
                stage_name: "Quality Review".to_string(),
                role: "Quality".to_string(),
                reviewer: "Quinn Patel".to_string(),
                decision: "approved".to_string(),
                timestamp: "2026-05-18T16:05:00Z".to_string(),
                comment: Some("Inspection plan updated".to_string()),
            },
            EcoApprovalSignoff {
                stage_name: "Manufacturing Review".to_string(),
                role: "Manufacturing".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: Some("Awaiting CCB review".to_string()),
            },
            EcoApprovalSignoff {
                stage_name: "Document Control".to_string(),
                role: "Admin".to_string(),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: Some("Final release sign-off".to_string()),
            },
        ];
        doc.checklist = vec![
            EcoChecklistEntry {
                label: "3D CAD model and drawing revision updated".to_string(),
                required: true,
                completed: true,
                completed_by: Some("Kelly Morales".to_string()),
                completed_at: Some("2026-05-18".to_string()),
            },
            EcoChecklistEntry {
                label: "BOM redlines and effective date verified".to_string(),
                required: true,
                completed: true,
                completed_by: Some("Kelly Morales".to_string()),
                completed_at: Some("2026-05-18".to_string()),
            },
            EcoChecklistEntry {
                label: "Open work orders and purchase orders reviewed for this change".to_string(),
                required: true,
                completed: true,
                completed_by: Some("Quinn Patel".to_string()),
                completed_at: Some("2026-05-18".to_string()),
            },
            EcoChecklistEntry {
                label: "Customer delivery and margin impact reviewed".to_string(),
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
            &doc,
            Some(&EcoPacketSigners::default()),
        )
        .expect("render impacted SO + WO ECO packet");
        assert_eq!(count_pdf_pages(&pdf), 1, "expected single-page ECO packet");
        let text = extract_pdf_text(&pdf);
        assert!(text.contains("Page 1 of 1"));
        assert!(!text.contains("Page 2 of 2"));
        assert!(text.contains("SO-2026-8001"));
        assert!(text.contains("WO-2026-410"));
        assert!(text.contains("OPEN ORDERS AFFECTED (1)"));
        assert!(text.contains("Northstar Heavy Equipment"));
        assert!(text.contains("-48.00 USD"));
        assert!(
            text.contains("Schedule: deliveries slip up to 4 days (material lead time 4 days).")
        );
        assert!(text.contains("Open work orders and purchase orders reviewed for this change"));
        assert!(!text.contains("Active Exposure"));
        assert!(!text.contains("Max Delivery Slip"));
        assert!(text.contains("ORIGINATING ENGINEER"));
        assert!(text.contains("CHANGE CONTROL BOARD CHAIR"));
        assert!(text.contains("DOCUMENT CONTROL RELEASE"));
    }
}

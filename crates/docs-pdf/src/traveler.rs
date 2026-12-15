//! Printable shop-floor production traveler (`render_shop_floor_traveler_pdf`).
//!
//! Renders a high-contrast traveler from [`bomcad_ops::WorkOrder`] and [`bomcad_ops::Routing`]:
//! a Code128 barcode of the work order number that the shop-floor scanner reads, part and
//! revision, material kit checklist with lot and operator sign-off boxes, and the routing step
//! execution grid.

use std::collections::BTreeMap;

use bomcad_ops::{Routing, WorkCenterId, WorkOrder, WorkOrderStatus};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
};
use crate::{format_fixed, format_qty, PdfError, PdfResult};

/// Bounding-box envelope dimensions of the manufactured part in millimeters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartDimensionsMm {
    #[serde(with = "rust_decimal::serde::str")]
    pub length_mm: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub width_mm: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub height_mm: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mass_g: Option<Decimal>,
}

impl PartDimensionsMm {
    pub fn display(&self) -> String {
        let base = format!(
            "{} x {} x {} mm",
            format_fixed(self.length_mm, 1),
            format_fixed(self.width_mm, 1),
            format_fixed(self.height_mm, 1)
        );
        match self.mass_g {
            Some(m) => format!("{base} ({} g)", format_fixed(m, 1)),
            None => base,
        }
    }
}

/// Shop-floor presentation context for rendering a [`WorkOrder`] + [`Routing`] traveler.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TravelerContext {
    pub on_hold: bool,
    pub is_rush: bool,
    pub facility_name: String,
    pub part_description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_dimensions: Option<PartDimensionsMm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_spec: Option<String>,
    /// Optional human-readable names for work centers keyed by [`WorkCenterId`].
    #[serde(default)]
    pub work_center_names: BTreeMap<WorkCenterId, String>,
    #[serde(default)]
    pub safety_and_tooling_notes: Vec<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

/// Renders the traveler for `work_order` and `routing`: Code128 work order barcode, part and
/// revision, material kit checklist with lot/operator sign-off boxes, and routing step execution
/// grid (Seq, Work Center, Operation, Setup/Run target mins, Actual mins box, QA check, Operator
/// sign-off).
pub fn render_shop_floor_traveler_pdf(
    work_order: &WorkOrder,
    routing: &Routing,
    ctx: &TravelerContext,
) -> PdfResult<Vec<u8>> {
    if work_order.id.0.trim().is_empty() {
        return Err(PdfError::InvalidInput("work order id cannot be empty".into()));
    }
    if routing.operations.is_empty() {
        return Err(PdfError::InvalidInput(format!(
            "routing '{}' must have at least one operation",
            routing.id
        )));
    }

    let page_size = if ctx.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let mut meta = DocumentMeta::new(
        format!("Shop-Floor Traveler {}", work_order.id),
        format!(
            "WO {} · Part {} Rev {} · Plant {} · {}",
            work_order.id, work_order.part_id, work_order.revision, work_order.plant, ctx.facility_name
        ),
    );
    meta.subject = format!(
        "Manufacturing Shop-Floor Traveler for Work Order {}",
        work_order.id
    );
    meta.author = ctx.facility_name.clone();
    meta.header_eyebrow = Some(ctx.facility_name.clone());
    meta.show_barcode = true;

    let mut doc = PdfDocument::new(page_size, meta);

    let (status_label, status_style) = match work_order.status {
        _ if ctx.on_hold => ("ON HOLD".into(), BadgeStyle::Fail),
        WorkOrderStatus::Released | WorkOrderStatus::Kitted => {
            (format_wo_status(work_order.status), BadgeStyle::Teal)
        }
        WorkOrderStatus::InProgress => (format_wo_status(work_order.status), BadgeStyle::Warn),
        WorkOrderStatus::Completed | WorkOrderStatus::Closed => {
            (format_wo_status(work_order.status), BadgeStyle::Pass)
        }
        WorkOrderStatus::Planned => (format_wo_status(work_order.status), BadgeStyle::Neutral),
    };
    let wbs_badge = work_order.wbs_id.as_ref().map(|w| format!("ETO WBS: {w}"));
    let qty_badge = format!(
        "QTY: {} {}",
        format_qty(work_order.planned_qty.value),
        work_order.planned_qty.unit.code().to_uppercase()
    );

    let mut badges: Vec<(&str, BadgeStyle)> = vec![
        (status_label.as_str(), status_style),
        (qty_badge.as_str(), BadgeStyle::Neutral),
    ];
    if ctx.is_rush && !ctx.on_hold {
        badges.push(("RUSH PRIORITY", BadgeStyle::Warn));
    }
    if let Some(ref wb) = wbs_badge {
        badges.push((wb.as_str(), BadgeStyle::Teal));
    }

    let subtitle = format!(
        "Part {} Rev {} — {} · Routing {}",
        work_order.part_id, work_order.revision, ctx.part_description, routing.id
    );

    doc.draw_header_banner(
        "SHOP-FLOOR TRAVELER",
        work_order.id.as_str(),
        &subtitle,
        &badges,
        Some(work_order.id.as_str()),
    )?;

    // Top Work Order schedule & revision strip.
    let mut strip = vec![
        ("Part ID", work_order.part_id.0.clone()),
        ("Revision", work_order.revision.0.clone()),
        ("Plant", work_order.plant.0.clone()),
        ("Planned Start", work_order.planned_start.to_string()),
        ("Planned Due", work_order.planned_due.to_string()),
    ];
    if let Some(commit) = work_order
        .git_commit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        strip.push(("CAD Commit", commit.chars().take(10).collect()));
    }
    doc.draw_kv_strip(&strip);

    // Part specification and routing cards.
    let mut part_card = vec![
        format!("{} (Rev {})", work_order.part_id, work_order.revision),
        ctx.part_description.clone(),
    ];
    if let Some(dims) = ctx.part_dimensions.as_ref() {
        part_card.push(format!("Envelope Dimensions: {}", dims.display()));
    }
    if let Some(ref mat) = ctx.material_spec {
        part_card.push(format!("Material / Spec: {mat}"));
    }

    let time_sum = work_order.time_summary(routing);
    let steps = routing.operations.len();
    let mut mes_card = vec![
        format!("{} · {steps} {}", routing.id, if steps == 1 { "step" } else { "steps" }),
        format!(
            "Target Setup: {} min · Target Run: {} min (Total: {} min)",
            format_fixed(time_sum.planned_setup_minutes, 1),
            format_fixed(time_sum.planned_run_minutes, 1),
            format_fixed(
                time_sum.planned_setup_minutes + time_sum.planned_run_minutes,
                1
            )
        ),
        format!(
            "Completed: {} · Scrapped: {} · Remaining: {}",
            format_qty(work_order.completed_qty),
            format_qty(work_order.scrapped_qty),
            format_qty(work_order.remaining_qty_to_produce())
        ),
    ];
    if let Some(ref wbs) = work_order.wbs_id {
        mes_card.push(format!("Project WBS (Q-Stock): {wbs}"));
    }

    doc.draw_two_column_cards(
        "Part & Dimensional Specification",
        &part_card,
        "Routing & Schedule",
        &mes_card,
    );

    // 1. Material Kit Checklist with Lot & Operator Sign-Off Boxes.
    doc.draw_section_heading("Material Kit Checklist");
    let kit_cols = vec![
        TableColumn::new("Pick", 30.0, Align::Center),
        TableColumn::new("Component Part ID", 104.0, Align::Left),
        TableColumn::new("Loc", 52.0, Align::Center),
        TableColumn::new("Req. Qty", 58.0, Align::Right),
        TableColumn::new("Issued", 52.0, Align::Right),
        TableColumn::new("Mode", 52.0, Align::Center),
        TableColumn::new("Lot / Batch # (Write)", 102.0, Align::Left),
        TableColumn::new("Kitter Sign-Off", 90.0, Align::Left),
    ];
    let mut kit_rows = Vec::with_capacity(work_order.reservations.len());
    for res in &work_order.reservations {
        let mode_badge = if res.backflush {
            CellContent::Badge("BACKFLUSH".into(), BadgeStyle::Neutral)
        } else {
            CellContent::Badge("ISSUE".into(), BadgeStyle::Teal)
        };
        kit_rows.push(TableRow::new(vec![
            CellContent::WriteBox {
                label: String::new(),
                checkbox: true,
            },
            CellContent::Monospace(res.part_id.0.clone()),
            CellContent::Monospace(res.storage_location.0.clone()),
            CellContent::Monospace(format!(
                "{} {}",
                format_qty(res.required_qty.value),
                res.required_qty.unit.code()
            )),
            CellContent::Monospace(format_qty(res.issued_qty)),
            mode_badge,
            CellContent::WriteBox {
                label: String::new(),
                checkbox: false,
            },
            CellContent::WriteBox {
                label: String::new(),
                checkbox: false,
            },
        ]));
    }
    if kit_rows.is_empty() {
        kit_rows.push(TableRow::texts([
            "-",
            "No material reservations",
            "-",
            "-",
            "-",
            "-",
            "-",
            "-",
        ]));
    }
    doc.draw_table(&kit_cols, &kit_rows);

    // 2. Routing Step Execution Grid.
    doc.draw_section_heading("Routing Step Execution Grid");
    struct SeqConfirmationAgg {
        actual_setup_minutes: Decimal,
        actual_run_minutes: Decimal,
        good_qty: Decimal,
        scrap_qty: Decimal,
        operators: Vec<String>,
        latest_confirmed_at: NaiveDate,
    }
    let mut conf_by_seq: BTreeMap<u32, SeqConfirmationAgg> = BTreeMap::new();
    for c in &work_order.confirmations {
        conf_by_seq
            .entry(c.seq)
            .and_modify(|agg| {
                agg.actual_setup_minutes += c.actual_setup_minutes;
                agg.actual_run_minutes += c.actual_run_minutes;
                agg.good_qty += c.good_qty;
                agg.scrap_qty += c.scrap_qty;
                if !c.operator_id.trim().is_empty() && !agg.operators.contains(&c.operator_id) {
                    agg.operators.push(c.operator_id.clone());
                }
                if c.confirmed_at > agg.latest_confirmed_at {
                    agg.latest_confirmed_at = c.confirmed_at;
                }
            })
            .or_insert_with(|| SeqConfirmationAgg {
                actual_setup_minutes: c.actual_setup_minutes,
                actual_run_minutes: c.actual_run_minutes,
                good_qty: c.good_qty,
                scrap_qty: c.scrap_qty,
                operators: if c.operator_id.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![c.operator_id.clone()]
                },
                latest_confirmed_at: c.confirmed_at,
            });
    }

    let op_cols = vec![
        TableColumn::new("Seq", 28.0, Align::Center),
        TableColumn::new("Work Center", 76.0, Align::Left),
        TableColumn::new("Operation & Program / Plate Ref", 142.0, Align::Left),
        TableColumn::new("Target (S/R)", 64.0, Align::Right),
        TableColumn::new("Actual Mins", 64.0, Align::Left),
        TableColumn::new("QA", 46.0, Align::Center),
        TableColumn::new("Operator Sign-Off", 120.0, Align::Left),
    ];

    let mut op_rows = Vec::with_capacity(routing.operations.len());
    for op in &routing.operations {
        let wc_display = match ctx.work_center_names.get(&op.work_center_id) {
            Some(name) => format!("{}\n{}", op.work_center_id, name),
            None => op.work_center_id.0.clone(),
        };
        let mut op_desc = op.description.clone();
        if let Some(ref guide) = op.linked_plate_or_guide {
            op_desc.push_str(&format!("\nRef: {guide}"));
        }
        let target_run_total = op.run_minutes_per_unit * work_order.planned_qty.value;
        let target_str = format!(
            "{} / {}",
            format_fixed(op.setup_minutes, 0),
            format_fixed(target_run_total, 0)
        );

        let (actual_cell, qa_cell, signoff_cell) = match conf_by_seq.get(&op.seq) {
            Some(agg) => {
                let total_processed = agg.good_qty + agg.scrap_qty;
                let qa_badge = if agg.good_qty == Decimal::ZERO && agg.scrap_qty > Decimal::ZERO {
                    CellContent::Badge("SCRAP".into(), BadgeStyle::Fail)
                } else if total_processed >= work_order.planned_qty.value
                    && agg.good_qty > Decimal::ZERO
                {
                    CellContent::Badge("OK".into(), BadgeStyle::Pass)
                } else {
                    CellContent::Badge("PARTIAL".into(), BadgeStyle::Warn)
                };
                let ops_str = if agg.operators.is_empty() {
                    "-".to_string()
                } else {
                    agg.operators.join(", ")
                };
                (
                    CellContent::Monospace(format!(
                        "{} / {} m",
                        format_fixed(agg.actual_setup_minutes, 0),
                        format_fixed(agg.actual_run_minutes, 0)
                    )),
                    qa_badge,
                    CellContent::Monospace(format!("{} ({})", ops_str, agg.latest_confirmed_at)),
                )
            }
            None => (
                CellContent::WriteBox {
                    label: String::new(),
                    checkbox: false,
                },
                CellContent::WriteBox {
                    label: String::new(),
                    checkbox: true,
                },
                CellContent::WriteBox {
                    label: String::new(),
                    checkbox: false,
                },
            ),
        };

        op_rows.push(TableRow::new(vec![
            CellContent::Bold(op.seq.to_string()),
            CellContent::Monospace(wc_display),
            CellContent::Text(op_desc),
            CellContent::Monospace(target_str),
            actual_cell,
            qa_cell,
            signoff_cell,
        ]));
    }
    doc.draw_table(&op_cols, &op_rows);

    if !ctx.safety_and_tooling_notes.is_empty() {
        doc.draw_callout_box(
            "Shop-Floor Safety, Tooling & Inspection Notes",
            &ctx.safety_and_tooling_notes,
        );
    }

    doc.draw_signature_block(&[
        ("Kitting & Material Release", None),
        ("Lead Production Operator", None),
        ("Final QA Release & Date", None),
    ]);

    doc.finish()
}

fn format_wo_status(status: WorkOrderStatus) -> String {
    match status {
        WorkOrderStatus::Planned => "PLANNED",
        WorkOrderStatus::Released => "RELEASED",
        WorkOrderStatus::Kitted => "KITTED",
        WorkOrderStatus::InProgress => "IN PROGRESS",
        WorkOrderStatus::Completed => "COMPLETED",
        WorkOrderStatus::Closed => "CLOSED",
    }
    .to_string()
}

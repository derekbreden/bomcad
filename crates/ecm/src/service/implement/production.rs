use std::collections::BTreeMap;

use bomcad_erp_core::{PartId, Unit};
use bomcad_master::{BomRecord, EcoBomChangeRecord, WorkOrderComponentRecord};
use rust_decimal::Decimal;
use serde_json::{Value, json};

fn append_cutover_note(desc: &mut String, note: &str) {
    if !desc.contains("ECO CUTOVER:") {
        *desc = format!("{} {note}", desc.trim());
    }
}

pub(super) fn apply_eco_bom_redlines_to_wo_components(
    wo_id: &str,
    components: &mut Vec<WorkOrderComponentRecord>,
    bom_changes: &[EcoBomChangeRecord],
    order_qty: Decimal,
    source: Option<&BomRecord>,
    item_name_by_id: &BTreeMap<String, String>,
) -> Vec<Value> {
    let mut warnings = Vec::new();
    for ch in bom_changes {
        let target_part = ch.part_id.as_str().trim();
        if target_part.is_empty() {
            continue;
        }
        let line = source.and_then(|bom| {
            bom.lines
                .iter()
                .rev()
                .find(|l| l.component_item_id == ch.part_id)
        });
        let base = source.map_or(Decimal::ONE, |bom| {
            if bom.base_qty > Decimal::ZERO {
                bom.base_qty
            } else {
                Decimal::ONE
            }
        });
        let fixed = line.map_or_else(
            || {
                components.iter().any(|c| {
                    c.part_id == ch.part_id
                        && c.qty_fixed > Decimal::ZERO
                        && c.qty_fixed == c.qty_required
                })
            },
            |l| l.fixed_qty,
        );
        let requirement = |qty: Decimal| {
            if fixed {
                qty
            } else if let Some(l) = line {
                let mut changed = l.clone();
                changed.qty_per = qty;
                changed.requirement(base, order_qty).round_dp(4)
            } else {
                (qty * order_qty / base).round_dp(4)
            }
        };
        let batch_total = |qty: Decimal| if fixed { qty } else { Decimal::ZERO };
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                let req_qty = requirement(ch.qty_per.unwrap_or(Decimal::ONE));
                if let Some(existing) = components
                    .iter_mut()
                    .find(|c| c.part_id.as_str() == target_part)
                {
                    existing.qty_required = req_qty.max(existing.qty_issued);
                    existing.qty_fixed = batch_total(req_qty);
                    if let Some(u) = ch.unit {
                        existing.unit = u;
                    }
                } else {
                    let desc = item_name_by_id
                        .get(target_part)
                        .cloned()
                        .unwrap_or_else(|| target_part.to_string());
                    components.push(WorkOrderComponentRecord {
                        qty_fixed: batch_total(req_qty),
                        part_id: PartId::new(target_part),
                        description: desc,
                        qty_required: req_qty,
                        qty_issued: Decimal::ZERO,
                        unit: ch.unit.unwrap_or(Unit::Ea),
                    });
                }
            }
            "remove" => {
                let mut kept = Vec::with_capacity(components.len());
                for mut c in std::mem::take(components) {
                    if c.part_id.as_str() == target_part {
                        if c.qty_issued > Decimal::ZERO {
                            // Preserve component lines that already have issued WIP for return or scrap disposition.
                            c.qty_required = c.qty_issued;
                            c.qty_fixed = Decimal::ZERO;
                            append_cutover_note(
                                &mut c.description,
                                "[ECO CUTOVER: MIGO 262 return / scrap disposition required — component removed]",
                            );
                            warnings.push(json!({
                                "work_order_id": wo_id, "action": "remove", "part_id": target_part,
                                "qty_issued": c.qty_issued.to_string(), "unit": c.unit,
                                "required_action": "migo_262_return_or_scrap_disposition",
                                "message": format!(
                                    "WO '{}' already has {} {} of '{}' issued to WIP — preserved line for MIGO 262 return / scrap disposition instead of silent deletion",
                                    wo_id, c.qty_issued, c.unit, target_part
                                ),
                            }));
                            kept.push(c);
                        }
                    } else {
                        kept.push(c);
                    }
                }
                *components = kept;
            }
            "change_qty" | "update_qty" => {
                if let Some(q) = ch.qty_per {
                    let req_qty = requirement(q);
                    for c in components
                        .iter_mut()
                        .filter(|c| c.part_id.as_str() == target_part)
                    {
                        c.qty_fixed = batch_total(req_qty);
                        if c.qty_issued > req_qty {
                            let over_issued = c.qty_issued - req_qty;
                            c.qty_required = c.qty_issued;
                            append_cutover_note(
                                &mut c.description,
                                &format!(
                                    "[ECO CUTOVER: MIGO 262 return of {} {} recommended — new required qty is {}]",
                                    over_issued, c.unit, req_qty
                                ),
                            );
                            warnings.push(json!({
                                "work_order_id": wo_id, "action": "change_qty", "part_id": target_part,
                                "qty_issued": c.qty_issued.to_string(),
                                "new_qty_required": req_qty.to_string(),
                                "over_issued_qty": over_issued.to_string(), "unit": c.unit,
                                "required_action": "migo_262_return_excess",
                                "message": format!(
                                    "WO '{}' already has {} {} of '{}' issued (exceeds new requirement {}) — capped qty_required at issued qty",
                                    wo_id, c.qty_issued, c.unit, target_part, req_qty
                                ),
                            }));
                        } else {
                            c.qty_required = req_qty;
                        }
                        if let Some(u) = ch.unit {
                            c.unit = u;
                        }
                    }
                }
            }
            "replace_part" | "replace" => {
                if let Some(repl) = ch
                    .replacement_part_id
                    .as_ref()
                    .map(|p| p.as_str().trim())
                    .filter(|s| !s.is_empty())
                {
                    let repl_desc = item_name_by_id
                        .get(repl)
                        .cloned()
                        .unwrap_or_else(|| repl.to_string());
                    let mut additions: Vec<WorkOrderComponentRecord> = Vec::new();
                    for c in components
                        .iter_mut()
                        .filter(|c| c.part_id.as_str() == target_part)
                    {
                        if c.qty_issued > Decimal::ZERO {
                            // Preserve the issued old part line intact for WIP accounting and MIGO 262 returns.
                            let new_total_req =
                                ch.qty_per.map(requirement).unwrap_or(c.qty_required);
                            let remaining_qty = if new_total_req > c.qty_issued {
                                new_total_req - c.qty_issued
                            } else {
                                new_total_req
                            };
                            let (issued_qty, line_unit) = (c.qty_issued, ch.unit.unwrap_or(c.unit));
                            c.qty_required = issued_qty;
                            c.qty_fixed = Decimal::ZERO;
                            append_cutover_note(
                                &mut c.description,
                                &format!(
                                    "[ECO CUTOVER: MIGO 262 return / MRB disposition required — replaced by {repl}]"
                                ),
                            );
                            additions.push(WorkOrderComponentRecord {
                                qty_fixed: batch_total(remaining_qty),
                                part_id: PartId::new(repl),
                                description: repl_desc.clone(),
                                qty_required: remaining_qty,
                                qty_issued: Decimal::ZERO,
                                unit: line_unit,
                            });
                            warnings.push(json!({
                                "work_order_id": wo_id, "action": "replace_part",
                                "old_part_id": target_part, "replacement_part_id": repl,
                                "qty_issued": issued_qty.to_string(),
                                "remaining_qty_required": remaining_qty.to_string(),
                                "unit": line_unit,
                                "required_action": "migo_262_return_or_mrb_disposition",
                                "message": format!(
                                    "WO '{}' already has {} {} of '{}' issued — preserved old line (capped at issued qty) and appended replacement '{}' for {} {}",
                                    wo_id, issued_qty, line_unit, target_part, repl, remaining_qty, line_unit
                                ),
                            }));
                        } else {
                            c.part_id = PartId::new(repl);
                            c.description = repl_desc.clone();
                            if let Some(q) = ch.qty_per {
                                c.qty_required = requirement(q);
                            }
                            c.qty_fixed = batch_total(c.qty_required);
                            if let Some(u) = ch.unit {
                                c.unit = u;
                            }
                        }
                    }
                    for add_line in additions {
                        if let Some(existing_new) = components
                            .iter_mut()
                            .find(|c| c.part_id == add_line.part_id && c.qty_issued.is_zero())
                        {
                            existing_new.qty_required += add_line.qty_required;
                            existing_new.qty_fixed += add_line.qty_fixed;
                        } else {
                            components.push(add_line);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    warnings
}

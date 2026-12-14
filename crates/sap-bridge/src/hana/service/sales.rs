//! SAP HANA Sales & Distribution (SD) hydration and sandbox credit-release simulation.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{Currency, Money};
use bomcad_platform_db::TenantDb;
use bomcad_sales::sap_sd::{
    CreditHoldAssessment, CreditMemoDispute, CreditStatus, DocumentFlowEdge, DocumentFlowGraph,
    DocumentFlowNode, PartnerParty, PartnerRole, PartnerSplit, PricingConditionLine,
    PricingWaterfall, ReturnOrderDisposition, ReturnOrderLine, ScheduleLine,
    VariantCharacteristicValue, VariantConfigInstance, VariantSurchargeLine,
    summarize_schedule_lines,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::hana::service::{
    HanaServiceError, HanaServiceResult, load_latest_run, load_projection,
};
use crate::hana::{
    HanaSalesOrderView, HanaSalesSdProjection, HanaSandboxStore, domain_keys, strip_alpha_zeros,
};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct SimulateReleaseRequest {
    #[serde(default = "default_true")]
    pub release: bool,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

impl Default for SimulateReleaseRequest {
    fn default() -> Self {
        Self {
            release: true,
            note: None,
            reason: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SimulateReleaseOutcome {
    pub order_id: String,
    pub delta_id: String,
    pub cmgst: String,
    pub credit_blocked: bool,
    pub payload: Value,
}

pub(crate) fn build_credit_assessment(order: &HanaSalesOrderView) -> CreditHoldAssessment {
    let cmgst = CreditStatus::from_sap_cmgst(&order.credit_status_cmgst);
    let mut line_blocks = BTreeMap::new();
    for line in &order.lines {
        if let Some(ref blk) = line.delivery_block_lifsk
            && !blk.trim().is_empty()
        {
            line_blocks.insert(line.posnr.clone(), blk.clone());
        }
    }
    CreditHoldAssessment::evaluate(
        &order.vbeln,
        &order.sold_to_kunnr,
        &order.company_code,
        order.currency,
        order.credit_limit,
        order.credit_exposure,
        Decimal::ZERO,
        cmgst,
        order.delivery_block_lifsk.clone(),
        line_blocks,
        order.billing_block_faksk.clone(),
    )
}

fn hydrate_sales_order(
    order: &HanaSalesOrderView,
    proj: &HanaSalesSdProjection,
    as_of: NaiveDate,
) -> HanaServiceResult<Value> {
    let all_orders = &proj.orders;
    let order_vbeln_norm = strip_alpha_zeros(&order.vbeln);
    let flow_doc_ids: BTreeSet<String> = order
        .document_flow
        .iter()
        .flat_map(|e| {
            [
                strip_alpha_zeros(&e.preceding_doc),
                strip_alpha_zeros(&e.subsequent_doc),
            ]
        })
        .filter(|s| !s.is_empty())
        .collect();

    // VBPA four-party partner split (AG/WE/RE/RG).
    let mut partner_parties: Vec<PartnerParty> = order
        .partners
        .iter()
        .map(|p| PartnerParty {
            role: PartnerRole::from_sap_code(&p.parvw),
            partner_id: p.partner_id.clone(),
            name: p.name.clone(),
            city: p.city.clone(),
            country: p.country_iso2.clone(),
            tax_jurisdiction: None,
            incoterms: order.incoterms.clone(),
            ar_reconciliation_account: None,
        })
        .collect();
    if !partner_parties
        .iter()
        .any(|p| p.role == PartnerRole::SoldTo)
    {
        partner_parties.insert(
            0,
            PartnerParty {
                role: PartnerRole::SoldTo,
                partner_id: order.sold_to_kunnr.clone(),
                name: order.sold_to_name.clone(),
                city: String::new(),
                country: String::new(),
                tax_jurisdiction: None,
                incoterms: order.incoterms.clone(),
                ar_reconciliation_account: None,
            },
        );
    }
    let partner_split = PartnerSplit::from_partners(partner_parties)?;
    let partner_provenance = partner_split.provenance_summary();

    // VBFA document flow graph.
    let mut flow_nodes_map: BTreeMap<String, DocumentFlowNode> = BTreeMap::new();
    let mut flow_edges: Vec<DocumentFlowEdge> = Vec::with_capacity(order.document_flow.len());
    let mut has_incoming: BTreeSet<String> = BTreeSet::new();

    for edge in &order.document_flow {
        flow_nodes_map
            .entry(edge.preceding_doc.clone())
            .or_insert_with(|| {
                DocumentFlowNode::new(
                    &edge.preceding_doc,
                    &edge.preceding_type,
                    &edge.preceding_label,
                )
            });
        let sub_node = flow_nodes_map
            .entry(edge.subsequent_doc.clone())
            .or_insert_with(|| {
                DocumentFlowNode::new(
                    &edge.subsequent_doc,
                    &edge.subsequent_type,
                    &edge.subsequent_label,
                )
            });
        if !edge.qty.is_zero() {
            sub_node.qty = Some(edge.qty);
        }
        if !edge.value.is_zero()
            && let Ok(ccy) = Currency::new(&edge.currency)
        {
            sub_node.amount = Some(Money::new(edge.value, ccy).rounded());
        }
        has_incoming.insert(edge.subsequent_doc.clone());
        flow_edges.push(DocumentFlowEdge {
            preceding_doc: edge.preceding_doc.clone(),
            preceding_item: None,
            subsequent_doc: edge.subsequent_doc.clone(),
            subsequent_item: None,
            subsequent_vbtyp: edge.subsequent_type.clone(),
            ref_qty: Some(edge.qty),
            ref_value: Some(edge.value),
        });
    }
    if !flow_nodes_map.contains_key(&order.vbeln) {
        let root_vbtyp = if order.is_return {
            "H"
        } else if order.is_credit_memo {
            "K"
        } else if order.is_contract {
            "G"
        } else {
            "C"
        };
        flow_nodes_map.insert(
            order.vbeln.clone(),
            DocumentFlowNode::new(
                &order.vbeln,
                root_vbtyp,
                format!("{} {}", order.auart, order.vbeln),
            ),
        );
    }
    let root_doc = flow_nodes_map
        .keys()
        .find(|id| !has_incoming.contains(*id))
        .cloned()
        .unwrap_or_else(|| order.vbeln.clone());
    let doc_flow_graph = DocumentFlowGraph::build(
        root_doc,
        flow_nodes_map.into_values().collect(),
        flow_edges,
    )?;

    // UKMBP_CMS_SGM credit hold assessment.
    let credit_assessment = build_credit_assessment(order);
    let credit_released = !credit_assessment.credit_blocked
        && matches!(
            credit_assessment.cmgst,
            CreditStatus::Released | CreditStatus::Approved
        );

    // Per-line pricing waterfall, VBEP schedule summary, and CUOBJ/AUSP variant configuration.
    let mut hydrated_lines = Vec::with_capacity(order.lines.len());
    let mut line_billing_plan_ids: BTreeSet<String> = BTreeSet::new();
    for line in &order.lines {
        if let Some(ref fplnr) = line.billing_plan_fplnr
            && !fplnr.trim().is_empty()
        {
            line_billing_plan_ids.insert(strip_alpha_zeros(fplnr));
        }

        let cond_lines: Vec<PricingConditionLine> = line
            .pricing_conditions
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                let step = c.stunr.trim().parse::<u32>().unwrap_or((idx as u32 + 1) * 10);
                let mut pl = PricingConditionLine::new(
                    step,
                    (idx as u32) + 1,
                    &c.kschl,
                    &c.description,
                    c.rate,
                    &c.currency_or_unit,
                    c.amount,
                    order.currency,
                )
                .with_statistical(c.is_statistical);
                if c.is_inactive {
                    pl = pl.with_inactive_reason("X");
                }
                pl
            })
            .collect();

        let pricing_waterfall = PricingWaterfall::evaluate(
            &order.knumv,
            &line.posnr,
            order.currency,
            cond_lines,
        )?;

        let mut remaining_shipped = line.shipped_qty;
        let sched_lines: Vec<ScheduleLine> = line
            .schedule_lines
            .iter()
            .map(|sl| {
                let take = remaining_shipped.min(sl.ordered_qty);
                remaining_shipped = (remaining_shipped - take).max(Decimal::ZERO);
                ScheduleLine {
                    sales_order_id: order.vbeln.clone(),
                    item_no: line.posnr.clone(),
                    etenr: sl.etenr.clone(),
                    edatu: sl.delivery_date.unwrap_or(as_of),
                    wmeng: sl.ordered_qty,
                    bmeng: sl.confirmed_qty,
                    shipped_qty: take,
                    delivery_block: line.delivery_block_lifsk.clone(),
                }
            })
            .collect();
        let schedule_summary = summarize_schedule_lines(&sched_lines);

        let variant_config: Option<VariantConfigInstance> =
            if line.cuobj.is_some() || !line.variant_characteristics.is_empty() {
                let chars: Vec<VariantCharacteristicValue> = line
                    .variant_characteristics
                    .iter()
                    .map(|(k, v)| VariantCharacteristicValue {
                        atnam: k.clone(),
                        description: k.clone(),
                        value: v.clone(),
                        unit: None,
                        variant_key: None,
                    })
                    .collect();
                let va00_surcharges: Vec<VariantSurchargeLine> = line
                    .pricing_conditions
                    .iter()
                    .filter(|c| c.kschl.eq_ignore_ascii_case("VA00") && !c.is_inactive)
                    .map(|c| {
                        let key = c
                            .variant_key
                            .clone()
                            .unwrap_or_else(|| c.description.clone());
                        VariantSurchargeLine::new(
                            key,
                            Money::new(c.rate, order.currency),
                            line.ordered_qty,
                        )
                    })
                    .collect();
                Some(VariantConfigInstance::build(
                    line.cuobj.as_deref().unwrap_or(""),
                    &line.matnr,
                    Some(order.vbeln.clone()),
                    Some(line.posnr.clone()),
                    line.ordered_qty,
                    order.currency,
                    chars,
                    va00_surcharges,
                    line.zz_tag_no.clone(),
                )?)
            } else {
                None
            };

        hydrated_lines.push(json!({
            "posnr": line.posnr,
            "matnr": line.matnr,
            "description": line.description,
            "werks": line.werks,
            "ordered_qty": line.ordered_qty.to_string(),
            "shipped_qty": line.shipped_qty.to_string(),
            "invoiced_qty": line.invoiced_qty.to_string(),
            "open_qty": line.open_qty.to_string(),
            "uom": line.uom,
            "net_value": line.net_value.to_string(),
            "pstyv": line.pstyv,
            "abgru": line.abgru,
            "is_rejected": line.is_rejected,
            "delivery_block_lifsk": line.delivery_block_lifsk,
            "cuobj": line.cuobj,
            "zz_tag_no": line.zz_tag_no,
            "wbs_id": line.wbs_id,
            "billing_plan_fplnr": line.billing_plan_fplnr,
            "schedule_lines": sched_lines,
            "schedule_summary": schedule_summary,
            "pricing_conditions": line.pricing_conditions,
            "pricing_waterfall": pricing_waterfall,
            "pricing_net_total": pricing_waterfall.customer_net_value.to_string(),
            "vprs_cost": pricing_waterfall.statistical_cost_vprs.to_string(),
            "contribution_margin_amount": pricing_waterfall.contribution_margin_amount.to_string(),
            "contribution_margin_pct": pricing_waterfall
                .contribution_margin_pct
                .map(|p| p.to_string())
                .unwrap_or_else(|| line.contribution_margin_pct.to_string()),
            "variant_characteristics": line.variant_characteristics,
            "variant_config": variant_config,
        }));
    }

    // Return order disposition (AUART='RE', 651 returns, ABGRU rejection, CR/ZRSK dispute).
    let has_rejected_line = order.lines.iter().any(|l| l.is_rejected);
    let return_disposition: Option<ReturnOrderDisposition> = if order.is_return || has_rejected_line
    {
        let linked_cm = all_orders.iter().find(|other| {
            other.is_credit_memo && other.reference_doc_vgbel.as_deref() == Some(order.vbeln.as_str())
        });
        let dispute: Option<CreditMemoDispute> = if let Some(cm) = linked_cm {
            let mut claimed = Decimal::ZERO;
            let mut zrsk_abs = Decimal::ZERO;
            for cm_line in &cm.lines {
                for c in &cm_line.pricing_conditions {
                    if c.kschl.eq_ignore_ascii_case("PR00") {
                        claimed += c.amount;
                    } else if c.kschl.eq_ignore_ascii_case("ZRSK") {
                        zrsk_abs += c.amount.abs();
                    }
                }
            }
            let approved = if !claimed.is_zero() {
                claimed - zrsk_abs
            } else {
                cm.active_backlog_total
            };
            if claimed.is_zero() {
                claimed = approved + cm.restocking_deduction.unwrap_or(Decimal::ZERO);
            }
            let restock_pct = if claimed > Decimal::ZERO {
                Some((zrsk_abs * Decimal::from(100) / claimed).round_dp(2))
            } else {
                None
            };
            Some(CreditMemoDispute::evaluate(
                &cm.vbeln,
                &cm.auart,
                cm.billing_block_faksk.clone(),
                Money::new(claimed, cm.currency),
                Money::new(approved, cm.currency),
                "ZRSK",
                restock_pct,
                cm.billing_block_faksk.is_some(),
                None,
            )?)
        } else {
            None
        };

        let ret_lines: Vec<ReturnOrderLine> = order
            .lines
            .iter()
            .map(|l| ReturnOrderLine {
                item_no: l.posnr.clone(),
                part_id: l.matnr.clone(),
                item_category: l.pstyv.clone(),
                qty: l.ordered_qty,
                net_value: Money::new(l.net_value, order.currency),
                rejection_reason: l.abgru.clone(),
                movement_type: if order.is_return && !l.is_rejected {
                    Some("651".to_string())
                } else {
                    None
                },
                return_delivery_id: order
                    .document_flow
                    .iter()
                    .find(|e| e.subsequent_type.eq_ignore_ascii_case("T"))
                    .map(|e| e.subsequent_doc.clone()),
            })
            .collect();

        Some(ReturnOrderDisposition::evaluate(
            &order.vbeln,
            &order.auart,
            order.reference_doc_vgbel.clone(),
            order.currency,
            ret_lines,
            dispute,
        )?)
    } else {
        None
    };

    // Order-linked LIKP/LIPS deliveries, VBRK/VBRP billing docs, FPLA/FPLT plans, and KNVV/KNVP.
    let order_deliveries: Vec<_> = proj
        .deliveries
        .iter()
        .filter(|d| {
            flow_doc_ids.contains(&strip_alpha_zeros(&d.vbeln))
                || d.lines
                    .iter()
                    .any(|dl| strip_alpha_zeros(&dl.ref_sales_order) == order_vbeln_norm)
        })
        .cloned()
        .collect();
    let order_billing_docs: Vec<_> = proj
        .billing_docs
        .iter()
        .filter(|b| {
            flow_doc_ids.contains(&strip_alpha_zeros(&b.vbeln))
                || b.lines
                    .iter()
                    .any(|bl| strip_alpha_zeros(&bl.ref_sales_order) == order_vbeln_norm)
        })
        .cloned()
        .collect();
    let order_billing_plans: Vec<_> = proj
        .billing_plans
        .iter()
        .filter(|bp| {
            strip_alpha_zeros(&bp.vbeln) == order_vbeln_norm
                || line_billing_plan_ids.contains(&strip_alpha_zeros(&bp.fplnr))
        })
        .cloned()
        .collect();
    let sold_to_norm = strip_alpha_zeros(&order.sold_to_kunnr);
    let customer_sales_area = proj
        .customer_sales_areas
        .iter()
        .find(|c| strip_alpha_zeros(&c.kunnr) == sold_to_norm && c.vkorg == order.vkorg)
        .or_else(|| {
            proj.customer_sales_areas
                .iter()
                .find(|c| strip_alpha_zeros(&c.kunnr) == sold_to_norm)
        })
        .cloned();

    let outbound_mrp_demand_qty: Decimal =
        if order.is_return || order.is_credit_memo || order.is_contract {
            Decimal::ZERO
        } else {
            order
                .lines
                .iter()
                .filter(|l| !l.is_rejected)
                .map(|l| l.open_qty)
                .sum()
        };

    let mut payload = json!({
        "vbeln": order.vbeln,
        "order_id": order.vbeln,
        "auart": order.auart,
        "is_return": order.is_return,
        "is_credit_memo": order.is_credit_memo,
        "is_contract": order.is_contract,
        "vkorg": order.vkorg,
        "company_code": order.company_code,
        "sold_to_kunnr": order.sold_to_kunnr,
        "sold_to_name": order.sold_to_name,
        "currency": order.currency,
        "order_date": order.order_date,
        "requested_delivery_date": order.requested_delivery_date,
        "knumv": order.knumv,
        "reference_doc_vgbel": order.reference_doc_vgbel,
        "customer_po": order.customer_po,
        "incoterms": order.incoterms,
        "payment_terms": order.payment_terms,
        "zz_end_use_project": order.zz_end_use_project,
        "cmgst": order.credit_status_cmgst,
        "credit_status_cmgst": order.credit_status_cmgst,
        "credit_blocked": credit_assessment.credit_blocked,
        "credit_released": credit_released,
        "credit_limit": order.credit_limit.to_string(),
        "credit_exposure": order.credit_exposure.to_string(),
        "credit_over_limit": credit_assessment.over_limit_amount.to_string(),
        "credit_assessment": credit_assessment,
        "delivery_block_lifsk": order.delivery_block_lifsk,
        "billing_block_faksk": order.billing_block_faksk,
        "active_backlog_total": order.active_backlog_total.to_string(),
        "outbound_mrp_demand_qty": outbound_mrp_demand_qty.to_string(),
        "disputed_amount": order.disputed_amount.map(|v| v.to_string()),
        "restocking_deduction": order.restocking_deduction.map(|v| v.to_string()),
        "partners": order.partners,
        "partner_split": partner_split,
        "partner_provenance": partner_provenance,
    });
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("document_flow".into(), json!(order.document_flow));
        obj.insert("document_flow_graph".into(), json!(doc_flow_graph));
        obj.insert("deliveries".into(), json!(order_deliveries));
        obj.insert("billing_docs".into(), json!(order_billing_docs));
        obj.insert("billing_plans".into(), json!(order_billing_plans));
        obj.insert("customer_sales_area".into(), json!(customer_sales_area));
        obj.insert("lines".into(), json!(hydrated_lines));
        obj.insert("return_disposition".into(), json!(return_disposition));
    }
    Ok(payload)
}

/// Lists all hydrated SAP SD sales orders, deliveries, billing documents, billing plans, and
/// active local sandbox deltas.
pub fn list_sales_orders(db: &TenantDb) -> HanaServiceResult<Value> {
    let run = load_latest_run(db)?;
    let proj: HanaSalesSdProjection = load_projection(db, domain_keys::SALES_SD)?;
    let deltas = HanaSandboxStore::list_sandbox_deltas(db)?;
    let sales_deltas: Vec<_> = deltas
        .iter()
        .filter(|d| d.entity_kind == "sales_order")
        .cloned()
        .collect();

    let mut orders = Vec::with_capacity(proj.orders.len());
    for o in &proj.orders {
        orders.push(hydrate_sales_order(o, &proj, run.as_of_date)?);
    }

    Ok(json!({
        "as_of_date": run.as_of_date,
        "count": orders.len(),
        "active_delta_count": deltas.len(),
        "sales_deltas": sales_deltas,
        "orders": orders,
        "deliveries": proj.deliveries,
        "billing_docs": proj.billing_docs,
        "billing_plans": proj.billing_plans,
        "customer_sales_areas": proj.customer_sales_areas,
    }))
}

/// Simulates a local sandbox credit-hold release or re-block on a HANA sales order and logs a
/// reversible [`SandboxDelta`] without mutating the source system.
pub fn simulate_sales_release(
    db: &TenantDb,
    actor_id: &str,
    order_id: &str,
    req: SimulateReleaseRequest,
) -> HanaServiceResult<SimulateReleaseOutcome> {
    let reason = req
        .note
        .or(req.reason)
        .unwrap_or_else(|| "Sandbox what-if credit hold release simulation".to_string());

    let _run = load_latest_run(db)?;
    let mut proj: HanaSalesSdProjection = load_projection(db, domain_keys::SALES_SD)?;
    let idx = proj
        .orders
        .iter()
        .position(|o| {
            o.vbeln == order_id || strip_alpha_zeros(&o.vbeln) == strip_alpha_zeros(order_id)
        })
        .ok_or_else(|| {
            HanaServiceError::NotFound(format!("HANA sales order '{order_id}' not found"))
        })?;

    let order_vbeln = proj.orders[idx].vbeln.clone();
    let before_assessment = build_credit_assessment(&proj.orders[idx]);
    let simulation = before_assessment.simulate_credit_release(actor_id, &reason);

    let before_json = json!({
        "vbeln": order_vbeln,
        "cmgst": proj.orders[idx].credit_status_cmgst,
        "credit_blocked": proj.orders[idx].credit_blocked,
        "delivery_eligible": before_assessment.delivery_eligible,
    });

    if req.release {
        proj.orders[idx].credit_status_cmgst = "D".to_string();
        proj.orders[idx].credit_blocked = false;
    } else {
        proj.orders[idx].credit_status_cmgst = "B".to_string();
        proj.orders[idx].credit_blocked = true;
    }

    let after_assessment = build_credit_assessment(&proj.orders[idx]);
    let after_json = json!({
        "vbeln": order_vbeln,
        "cmgst": proj.orders[idx].credit_status_cmgst,
        "credit_blocked": proj.orders[idx].credit_blocked,
        "delivery_eligible": after_assessment.delivery_eligible,
        "sandbox_only": true,
    });

    HanaSandboxStore::update_live_domain_projection(db, domain_keys::SALES_SD, &proj)?;

    let summary = if req.release {
        format!(
            "Simulated credit hold release on SO {order_vbeln} (CMGST {} -> D; sandbox only)",
            before_assessment.cmgst.sap_code()
        )
    } else {
        format!("Simulated credit hold re-block on SO {order_vbeln} (CMGST -> B; sandbox only)")
    };

    let delta = HanaSandboxStore::record_sandbox_delta(
        db,
        "sales_order",
        &order_vbeln,
        "simulate_credit_release",
        summary,
        before_json,
        after_json,
        actor_id,
    )?;

    let cmgst = proj.orders[idx].credit_status_cmgst.clone();
    let credit_blocked = proj.orders[idx].credit_blocked;
    let delta_id = delta.delta_id.clone();

    let payload = json!({
        "sandbox_only": true,
        "order_id": order_vbeln,
        "cmgst": cmgst,
        "credit_blocked": credit_blocked,
        "credit_released": !credit_blocked,
        "simulation": simulation,
        "delta": delta,
    });

    Ok(SimulateReleaseOutcome {
        order_id: order_vbeln,
        delta_id,
        cmgst,
        credit_blocked,
        payload,
    })
}

//! Shop-floor QR Production Traveler and Warehouse Pick List / Kitting Sheet PDFs.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_docs_pdf::{
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PartDimensionsMm, PdfDocument,
    TableColumn, TableRow, TravelerContext, render_shop_floor_traveler_pdf,
};
use bomcad_erp_core::{
    Actor, CompanyBranding, CompanyCode, Currency, EventFilter, EventStore, PartId, PlantId, Qty,
    Revision, Unit,
};
use bomcad_ledger::{StockEventPayload, StockLedger};
use bomcad_master::{
    BomRecord, CompanyRecord, EcoRecord, ItemRecord, ListQuery, MasterStore, RoutingRecord,
    WarehouseBinRecord, WorkCenterRecord, WorkOrderComponentRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::service::hydration::collect_effective_bom_leaves;
use bomcad_ops::{
    OpsEngine, Routing, RoutingId, RoutingOperation, WorkCenterId, WorkOrder, WorkOrderId,
    WorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use bomcad_wms::WmsProjection;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::{
    DocsCaller, DocsError, DocsResult, HydratedPdfQuery, PdfArtifact, company_branding_from_master,
    pdf_artifact, resolve_and_enforce_read,
};

#[derive(Debug, Deserialize)]
pub struct TravelerPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub work_order: Option<WorkOrder>,
    #[serde(default)]
    pub routing: Option<Routing>,
    #[serde(default)]
    pub context: Option<TravelerContext>,
    #[serde(default)]
    pub facility_name: Option<String>,
    #[serde(default)]
    pub part_description: Option<String>,
    #[serde(default)]
    pub part_dimensions: Option<PartDimensionsMm>,
    #[serde(default)]
    pub material_spec: Option<String>,
    #[serde(default)]
    pub mes_base_url: Option<String>,
    #[serde(default)]
    pub work_center_names: BTreeMap<WorkCenterId, String>,
    #[serde(default)]
    pub safety_and_tooling_notes: Vec<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

#[derive(Debug, Deserialize)]
pub struct PickListPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "wo_id", alias = "id")]
    pub work_order_id: String,
    #[serde(default)]
    pub page_size_a4: bool,
    #[serde(default)]
    pub notes: Vec<String>,
}

fn map_master_wo_status(status: MasterWorkOrderStatus) -> WorkOrderStatus {
    match status {
        MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
        MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
        MasterWorkOrderStatus::InProgress | MasterWorkOrderStatus::OnHold => {
            WorkOrderStatus::InProgress
        }
        MasterWorkOrderStatus::Completed => WorkOrderStatus::Completed,
        MasterWorkOrderStatus::Closed | MasterWorkOrderStatus::Cancelled => WorkOrderStatus::Closed,
    }
}

pub fn render_traveler(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    req: TravelerPdfRequest,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, req.company.as_deref())?;
    let branding = company_branding_from_master(db, &company)?;

    let (work_order, master_wo_opt): (WorkOrder, Option<WorkOrderRecord>) = match req.work_order {
        Some(wo) => (wo, None),
        None => {
            let wo_id_str = req
                .work_order_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DocsError::Validation(
                        "docs/traveler requires either 'work_order' object or 'work_order_id'"
                            .into(),
                    )
                })?;
            let wo_id = WorkOrderId::new(wo_id_str);
            let mut ops = OpsEngine::new("docs-traveler");
            let _ = ops.replay_orders_from_store(db, Some(&company));
            let master_wo = db.with_reader(|conn| {
                Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id_str)?.map(|s| s.data))
            })?;
            if let Some(live_wo) = ops.work_order(&wo_id).cloned() {
                (live_wo, master_wo)
            } else if let Some(rec) = master_wo {
                if rec.company != company {
                    return Err(DocsError::NotFound(format!(
                        "work order '{wo_id_str}' not found"
                    )));
                }
                let item_unit = db
                    .with_reader(|conn| {
                        Ok(MasterStore::get::<ItemRecord>(conn, rec.item_id.as_str())?
                            .map(|s| s.data.base_unit))
                    })?
                    .unwrap_or(Unit::Ea);
                let ccy = db
                    .with_reader(|conn| {
                        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                            .map(|s| s.data.base_currency))
                    })?
                    .unwrap_or(Currency::USD);
                let synthesized = WorkOrder {
                    id: WorkOrderId::new(&rec.id),
                    company: rec.company.clone(),
                    plant: rec.plant_id.clone(),
                    part_id: rec.item_id.clone(),
                    revision: rec.revision.clone(),
                    planned_qty: Qty::new(rec.qty_ordered, item_unit),
                    completed_qty: rec.qty_completed,
                    scrapped_qty: rec.qty_scrapped,
                    status: map_master_wo_status(rec.status),
                    routing_id: RoutingId::new(
                        rec.routing_id
                            .clone()
                            .unwrap_or_else(|| format!("ROUTING-{}", rec.item_id.as_str())),
                    ),
                    wbs_id: rec.wbs_id.clone(),
                    currency: ccy,
                    functional_currency: ccy,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Decimal::ZERO,
                    planned_start: rec.start_date,
                    planned_due: rec.due_date,
                    actual_start: None,
                    actual_finish: None,
                    git_commit: rec.cad_commit.clone(),
                    reservations: Vec::new(),
                    confirmations: Vec::new(),
                    wip_material_cost: rec.actual_material_cost,
                    wip_labor_cost: Decimal::ZERO,
                    wip_machine_cost: Decimal::ZERO,
                    wip_scrapped_cost: Decimal::ZERO,
                    wip_completed_fg_cost: Decimal::ZERO,
                    variance_posted: Decimal::ZERO,
                    wip_functional_balance: Decimal::ZERO,
                };
                (synthesized, Some(rec))
            } else {
                return Err(DocsError::NotFound(format!(
                    "work order '{wo_id_str}' not found"
                )));
            }
        }
    };

    if !caller
        .actor
        .can_access_scope(&work_order.company, Some(&work_order.plant))
    {
        return Err(DocsError::Forbidden(
            "insufficient plant/company scope for work order traveler".into(),
        ));
    }

    let routing: Routing = match req.routing {
        Some(r) => r,
        None => {
            let routing_id_key = master_wo_opt
                .as_ref()
                .and_then(|m| m.routing_id.as_deref())
                .unwrap_or(work_order.routing_id.as_str());
            let from_master: Option<RoutingRecord> = db.with_reader(|conn| {
                if let Some(found) = MasterStore::get::<RoutingRecord>(conn, routing_id_key)? {
                    return Ok(Some(found.data));
                }
                let page = MasterStore::list::<RoutingRecord>(
                    conn,
                    &ListQuery {
                        company: Some(company.as_str().to_string()),
                        include_archived: false,
                        limit: Some(100),
                        ..Default::default()
                    },
                )?;
                Ok(page
                    .items
                    .into_iter()
                    .map(|s| s.data)
                    .find(|r| r.item_id == work_order.part_id))
            })?;
            match from_master {
                Some(rt) if !rt.ops.is_empty() => Routing {
                    id: RoutingId::new(rt.id),
                    part_id: rt.item_id,
                    revision: rt.revision,
                    plant: rt.plant_id,
                    operations: rt
                        .ops
                        .into_iter()
                        .map(|op| RoutingOperation {
                            seq: op.op_seq,
                            work_center_id: WorkCenterId::new(op.work_center_id),
                            description: op.name,
                            setup_minutes: op.setup_minutes,
                            run_minutes_per_unit: op.run_minutes_per_unit,
                            queue_minutes: Decimal::ZERO,
                            linked_plate_or_guide: None,
                        })
                        .collect(),
                },
                _ => Routing {
                    id: work_order.routing_id.clone(),
                    part_id: work_order.part_id.clone(),
                    revision: work_order.revision.clone(),
                    plant: work_order.plant.clone(),
                    operations: vec![RoutingOperation {
                        seq: 10,
                        work_center_id: WorkCenterId::new(format!(
                            "WC-{}-01",
                            work_order.plant.as_str()
                        )),
                        description: format!("Produce {}", work_order.part_id.as_str()),
                        setup_minutes: Decimal::from(15),
                        run_minutes_per_unit: Decimal::from(10),
                        queue_minutes: Decimal::ZERO,
                        linked_plate_or_guide: None,
                    }],
                },
            }
        }
    };

    let ctx: TravelerContext = match req.context {
        Some(c) => c,
        None => {
            let item_name = db
                .with_reader(|conn| {
                    Ok(
                        MasterStore::get::<ItemRecord>(conn, work_order.part_id.as_str())?
                            .map(|s| s.data.name),
                    )
                })?
                .unwrap_or_else(|| work_order.part_id.as_str().to_string());
            let mut wc_names = req.work_center_names;
            if wc_names.is_empty()
                && let Ok(wcs) = db.with_reader(|conn| {
                    let page = MasterStore::list::<WorkCenterRecord>(
                        conn,
                        &ListQuery {
                            company: Some(company.as_str().to_string()),
                            include_archived: false,
                            limit: Some(200),
                            ..Default::default()
                        },
                    )?;
                    Ok(page.items.into_iter().map(|s| s.data).collect::<Vec<_>>())
                })
            {
                for wc in wcs {
                    wc_names.insert(WorkCenterId::new(wc.id), wc.name);
                }
            }
            TravelerContext {
                facility_name: req
                    .facility_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or(branding.legal_name),
                part_description: req
                    .part_description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or(item_name),
                part_dimensions: req.part_dimensions,
                material_spec: req.material_spec,
                mes_base_url: req
                    .mes_base_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| "http://127.0.0.1:3480".to_string()),
                work_center_names: wc_names,
                safety_and_tooling_notes: req.safety_and_tooling_notes,
                page_size_a4: req.page_size_a4,
            }
        }
    };

    let bytes = render_shop_floor_traveler_pdf(&work_order, &routing, &ctx)
        .map_err(|e| DocsError::Validation(format!("traveler PDF rendering failed: {e}")))?;
    Ok(pdf_artifact(
        bytes,
        &format!("traveler-{}", work_order.id.as_str()),
    ))
}

fn load_company_boms_for_pick_list(
    db: &TenantDb,
    company: &CompanyCode,
    explicit_bom_id: Option<&str>,
) -> DocsResult<Vec<BomRecord>> {
    let boms = db.with_reader(|conn| {
        let mut boms = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<BomRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            boms.extend(page.items.into_iter().map(|s| s.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        if let Some(bid) = explicit_bom_id.map(str::trim).filter(|s| !s.is_empty())
            && !boms.iter().any(|b| b.id == bid)
            && let Some(found) = MasterStore::get::<BomRecord>(conn, bid)?
            && found.data.company == *company
        {
            boms.push(found.data);
        }
        Ok(boms)
    })?;
    Ok(boms)
}

#[allow(clippy::too_many_arguments)]
fn hydrate_wo_pick_components(
    db: &TenantDb,
    company: &CompanyCode,
    wo_id: &str,
    plant_id: &PlantId,
    parent_part_id: &PartId,
    order_revision: Option<&Revision>,
    bom_id: Option<&str>,
    qty_ordered: Decimal,
    start_date: NaiveDate,
    existing_components: &[WorkOrderComponentRecord],
) -> DocsResult<Vec<WorkOrderComponentRecord>> {
    let items: Vec<ItemRecord> = db
        .with_reader(|conn| {
            let page = MasterStore::list::<ItemRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(2_000),
                    ..Default::default()
                },
            )?;
            Ok(page.items.into_iter().map(|s| s.data).collect())
        })
        .unwrap_or_default();
    let items_by_id: BTreeMap<&str, &ItemRecord> =
        items.iter().map(|item| (item.id.as_str(), item)).collect();

    if !existing_components.is_empty() {
        return Ok(existing_components
            .iter()
            .map(|c| {
                let mut cloned = c.clone();
                if cloned.description.trim().is_empty()
                    && let Some(item) = items_by_id.get(cloned.part_id.as_str())
                {
                    cloned.description = item.name.clone();
                }
                cloned
            })
            .collect());
    }

    let boms = load_company_boms_for_pick_list(db, company, bom_id)?;
    let leaves = collect_effective_bom_leaves(
        &boms,
        &items,
        company,
        Some(plant_id),
        parent_part_id,
        order_revision,
        bom_id,
        start_date,
        qty_ordered,
    );
    if leaves.is_empty() {
        return Ok(Vec::new());
    }

    let mut issued_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    if let Ok(stock_events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("stock".to_string()),
        event_type: Some("stock.issued".to_string()),
        ..Default::default()
    }) {
        for ev in stock_events {
            if let Ok(p) = serde_json::from_value::<StockEventPayload>(ev.payload)
                && p.order_id.as_deref() == Some(wo_id)
            {
                *issued_by_part.entry(p.part_id).or_insert(Decimal::ZERO) += p.base_qty.abs();
            }
        }
    }

    let components = leaves
        .into_iter()
        .map(|leaf| {
            let qty_issued = issued_by_part
                .get(&leaf.part_id)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let description = items_by_id
                .get(leaf.part_id.as_str())
                .map(|i| i.name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| leaf.part_id.as_str().to_string());
            WorkOrderComponentRecord {
                part_id: leaf.part_id,
                description,
                qty_required: leaf.qty_required,
                qty_issued,
                unit: leaf.unit,
            }
        })
        .collect();
    Ok(components)
}

const PICK_LIST_BANNER_TITLE: &str = "WAREHOUSE PICK LIST & KITTING SHEET";

fn build_pick_list_document_meta(
    legal_name: &str,
    wo_id: &str,
    part_id: &str,
    printed_at: DateTime<Utc>,
    printed_stamp: &str,
    branding: &CompanyBranding,
) -> DocumentMeta {
    let mut meta = DocumentMeta::from_branding(
        format!("Warehouse Pick List {wo_id} — {part_id}"),
        format!("{legal_name} · Pick List {wo_id} · Printed: {printed_stamp}"),
        branding,
    );
    meta.created_at = printed_at;
    meta.show_barcode = true;
    meta.subject = format!("Warehouse Pick List & Kitting Sheet for {wo_id} ({part_id})");
    meta
}

fn render_hydrated_work_order_pick_list_pdf(
    db: &TenantDb,
    actor: &Actor,
    company: &CompanyCode,
    wo_id_str: &str,
    page_size_a4: bool,
    extra_notes: &[String],
) -> DocsResult<Vec<u8>> {
    let wo_trimmed = wo_id_str.trim();
    if wo_trimmed.is_empty() {
        return Err(DocsError::Validation("work_order_id must not be empty".into()));
    }

    let master_wo = db.with_reader(|conn| {
        Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_trimmed)?.map(|s| s.data))
    })?;

    let mut ops = OpsEngine::new("docs-pick-list");
    let _ = ops.replay_orders_from_store(db, Some(company));
    let ops_wo = ops.work_order(&WorkOrderId::new(wo_trimmed)).cloned();

    let (
        plant_id,
        part_id,
        revision,
        qty_ordered,
        start_date,
        due_date,
        status_label,
        priority_label,
        is_rush,
        sales_order_id,
        wbs_id,
        bom_id,
        existing_components,
    ) = match (master_wo.as_ref(), ops_wo.as_ref()) {
        (Some(m), _) => {
            if m.company != *company {
                return Err(DocsError::NotFound(format!(
                    "work order '{wo_trimmed}' not found"
                )));
            }
            (
                m.plant_id.clone(),
                m.item_id.clone(),
                m.revision.clone(),
                m.qty_ordered,
                m.start_date,
                m.due_date,
                m.status.as_str().to_ascii_uppercase(),
                m.priority.clone(),
                m.is_rush || m.priority.eq_ignore_ascii_case("rush"),
                m.sales_order_id.clone(),
                m.wbs_id.clone(),
                m.bom_id.clone(),
                m.components.clone(),
            )
        }
        (None, Some(o)) => {
            if o.company != *company {
                return Err(DocsError::NotFound(format!(
                    "work order '{wo_trimmed}' not found"
                )));
            }
            (
                o.plant.clone(),
                o.part_id.clone(),
                o.revision.clone(),
                o.planned_qty.value,
                o.planned_start,
                o.planned_due,
                format!("{:?}", o.status).to_ascii_uppercase(),
                "normal".to_string(),
                false,
                None,
                o.wbs_id.clone(),
                None,
                Vec::new(),
            )
        }
        (None, None) => {
            return Err(DocsError::NotFound(format!(
                "work order '{wo_trimmed}' not found"
            )));
        }
    };

    if !actor.can_access_scope(company, Some(&plant_id)) {
        return Err(DocsError::Forbidden(
            "work order plant is outside caller scope".into(),
        ));
    }

    let parent_item = db.with_reader(|conn| {
        Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?.map(|s| s.data))
    })?;
    let parent_unit = parent_item
        .as_ref()
        .map(|i| i.base_unit)
        .unwrap_or(Unit::Ea);

    let components = hydrate_wo_pick_components(
        db,
        company,
        wo_trimmed,
        &plant_id,
        &part_id,
        Some(&revision),
        bom_id.as_deref(),
        qty_ordered,
        start_date,
        &existing_components,
    )?;

    let ledger = StockLedger::project(db, company)?;
    let branding = company_branding_from_master(db, company)?;
    let legal_name = if branding.legal_name.trim().is_empty() {
        company.as_str().to_string()
    } else {
        branding.legal_name.clone()
    };

    let printed_at = Utc::now();
    let printed_stamp = printed_at.format("%Y-%m-%d %H:%M UTC").to_string();
    let page_size = if page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };
    let meta = build_pick_list_document_meta(
        &legal_name,
        wo_trimmed,
        part_id.as_str(),
        printed_at,
        &printed_stamp,
        &branding,
    );

    let all_items: Vec<ItemRecord> = db
        .with_reader(|conn| {
            let page = MasterStore::list::<ItemRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(2_000),
                    ..Default::default()
                },
            )?;
            Ok(page.items.into_iter().map(|s| s.data).collect())
        })
        .unwrap_or_default();
    let component_revs: BTreeMap<PartId, String> = all_items
        .iter()
        .filter_map(|item| {
            let rev = item.revision.as_ref()?.as_str().trim();
            (!rev.is_empty()).then(|| (item.id.clone(), rev.to_string()))
        })
        .collect();

    let component_op_seqs: BTreeMap<PartId, u32> =
        load_company_boms_for_pick_list(db, company, bom_id.as_deref())
            .ok()
            .map(|boms| {
                let mut map = BTreeMap::new();
                for leaf in collect_effective_bom_leaves(
                    &boms,
                    &all_items,
                    company,
                    Some(&plant_id),
                    &part_id,
                    Some(&revision),
                    bom_id.as_deref(),
                    start_date,
                    qty_ordered,
                ) {
                    if let Some(seq) = leaf.operation_seq {
                        map.entry(leaf.part_id).or_insert(seq);
                    }
                }
                map
            })
            .unwrap_or_default();

    let mut plant_bins: Vec<WarehouseBinRecord> = db
        .with_reader(|conn| {
            let page = MasterStore::list::<WarehouseBinRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(1_000),
                    ..Default::default()
                },
            )?;
            Ok(page
                .items
                .into_iter()
                .map(|s| s.data)
                .filter(|b| b.active && b.plant_id == plant_id)
                .collect::<Vec<_>>())
        })
        .unwrap_or_default();
    plant_bins.sort_by(|a, b| {
        a.sloc
            .as_str()
            .cmp(b.sloc.as_str())
            .then(a.bin_code.as_str().cmp(b.bin_code.as_str()))
    });

    let wms_proj = WmsProjection::replay_for_company(db, company, &plant_id).ok();

    let routing_id_hint = master_wo
        .as_ref()
        .and_then(|m| m.routing_id.as_deref())
        .or_else(|| ops_wo.as_ref().map(|o| o.routing_id.as_str()));
    let (destination_wc, first_routing_op_seq): (String, Option<u32>) = db
        .with_reader(|conn| {
            let routing_opt = if let Some(rid) = routing_id_hint
                && !rid.trim().is_empty()
            {
                MasterStore::get::<RoutingRecord>(conn, rid)?
                    .filter(|s| s.data.company == *company)
                    .map(|s| s.data)
            } else {
                None
            }
            .or_else(|| {
                MasterStore::list::<RoutingRecord>(
                    conn,
                    &ListQuery {
                        company: Some(company.as_str().to_string()),
                        include_archived: false,
                        limit: Some(200),
                        ..Default::default()
                    },
                )
                .ok()
                .and_then(|p| {
                    p.items
                        .into_iter()
                        .map(|s| s.data)
                        .find(|r| r.item_id == part_id)
                })
            });

            if let Some(rt) = routing_opt
                && let Some(first_op) = rt.ops.iter().min_by_key(|op| op.op_seq)
            {
                let op_seq = Some(first_op.op_seq);
                let wc_id = first_op.work_center_id.trim();
                if !wc_id.is_empty() {
                    if let Ok(Some(wc)) = MasterStore::get::<WorkCenterRecord>(conn, wc_id)
                        && wc.data.company == *company
                        && !wc.data.name.trim().is_empty()
                    {
                        return Ok((format!("{wc_id} — {}", wc.data.name.trim()), op_seq));
                    }
                    return Ok((wc_id.to_string(), op_seq));
                }
                return Ok((format!("Plant {} Staging", plant_id.as_str()), op_seq));
            }
            Ok((format!("Plant {} Staging", plant_id.as_str()), None))
        })
        .unwrap_or_else(|_| (format!("Plant {} Staging", plant_id.as_str()), None));

    let mut kitted_count = 0usize;
    let mut ready_count = 0usize;
    let mut short_count = 0usize;
    let mut rows: Vec<TableRow> = Vec::with_capacity(components.len().max(1));

    for comp in &components {
        let remaining = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
        let summary = ledger.summary_filtered(&comp.part_id, Some(&plant_id), None);
        let on_hand = summary.total_on_hand;
        let available = summary.available;

        let mut wms_bins: BTreeSet<String> = BTreeSet::new();
        let mut stock_slocs: BTreeSet<String> = BTreeSet::new();
        let mut lots: BTreeSet<String> = BTreeSet::new();

        if let Some(ref proj) = wms_proj {
            for slot in proj.slots.values() {
                if slot.key.part_id == comp.part_id && slot.qty > Decimal::ZERO {
                    let label = if let Some(bin) = proj.bins.get(&slot.key.bin_id) {
                        let bid = bin.bin_id.as_str().trim();
                        if !bin.aisle.trim().is_empty() && !bid.contains(bin.aisle.trim()) {
                            format!("{bid} ({}-R{}-L{})", bin.aisle.trim(), bin.rack, bin.level)
                        } else {
                            bid.to_string()
                        }
                    } else {
                        slot.key.bin_id.as_str().trim().to_string()
                    };
                    if !label.is_empty() {
                        wms_bins.insert(label);
                    }
                    if let Some(ref lot) = slot.key.lot_id
                        && !lot.as_str().trim().is_empty()
                    {
                        lots.insert(lot.as_str().trim().to_string());
                    }
                }
            }
            if wms_bins.is_empty() {
                for bin in proj.bins.values() {
                    if bin.active && bin.dedicated_part.as_ref() == Some(&comp.part_id) {
                        let bid = bin.bin_id.as_str().trim();
                        if !bid.is_empty() {
                            wms_bins.insert(bid.to_string());
                        }
                    }
                }
            }
        }

        for pos in ledger.positions() {
            if pos.key.plant == plant_id
                && pos.key.part_id == comp.part_id
                && pos.on_hand > Decimal::ZERO
            {
                let sloc = pos.key.storage_location.as_str().trim();
                if !sloc.is_empty() {
                    stock_slocs.insert(sloc.to_string());
                }
                if let Some(ref lot) = pos.key.lot_id
                    && !lot.as_str().trim().is_empty()
                {
                    lots.insert(lot.as_str().trim().to_string());
                }
            }
        }

        let mut master_bins: BTreeSet<String> = BTreeSet::new();
        for b in &plant_bins {
            let b_sloc = b.sloc.as_str().trim();
            if stock_slocs.contains(b_sloc) {
                let code = b.bin_code.as_str().trim();
                if !code.is_empty() {
                    master_bins.insert(format!("{code} ({b_sloc})"));
                }
            }
        }
        if wms_bins.is_empty()
            && master_bins.is_empty()
            && stock_slocs.is_empty()
            && let Some(first_bin) = plant_bins.first()
        {
            let code = first_bin.bin_code.as_str().trim();
            let sloc = first_bin.sloc.as_str().trim();
            if !code.is_empty() {
                if !sloc.is_empty() {
                    master_bins.insert(format!("{code} ({sloc})"));
                } else {
                    master_bins.insert(code.to_string());
                }
            }
        }

        let bin_str = if !wms_bins.is_empty() {
            wms_bins.into_iter().take(2).collect::<Vec<_>>().join(", ")
        } else if !master_bins.is_empty() {
            master_bins
                .into_iter()
                .take(2)
                .collect::<Vec<_>>()
                .join(", ")
        } else if !stock_slocs.is_empty() {
            stock_slocs
                .into_iter()
                .take(2)
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            format!("{}-MAIN", plant_id.as_str())
        };
        let bin_lot_cell = if lots.is_empty() {
            bin_str
        } else {
            let lot_str = lots.into_iter().take(2).collect::<Vec<_>>().join(", ");
            format!("{bin_str}\nLot: {lot_str}")
        };

        let op_seq_cell = component_op_seqs
            .get(&comp.part_id)
            .copied()
            .or(first_routing_op_seq)
            .map(|seq| seq.to_string())
            .unwrap_or_else(|| "-".to_string());

        let part_rev_cell = match component_revs.get(&comp.part_id) {
            Some(rev) => format!("{}\nRev {rev}", comp.part_id.as_str()),
            None => comp.part_id.as_str().to_string(),
        };

        let avail_cell = if on_hand == available {
            format!("{} {}", available.normalize(), comp.unit)
        } else {
            format!(
                "{} {}\n(OH: {})",
                available.normalize(),
                comp.unit,
                on_hand.normalize()
            )
        };

        let (st_text, st_style) = if remaining <= Decimal::ZERO {
            kitted_count += 1;
            ("KITTED", BadgeStyle::Pass)
        } else if available >= remaining {
            ready_count += 1;
            ("READY", BadgeStyle::Teal)
        } else if available > Decimal::ZERO {
            short_count += 1;
            ("PARTIAL", BadgeStyle::Warn)
        } else {
            short_count += 1;
            ("SHORT", BadgeStyle::Fail)
        };

        rows.push(TableRow::new(vec![
            CellContent::Monospace(op_seq_cell),
            CellContent::Monospace(part_rev_cell),
            CellContent::Text(comp.description.clone()),
            CellContent::Monospace(bin_lot_cell),
            CellContent::Monospace(format!("{} {}", comp.qty_required.normalize(), comp.unit)),
            CellContent::Monospace(format!("{} {}", comp.qty_issued.normalize(), comp.unit)),
            CellContent::Bold(format!("{} {}", remaining.normalize(), comp.unit)),
            CellContent::Monospace(avail_cell),
            CellContent::WriteBox {
                label: String::new(),
                checkbox: false,
            },
            CellContent::WriteBox {
                label: String::new(),
                checkbox: false,
            },
            CellContent::WriteBox {
                label: "OK".to_string(),
                checkbox: true,
            },
            CellContent::Badge(st_text.to_string(), st_style),
        ]));
    }

    if rows.is_empty() {
        rows.push(TableRow::new(vec![
            CellContent::Monospace("-".into()),
            CellContent::Monospace("-".into()),
            CellContent::Text("No BOM components assigned to this work order.".into()),
            CellContent::Monospace(plant_id.as_str().to_string()),
            CellContent::Monospace("0".into()),
            CellContent::Monospace("0".into()),
            CellContent::Monospace("0".into()),
            CellContent::Monospace("0".into()),
            CellContent::Monospace("-".into()),
            CellContent::Monospace("-".into()),
            CellContent::Monospace("-".into()),
            CellContent::Badge("EMPTY".into(), BadgeStyle::Neutral),
        ]));
    }

    let (readiness_badge, readiness_style) = if short_count > 0 {
        ("SHORTAGE", BadgeStyle::Fail)
    } else if !components.is_empty() && kitted_count == components.len() {
        ("FULLY KITTED", BadgeStyle::Pass)
    } else {
        ("READY TO PICK", BadgeStyle::Teal)
    };

    let mut badges: Vec<(&str, BadgeStyle)> = vec![
        (status_label.as_str(), BadgeStyle::Neutral),
        (readiness_badge, readiness_style),
    ];
    if is_rush {
        badges.push(("RUSH PRIORITY", BadgeStyle::Fail));
    }

    let subtitle = format!(
        "Parent {} Rev {} · Due {}",
        part_id.as_str(),
        revision.as_str(),
        due_date
    );
    let qr_payload = format!("bomcad://work-orders/{wo_trimmed}/pick-list");

    let mut pdf = PdfDocument::new(page_size, meta);
    pdf.draw_header_banner(
        PICK_LIST_BANNER_TITLE,
        wo_trimmed,
        &subtitle,
        &badges,
        Some(&qr_payload),
        Some(wo_trimmed),
    )
    .map_err(|e| DocsError::Validation(format!("pick list PDF header failed: {e}")))?;

    let mut kv_items = vec![
        ("Work Order", wo_trimmed.to_string()),
        (
            "Parent Assembly",
            format!("{} Rev {}", part_id.as_str(), revision.as_str()),
        ),
        (
            "Order Quantity",
            format!("{} {}", qty_ordered.normalize(), parent_unit),
        ),
        ("Dest. Work Center / Staging", destination_wc),
        ("Start / Due Date", format!("{start_date} \u{2013} {due_date}")),
        ("Plant / Warehouse", plant_id.as_str().to_string()),
        (
            "Priority",
            if is_rush {
                "RUSH".to_string()
            } else {
                priority_label.to_ascii_uppercase()
            },
        ),
        ("Printed", printed_stamp),
    ];
    if let Some(ref so) = sales_order_id {
        kv_items.push(("Sales Order", so.clone()));
    }
    if let Some(ref wbs) = wbs_id {
        kv_items.push(("Project / WBS", wbs.as_str().to_string()));
    }
    pdf.draw_kv_strip(&kv_items);

    pdf.draw_section_heading(&format!(
        "Material Pick Schedule ({} component line{})",
        components.len(),
        if components.len() == 1 { "" } else { "s" }
    ));
    let columns = vec![
        TableColumn::new("Op", 20.0, Align::Center),
        TableColumn::new("Part / Rev", 66.0, Align::Left),
        TableColumn::new("Item Desc", 53.0, Align::Left),
        TableColumn::new("Bin / Lot", 64.0, Align::Left),
        TableColumn::new("Req", 33.0, Align::Right),
        TableColumn::new("Issued", 37.0, Align::Right),
        TableColumn::new("To Pick", 39.0, Align::Right),
        TableColumn::new("Avail", 42.0, Align::Right),
        TableColumn::new("Actual Lot", 58.0, Align::Center),
        TableColumn::new("Picked", 40.0, Align::Center),
        TableColumn::new("Verified", 42.0, Align::Center),
        TableColumn::new("Status", 46.0, Align::Center),
    ];
    pdf.draw_table(&columns, &rows);

    pdf.draw_totals_box(&[
        ("Total Component Lines", components.len().to_string(), false),
        ("Fully Kitted Lines", kitted_count.to_string(), false),
        ("Lines Ready to Pick", ready_count.to_string(), false),
        ("Lines Short / Backordered", short_count.to_string(), true),
    ]);

    let mut callout_notes = Vec::new();
    if is_rush {
        callout_notes.push(
            "RUSH ORDER: Prioritize picking and staging directly to the assigned production cell."
                .to_string(),
        );
    }
    if short_count > 0 {
        callout_notes.push(format!(
            "Material alert: {short_count} component line(s) are short at plant {}. Verify open POs or alternate bins before releasing kit.",
            plant_id.as_str()
        ));
    }

    let mut relevant_parts: BTreeSet<&str> = BTreeSet::new();
    let parent_part_trimmed = part_id.as_str().trim();
    if !parent_part_trimmed.is_empty() {
        relevant_parts.insert(parent_part_trimmed);
    }
    for comp in &components {
        let comp_part = comp.part_id.as_str().trim();
        if !comp_part.is_empty() {
            relevant_parts.insert(comp_part);
        }
    }
    if let Ok(ecos) = db.with_reader(|conn| MasterStore::list_ecos(conn, company.as_str())) {
        let mut pending_ecos: Vec<EcoRecord> = ecos
            .into_iter()
            .filter(|eco| {
                is_pending_eco_status(&eco.status)
                    && (relevant_parts.contains(eco.part_id.as_str().trim())
                        || eco.held_work_orders.iter().any(|w| w.trim() == wo_trimmed)
                        || eco.bom_changes.iter().any(|ch| {
                            relevant_parts.contains(ch.part_id.as_str().trim())
                                || ch.replacement_part_id.as_ref().is_some_and(|rep| {
                                    relevant_parts.contains(rep.as_str().trim())
                                })
                        }))
            })
            .collect();
        pending_ecos.sort_by(|a, b| a.eco_id.cmp(&b.eco_id));
        for eco in pending_ecos {
            let status_display = format_eco_status_label(&eco.status);
            let from_rev = eco.from_rev.as_str().trim();
            let to_rev = eco.to_rev.as_str().trim();
            let rev_span = if from_rev.is_empty() && to_rev.is_empty() {
                String::new()
            } else {
                format!(" Rev {from_rev} -> Rev {to_rev}")
            };
            callout_notes.push(format!(
                "Pending ECO Cutover Notice: {} ({}, {}{}) affects this assembly/components \u{2014} verify revision cutover before issuing final kit.",
                eco.eco_id,
                status_display,
                eco.part_id.as_str(),
                rev_span
            ));
        }
    }

    for n in extra_notes {
        let t = n.trim();
        if !t.is_empty() {
            callout_notes.push(t.to_string());
        }
    }
    if !callout_notes.is_empty() {
        pdf.draw_callout_box("Kitting & Warehouse Instructions", &callout_notes);
    }

    pdf.draw_signature_block(&[
        ("Picked By (Warehouse)", None),
        ("Verified By (Production)", None),
        ("Kit Cart / Bin & Date", None),
    ]);

    pdf.finish()
        .map_err(|e| DocsError::Validation(format!("pick list PDF finalize failed: {e}")))
}

fn is_pending_eco_status(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    !matches!(
        norm.as_str(),
        "implemented" | "completed" | "closed" | "rejected" | "cancelled" | "canceled"
    )
}

fn format_eco_status_label(raw: &str) -> String {
    match raw
        .trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_")
        .as_str()
    {
        "draft" => "Draft".to_string(),
        "in_review" => "In Review".to_string(),
        "changes_requested" => "Changes Requested".to_string(),
        "approved" => "Approved".to_string(),
        "analyzed" => "Analyzed".to_string(),
        other => other
            .split('_')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let mut chars = w.chars();
                match chars.next() {
                    Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub fn render_work_order_pick_list(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    wo_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;
    let bytes =
        render_hydrated_work_order_pick_list_pdf(db, caller.actor, &company, wo_id, false, &[])?;
    Ok(pdf_artifact(bytes, &format!("pick-list-{wo_id}")))
}

pub fn render_pick_list(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    req: PickListPdfRequest,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, req.company.as_deref())?;
    let bytes = render_hydrated_work_order_pick_list_pdf(
        db,
        caller.actor,
        &company,
        &req.work_order_id,
        req.page_size_a4,
        &req.notes,
    )?;
    Ok(pdf_artifact(
        bytes,
        &format!("pick-list-{}", req.work_order_id.trim()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_master::{BomLineRecord, ItemKind, PlantMrpSettings, SpecialProcurement};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    fn line(part: &str, qty: i64) -> BomLineRecord {
        BomLineRecord {
            component_item_id: PartId::new(part),
            qty_per: Decimal::from(qty),
            unit: Unit::Ea,
            component_scrap_pct: Decimal::ZERO,
            is_phantom: false,
            operation_seq: Some(10),
            is_optional: false,
            effective_from: None,
            effective_to: None,
            alt_group: None,
            usage_probability_pct: None,
            is_co_product: false,
            is_by_product: false,
        }
    }

    #[test]
    fn pick_list_hydrates_plant_revision_and_effective_bom_lines() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let p200 = PlantId::new("P200");
        let parent = PartId::new("ASM-PICK");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: parent.clone(),
                    company: co.clone(),
                    sku: "ASM-PICK".into(),
                    name: "Pick Assembly".into(),
                    description: String::new(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: Vec::new(),
                    standard_unit_cost_6dp: Decimal::from(50),
                    default_sell_price: Decimal::from(100),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: None,
                    plant_mrp: BTreeMap::new(),
                    revision: Some(Revision::new("B")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;

            let mut expired_line = line("COMP-EXPIRED", 1);
            expired_line.effective_to = Some(d(2026, 12, 10));
            let mut optional_line = line("COMP-OPT", 1);
            optional_line.is_optional = true;
            let mut by_product_line = line("COMP-BYP", 1);
            by_product_line.is_by_product = true;

            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-PICK-P100-A".into(),
                    company: co.clone(),
                    plant_id: p100.clone(),
                    parent_item_id: parent.clone(),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 1, 1)),
                    valid_to: Some(d(2026, 12, 10)),
                    base_qty: Decimal::ONE,
                    lines: vec![line("COMP-OLD", 4)],
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-PICK-P100-B".into(),
                    company: co.clone(),
                    plant_id: p100.clone(),
                    parent_item_id: parent.clone(),
                    revision: Revision::new("B"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 12, 11)),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![
                        line("COMP-ACTIVE", 2),
                        expired_line,
                        optional_line,
                        by_product_line,
                    ],
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-PICK-P200-A".into(),
                    company: co.clone(),
                    plant_id: p200.clone(),
                    parent_item_id: parent.clone(),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 1, 1)),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![line("COMP-P200", 3)],
                },
            )?;
            Ok(())
        })
        .expect("seed pick list BOMs");

        let p100_comps = hydrate_wo_pick_components(
            &db,
            &co,
            "WO-PICK-1",
            &p100,
            &parent,
            Some(&Revision::new("A")),
            None,
            Decimal::from(5),
            d(2026, 12, 14),
            &[],
        )
        .expect("hydrate P100 pick components");
        assert_eq!(p100_comps.len(), 1);
        assert_eq!(p100_comps[0].part_id, PartId::new("COMP-ACTIVE"));
        assert_eq!(p100_comps[0].qty_required, Decimal::from(10));

        let p200_comps = hydrate_wo_pick_components(
            &db,
            &co,
            "WO-PICK-2",
            &p200,
            &parent,
            Some(&Revision::new("A")),
            None,
            Decimal::from(2),
            d(2026, 12, 14),
            &[],
        )
        .expect("hydrate P200 pick components");
        assert_eq!(p200_comps.len(), 1);
        assert_eq!(p200_comps[0].part_id, PartId::new("COMP-P200"));
        assert_eq!(p200_comps[0].qty_required, Decimal::from(6));
    }

    #[test]
    fn pick_list_explodes_phantom_subassemblies_and_honors_explicit_revision() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let parent = PartId::new("ASM-PH-PICK");

        let mk_item = |id: &str, name: &str, kind: ItemKind, rev: Option<&str>| ItemRecord {
            id: PartId::new(id),
            company: co.clone(),
            sku: id.into(),
            name: name.into(),
            description: String::new(),
            kind,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: Decimal::from(10),
            default_sell_price: Decimal::from(20),
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp: BTreeMap::new(),
            revision: rev.map(Revision::new),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        };

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &mk_item("ASM-PH-PICK", "Top Assembly", ItemKind::Manufactured, Some("B")))?;
            let mut ph_item = mk_item("PH-KIT", "Phantom Fastener Kit", ItemKind::Manufactured, Some("A"));
            ph_item.plant_mrp.insert(
                "P100".into(),
                PlantMrpSettings {
                    special_procurement: SpecialProcurement::Phantom50,
                    ..Default::default()
                },
            );
            MasterStore::create(tx, &ph_item)?;
            MasterStore::create(tx, &mk_item("LEAF-SCREW", "M4 Screw", ItemKind::Purchased, Some("A")))?;
            MasterStore::create(tx, &mk_item("LEAF-OLD-REV", "Legacy Bracket", ItemKind::Purchased, Some("A")))?;

            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-PH-PICK-A".into(),
                    company: co.clone(),
                    plant_id: p100.clone(),
                    parent_item_id: parent.clone(),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 1, 1)),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![line("LEAF-OLD-REV", 2)],
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-PH-PICK-B".into(),
                    company: co.clone(),
                    plant_id: p100.clone(),
                    parent_item_id: parent.clone(),
                    revision: Revision::new("B"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 1, 1)),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![line("PH-KIT", 3)],
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-PH-KIT".into(),
                    company: co.clone(),
                    plant_id: p100.clone(),
                    parent_item_id: PartId::new("PH-KIT"),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![line("LEAF-SCREW", 4)],
                },
            )?;
            Ok(())
        })
        .expect("seed phantom pick BOMs");

        // Explicit Rev A selects Rev A BOM ahead of Item Master Rev B.
        let rev_a = hydrate_wo_pick_components(
            &db,
            &co,
            "WO-PH-A",
            &p100,
            &parent,
            Some(&Revision::new("A")),
            None,
            Decimal::from(2),
            d(2026, 12, 14),
            &[],
        )
        .expect("rev A pick list");
        assert_eq!(rev_a.len(), 1);
        assert_eq!(rev_a[0].part_id, PartId::new("LEAF-OLD-REV"));
        assert_eq!(rev_a[0].qty_required, Decimal::from(4));

        // Rev B blows through Phantom50 PH-KIT into LEAF-SCREW (2 * 3 * 4 = 24).
        let rev_b = hydrate_wo_pick_components(
            &db,
            &co,
            "WO-PH-B",
            &p100,
            &parent,
            Some(&Revision::new("B")),
            None,
            Decimal::from(2),
            d(2026, 12, 14),
            &[],
        )
        .expect("rev B phantom pick list");
        assert_eq!(rev_b.len(), 1);
        assert_eq!(rev_b[0].part_id, PartId::new("LEAF-SCREW"));
        assert_eq!(rev_b[0].description, "M4 Screw");
        assert_eq!(rev_b[0].qty_required, Decimal::from(24));
    }

    #[test]
    fn default_pick_list_doc_text_omits_co27_code() {
        let branding = CompanyBranding::minimal("Acme Manufacturing Inc.");
        let printed_at = Utc::now();
        let meta = build_pick_list_document_meta(
            "Acme Manufacturing Inc.",
            "WO-4001",
            "ASM-PUMP",
            printed_at,
            "2026-06-15 10:00 UTC",
            &branding,
        );

        for text in [
            PICK_LIST_BANNER_TITLE,
            meta.title.as_str(),
            meta.footer_left.as_str(),
            meta.subject.as_str(),
        ] {
            assert!(!text.contains("(CO27)"), "unexpected (CO27) in {text}");
            assert!(!text.contains("CO27"), "unexpected CO27 in {text}");
        }
        assert_eq!(PICK_LIST_BANNER_TITLE, "WAREHOUSE PICK LIST & KITTING SHEET");
        assert!(meta.title.contains("Pick List WO-4001"));
        assert!(meta.footer_left.contains("Pick List WO-4001"));
        assert!(meta.subject.contains("Warehouse Pick List & Kitting Sheet"));

        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: "WO-4001".into(),
                    company: co.clone(),
                    plant_id: p100.clone(),
                    item_id: PartId::new("ASM-PUMP"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(5),
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date: d(2026, 6, 15),
                    due_date: d(2026, 6, 20),
                    status: MasterWorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".into(),
                    is_rush: false,
                    components: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed work order");

        let actor = Actor::system_admin("admin");
        let pdf_bytes =
            render_hydrated_work_order_pick_list_pdf(&db, &actor, &co, "WO-4001", false, &[])
                .expect("render pick list pdf");
        assert!(pdf_bytes.starts_with(b"%PDF-"));
        let raw_text = String::from_utf8_lossy(&pdf_bytes);
        assert!(!raw_text.contains("(CO27)"));
        assert!(!raw_text.contains("CO27"));
    }
}

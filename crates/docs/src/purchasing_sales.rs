//! White-label Purchase Order and Sales Order Acknowledgement PDFs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bomcad_docs_pdf::{
    AckStatus, PartyAddress, PoLineExtraMeta, PurchaseOrderDocContext, SalesOrderAckDoc,
    SalesOrderAckLine, ShipmentHold, merge_pdf_bytes, render_purchase_order_pdf_with_meta,
    render_sales_order_ack_pdf,
};
use bomcad_erp_core::{
    CompanyBranding, CompanyCode, Currency, EventFilter, EventStore, PlantId, WbsId,
};
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemRecord, ListQuery, MasterStore, PlantRecord, PoLineRecord,
    PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus, VendorRecord,
};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder, SourcingCatalog};
use bomcad_sales::workbench::diagnostics::{
    SalesOrderDiagnosticsResult, evaluate_sales_order_diagnostics,
};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    DocsCaller, DocsError, DocsResult, HydratedPdfQuery, PdfArtifact, collect_entity_tenant_files,
    company_branding_from_master, enforce_pdm_release_policy, is_cad_or_drawing_file,
    is_pdf_tenant_file, is_placeholder_owner, party_from_branding, party_from_postal_address,
    pdf_artifact, push_unique_pdf, read_tenant_file_bytes, resolve_actor_id_label_opt,
    resolve_and_enforce_read, resolve_item_revision_fallback,
};

/// A purchase order PDF request: the order comes from the record by id.
#[derive(Debug, Deserialize)]
pub struct PurchaseOrderPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "purchase_order_id")]
    pub po_id: String,
    #[serde(default)]
    pub drawing_file_ids: Vec<String>,
    #[serde(default)]
    pub include_linked_drawings: bool,
    #[serde(default)]
    pub internal_draft_preview: bool,
    #[serde(default)]
    pub page_size_a4: bool,
}

fn naive_date_to_utc(d: NaiveDate) -> DateTime<Utc> {
    let ndt = d.and_hms_opt(0, 0, 0).unwrap_or_else(|| Utc::now().naive_utc());
    DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc)
}

fn map_master_po_status(status: PurchaseOrderStatus) -> PoStatus {
    match status {
        PurchaseOrderStatus::Draft => PoStatus::Draft,
        PurchaseOrderStatus::Issued => PoStatus::Approved,
        PurchaseOrderStatus::PartiallyReceived => PoStatus::PartiallyReceived,
        PurchaseOrderStatus::Received => PoStatus::Received,
        PurchaseOrderStatus::Closed => PoStatus::Closed,
        PurchaseOrderStatus::Cancelled => PoStatus::Cancelled,
    }
}

fn delivery_request(order: &PurchaseOrderRecord) -> Option<String> {
    if !matches!(order.status, PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived) {
        return None;
    }
    if let Some(date) = order.vendor_confirmed_date {
        return Some(format!("You confirmed delivery for {date}."));
    }
    if order.vendor_ack_status.as_deref() == Some("expedite_requested") {
        return Some(match order.required_date {
            Some(date) => format!("Please expedite delivery to {date} and confirm the earliest date you can meet."),
            None => "Please expedite this order and confirm the earliest delivery date you can meet.".into(),
        });
    }
    Some("Please confirm when you can deliver the items on this order.".into())
}

fn resolve_buyer_attention_from_signer(
    signer: Option<&str>,
    branding: &CompanyBranding,
) -> Option<String> {
    let name = signer
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_placeholder_owner(s))
        .unwrap_or("Purchasing Department");
    let mut extras = Vec::new();
    if !branding.email.trim().is_empty() && !name.eq_ignore_ascii_case(branding.email.trim()) {
        extras.push(branding.email.trim().to_string());
    }
    if !branding.phone.trim().is_empty() {
        extras.push(branding.phone.trim().to_string());
    }
    if extras.is_empty() {
        Some(name.to_string())
    } else {
        Some(format!("{name} ({})", extras.join(" · ")))
    }
}

fn resolve_po_audit_signers(
    caller: DocsCaller<'_>,
    db: &TenantDb,
    company: &CompanyCode,
    po_id: &str,
    po_status: PurchaseOrderStatus,
) -> (Option<String>, Option<String>, Option<DateTime<Utc>>) {
    let mut events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_id: Some(po_id.to_string()),
            ..Default::default()
        })
        .unwrap_or_default();
    events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));

    let mut created_by: Option<String> = None;
    let mut approved_by: Option<String> = None;
    let mut approved_at: Option<DateTime<Utc>> = None;

    for ev in &events {
        match ev.event_type.as_str() {
            "po.drafted" | "po.created" | "books.po_created" => {
                if created_by.is_none() {
                    let raw = ev
                        .payload
                        .get("created_by")
                        .or_else(|| ev.payload.get("actor"))
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.actor_id);
                    created_by = resolve_actor_id_label_opt(caller, raw);
                }
            }
            "po.approved" | "po.issued" => {
                if po_status == PurchaseOrderStatus::Draft {
                    continue;
                }
                let raw = ev
                    .payload
                    .get("approved_by")
                    .or_else(|| ev.payload.get("issued_by"))
                    .or_else(|| ev.payload.get("actor"))
                    .and_then(Value::as_str)
                    .unwrap_or(&ev.actor_id);
                if let Some(resolved) = resolve_actor_id_label_opt(caller, raw) {
                    let ts = ev
                        .payload
                        .get("approved_at")
                        .and_then(Value::as_str)
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or(ev.occurred_at);
                    approved_by = Some(resolved);
                    approved_at = Some(ts);
                }
            }
            _ => {}
        }
    }

    if po_status == PurchaseOrderStatus::Draft {
        (created_by, None, None)
    } else {
        (created_by, approved_by, approved_at)
    }
}

fn enrich_po_line_description(
    base_desc: &str,
    item_category: &str,
    cost_center: Option<&str>,
    expense_account: Option<&str>,
    work_order_id: Option<&str>,
    vendor_confirmed_date: Option<NaiveDate>,
    require_mtr_cert: bool,
) -> String {
    let mut tags = Vec::new();
    match item_category.trim().to_ascii_lowercase().as_str() {
        "non_stock" | "non-stock" | "nonstock" => tags.push("[Non-Stock]".to_string()),
        "service" => tags.push("[Service]".to_string()),
        _ => {}
    }
    if let Some(conf) = vendor_confirmed_date {
        tags.push(format!("Confirmed: {conf}"));
    }
    if let Some(cc) = cost_center.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("CC: {cc}"));
    }
    if let Some(acct) = expense_account.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("Acct: {acct}"));
    }
    if let Some(wo) = work_order_id.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("WO: {wo}"));
    }
    if require_mtr_cert {
        tags.push("MTR Required".to_string());
    }
    let clean_base = base_desc
        .trim()
        .replace("[Stock] · ", "")
        .replace(" · [Stock]", "")
        .replace("[Stock] ", "")
        .replace(" [Stock]", "")
        .replace("[Stock]", "");
    if tags.is_empty() {
        clean_base.trim().to_string()
    } else {
        format!("{} · {}", clean_base.trim(), tags.join(" · "))
    }
}

fn build_hydrated_po_line(line: &PoLineRecord, rec: &PurchaseOrderRecord) -> PoLine {
    let desc = enrich_po_line_description(
        if line.description.trim().is_empty() {
            line.item_id.as_str()
        } else {
            &line.description
        },
        &line.item_category,
        line.cost_center.as_deref(),
        line.expense_account.as_deref(),
        line.work_order_id.as_deref(),
        line.vendor_confirmed_date,
        line.require_mtr_cert,
    );
    PoLine {
        line_no: line.line_no,
        part_id: line.item_id.clone(),
        description: desc,
        ordered_qty: line.qty_ordered,
        received_qty: line.qty_received,
        invoiced_qty: Decimal::ZERO,
        unit: line.unit,
        unit_price: line.unit_cost,
        weight_kg_per_unit: None,
        wbs_id: line.wbs_id.clone(),
        expected_delivery: line
            .required_date
            .or(rec.required_date)
            .or(rec.expected_date),
    }
}

fn load_vendor_party(
    db: &TenantDb,
    company: &CompanyCode,
    vendor_id: &str,
    fallback_name: Option<&str>,
) -> DocsResult<(PartyAddress, Option<VendorRecord>)> {
    let trimmed_vid = vendor_id.trim();
    let rec: Option<VendorRecord> = db.with_reader(|conn| {
        if let Some(s) = MasterStore::get::<VendorRecord>(conn, trimmed_vid)?
            && s.data.company == *company
        {
            return Ok(Some(s.data));
        }
        if let Some(s) =
            MasterStore::get_by_code::<VendorRecord>(conn, company.as_str(), trimmed_vid)?
        {
            return Ok(Some(s.data));
        }
        let page = MasterStore::list::<VendorRecord>(
            conn,
            &ListQuery {
                company: Some(company.as_str().to_string()),
                include_archived: true,
                limit: Some(500),
                ..Default::default()
            },
        )?;
        Ok(page.items.into_iter().map(|s| s.data).find(|v| {
            v.id.as_str().eq_ignore_ascii_case(trimmed_vid)
                || v.code.eq_ignore_ascii_case(trimmed_vid)
        }))
    })?;

    let mut party = match &rec {
        Some(v) => {
            let name = if v.name.trim().is_empty() {
                v.id.as_str().to_string()
            } else {
                v.name.clone()
            };
            party_from_postal_address(
                name,
                None,
                v.address.as_ref(),
                v.email.clone(),
                v.phone.clone(),
                v.tax_id_tin.clone(),
            )
        }
        None => PartyAddress {
            name: fallback_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(trimmed_vid)
                .to_string(),
            attention: None,
            street: String::new(),
            city: String::new(),
            state: String::new(),
            postal_code: String::new(),
            country_iso2: String::new(),
            tax_id: None,
            email: None,
            phone: None,
        },
    };

    if party.street.trim().is_empty()
        && party.city.trim().is_empty()
        && let Ok(mut events) = db.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("books_vendor_tax_profile".to_string()),
            event_type: Some("books.vendor_tax_profile_upserted".to_string()),
            ..Default::default()
        })
    {
        events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
        let match_code = rec.as_ref().map(|v| v.code.as_str());
        let match_id = rec.as_ref().map(|v| v.id.as_str()).unwrap_or(trimmed_vid);
        let mut tax_addr: Option<String> = None;
        for ev in events {
            let ev_vid = ev
                .payload
                .get("vendor_id")
                .and_then(Value::as_str)
                .unwrap_or(&ev.aggregate_id);
            let matches = ev_vid.eq_ignore_ascii_case(match_id)
                || ev_vid.eq_ignore_ascii_case(trimmed_vid)
                || match_code.is_some_and(|c| ev_vid.eq_ignore_ascii_case(c));
            if matches
                && let Some(addr) = ev
                    .payload
                    .get("remit_address")
                    .or_else(|| ev.payload.get("address"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                tax_addr = Some(addr.to_string());
            }
        }
        if let Some(addr) = tax_addr {
            party.street = addr;
        }
    }

    Ok((party, rec))
}

fn load_plant_ship_to(
    db: &TenantDb,
    company: &CompanyCode,
    plant_id: &PlantId,
    buyer: &PartyAddress,
) -> DocsResult<PartyAddress> {
    let plant_opt: Option<PlantRecord> = db.with_reader(|conn| {
        if let Some(s) = MasterStore::get::<PlantRecord>(conn, plant_id.as_str())?
            && s.data.company == *company
        {
            return Ok(Some(s.data));
        }
        Ok(None)
    })?;

    Ok(match plant_opt {
        Some(p) => {
            let has_addr =
                !p.address.street.trim().is_empty() || !p.address.city.trim().is_empty();
            PartyAddress {
                name: format!("{} — {}", buyer.name, p.name),
                attention: Some("Receiving Dock".to_string()),
                street: if has_addr {
                    p.address.street
                } else {
                    buyer.street.clone()
                },
                city: if has_addr {
                    p.address.city
                } else {
                    buyer.city.clone()
                },
                state: if has_addr {
                    p.address.state
                } else {
                    buyer.state.clone()
                },
                postal_code: if has_addr {
                    p.address.postal_code
                } else {
                    buyer.postal_code.clone()
                },
                country_iso2: if !p.country_iso2.trim().is_empty() {
                    p.country_iso2
                } else {
                    buyer.country_iso2.clone()
                },
                tax_id: None,
                email: buyer.email.clone(),
                phone: buyer.phone.clone(),
            }
        }
        None => {
            let mut copy = buyer.clone();
            copy.attention = Some(format!("Receiving — Plant {}", plant_id.as_str()));
            copy
        }
    })
}

pub fn render_purchase_order(
    db: &TenantDb,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    req: PurchaseOrderPdfRequest,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, req.company.as_deref())?;
    let branding = company_branding_from_master(db, &company)?;
    let mut buyer = party_from_branding(&branding);
    let functional_ccy = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.base_currency))
        })?
        .unwrap_or(Currency::USD);

    let po_id = req.po_id.trim();
    if po_id.is_empty() {
        return Err(DocsError::Validation("po_id is required".into()));
    }
    let rec: PurchaseOrderRecord = db
        .with_reader(|conn| Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id)?.map(|s| s.data)))?
        .filter(|r| r.company == company)
        .ok_or_else(|| DocsError::NotFound(format!("purchase order '{po_id}' not found")))?;
    if !caller.actor.can_access_scope(&company, Some(&rec.plant_id)) {
        return Err(DocsError::Forbidden(
            "purchase order plant is outside caller scope".into(),
        ));
    }

    let (vendor_party, vendor_rec) = load_vendor_party(db, &company, rec.vendor_id.as_str(), None)?;
    let ship_to = load_plant_ship_to(db, &company, &rec.plant_id, &buyer)?;

    let mut linked_po_item_ids: Vec<String> = Vec::new();
    let mut lines = Vec::with_capacity(rec.lines.len());
    let mut header_wbs: Option<WbsId> = None;
    for line in &rec.lines {
        linked_po_item_ids.push(line.item_id.as_str().to_string());
        if header_wbs.is_none() && line.wbs_id.is_some() {
            header_wbs = line.wbs_id.clone();
        }
        lines.push(build_hydrated_po_line(line, &rec));
    }

    let mut notes: Vec<_> = delivery_request(&rec).into_iter().collect();
    if let Some(ref wo_id) = rec.parent_wo_id {
        notes.push(format!("Linked Work Order: {wo_id}"));
    }
    if rec.is_subcontract {
        notes.push(
            "Subcontract / Outside Processing Order: include process certification & lot traceability on return shipment."
                .to_string(),
        );
    }
    if let Some(ref tracking) = rec.tracking_number {
        let carrier = rec
            .carrier
            .as_deref()
            .map(|c| format!("{c} — "))
            .unwrap_or_default();
        notes.push(format!("Shipment Tracking: {carrier}{tracking}"));
    }

    let payment_terms = vendor_rec
        .as_ref()
        .map(|v| bomcad_docs_pdf::payment_terms_label(v.payment_terms_days));
    let (recorded_creator, recorded_approver, recorded_approved_at) =
        resolve_po_audit_signers(caller, db, &company, &rec.id, rec.status);
    buyer.attention = resolve_buyer_attention_from_signer(recorded_creator.as_deref(), &branding);

    let po = PurchaseOrder {
        id: rec.id.clone(),
        company: rec.company.clone(),
        plant: rec.plant_id.clone(),
        vendor_id: rec.vendor_id.clone(),
        currency: rec.currency,
        functional_currency: functional_ccy,
        fx_rate_to_functional: Decimal::ONE,
        status: map_master_po_status(rec.status),
        rfq_id: None,
        created_by: recorded_creator.unwrap_or_default(),
        approved_by: recorded_approver,
        created_at: naive_date_to_utc(rec.order_date),
        approved_at: recorded_approved_at,
        lines,
        receipts: Vec::new(),
        cancel_reason: None,
    };
    let ctx = PurchaseOrderDocContext {
        buyer,
        vendor: vendor_party,
        ship_to,
        wbs_id: header_wbs,
        payment_terms,
        delivery_terms: None,
        shipping_method: rec.carrier.clone(),
        freight_amount: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        notes,
        page_size_a4: req.page_size_a4,
    };
    let hydrated_po_id = Some(rec.id.clone());

    let mut explicit_drawing_rows: Vec<TenantFileRow> = Vec::new();
    for fid in &req.drawing_file_ids {
        let trimmed = fid.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row = db
            .get_tenant_file(trimmed)?
            .filter(|r| r.company == company)
            .ok_or_else(|| DocsError::NotFound(format!("drawing file '{trimmed}' not found")))?;
        explicit_drawing_rows.push(row);
    }
    let explicit_refs: Vec<&TenantFileRow> = explicit_drawing_rows.iter().collect();
    enforce_pdm_release_policy(&explicit_refs, req.internal_draft_preview, true)?;

    let mut linked_drawing_rows: Vec<TenantFileRow> = Vec::new();
    if req.include_linked_drawings {
        let mut seen_ids: BTreeSet<String> = explicit_drawing_rows
            .iter()
            .map(|r| r.file_id.clone())
            .collect();
        if let Some(ref pid) = hydrated_po_id {
            for row in collect_entity_tenant_files(db, &company, None, pid) {
                if is_cad_or_drawing_file(&row) && seen_ids.insert(row.file_id.clone()) {
                    linked_drawing_rows.push(row);
                }
            }
        }
        for item_id in &linked_po_item_ids {
            for row in collect_entity_tenant_files(db, &company, None, item_id) {
                if is_cad_or_drawing_file(&row) && seen_ids.insert(row.file_id.clone()) {
                    linked_drawing_rows.push(row);
                }
            }
        }
        let linked_refs: Vec<&TenantFileRow> = linked_drawing_rows.iter().collect();
        enforce_pdm_release_policy(&linked_refs, req.internal_draft_preview, false)?;
    }

    let sourcing_catalog = SourcingCatalog::rebuild_from_store(db, Some(&company)).ok();
    let mut line_meta: BTreeMap<u32, PoLineExtraMeta> = BTreeMap::new();
    for line in &po.lines {
        let entry = line_meta.entry(line.line_no).or_default();
        if entry.revision.is_none() {
            let item_opt = db
                .with_reader(|conn| {
                    Ok(MasterStore::get::<ItemRecord>(conn, line.part_id.as_str())?
                        .filter(|s| s.data.company == company)
                        .map(|s| s.data))
                })
                .ok()
                .flatten();
            entry.revision =
                resolve_item_revision_fallback(db, &company, line.part_id.as_str(), item_opt.as_ref());
        }
        if entry.vendor_part_number.is_none()
            && let Some(ref cat) = sourcing_catalog
        {
            entry.vendor_part_number = cat
                .pirs
                .values()
                .filter(|p| {
                    p.active
                        && p.vendor_id == po.vendor_id
                        && p.part_id == line.part_id
                        && p.vendor_part_number
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                })
                .min_by_key(|p| p.preferred_rank)
                .and_then(|p| p.vendor_part_number.clone());
        }
    }

    let po_bytes = render_purchase_order_pdf_with_meta(&po, &ctx, &line_meta).map_err(|e| {
        DocsError::Validation(format!("Purchase Order PDF rendering failed: {e}"))
    })?;

    let mut pdfs = vec![po_bytes];
    let mut seen_hashes = BTreeSet::new();
    for row in explicit_drawing_rows
        .iter()
        .chain(linked_drawing_rows.iter())
    {
        if is_pdf_tenant_file(row)
            && let Some(bytes) = read_tenant_file_bytes(tenant_dir, row)
        {
            push_unique_pdf(&mut pdfs, &mut seen_hashes, bytes);
        }
    }

    let final_bytes = if pdfs.len() == 1 {
        pdfs.into_iter().next().unwrap_or_default()
    } else {
        let slices: Vec<&[u8]> = pdfs.iter().map(Vec::as_slice).collect();
        merge_pdf_bytes(&slices).map_err(|e| {
            DocsError::Validation(format!("merging Purchase Order supplier drawings failed: {e}"))
        })?
    };

    let file_stem = if po.id.trim().to_ascii_lowercase().starts_with("po-") {
        po.id.trim().to_string()
    } else {
        format!("po-{}", po.id.trim())
    };
    Ok(pdf_artifact(final_bytes, &file_stem))
}

/// What on the record keeps this order from shipping, in the terms the customer meets it.
fn shipment_holds(so: &SalesOrderRecord, diagnostics: &SalesOrderDiagnosticsResult) -> Vec<ShipmentHold> {
    let has_error = |codes: &[&str]| {
        diagnostics
            .blockers
            .iter()
            .any(|b| b.severity.eq_ignore_ascii_case("error") && codes.contains(&b.code.as_str()))
    };
    let credit_released = so
        .credit_status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|s| matches!(s.as_str(), "released" | "credit_released"));
    let present = |v: Option<&str>| v.is_some_and(|s| !s.trim().is_empty());

    let mut holds = Vec::new();
    if !credit_released
        && (diagnostics.customer.credit_hold
            || has_error(&["CREDIT_BLOCKED", "CUSTOMER_CREDIT_HOLD", "CREDIT_LIMIT_EXCEEDED"]))
    {
        holds.push(ShipmentHold::AccountReview);
    }
    if present(so.delivery_block.as_deref()) || present(diagnostics.customer.delivery_block.as_deref())
    {
        holds.push(ShipmentHold::DeliveryHold);
    }
    if has_error(&["STOCK_SHORTAGE", "STOCK_PARTIAL_SHORTAGE"]) {
        holds.push(ShipmentHold::AwaitingStock);
    }
    if has_error(&["MISSING_TAX_EXEMPTION_CERT"]) {
        holds.push(ShipmentHold::TaxExemptionCertificate);
    }
    holds
}

/// The seller's person for this customer's account: the latest CRM owner assignment whose user
/// resolves to a name.
fn account_owner_name(
    caller: DocsCaller<'_>,
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &str,
) -> Option<String> {
    let mut events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("crm_customer_owner".to_string()),
            aggregate_id: Some(customer_id.to_string()),
            event_type: Some("crm.customer_owner_assigned".to_string()),
            ..Default::default()
        })
        .ok()?;
    events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
    events.iter().rev().find_map(|ev| {
        ev.payload
            .get("owner_user_id")
            .and_then(Value::as_str)
            .and_then(|id| resolve_actor_id_label_opt(caller, id))
            .or_else(|| {
                ev.payload
                    .get("owner_display_name")
                    .and_then(Value::as_str)
                    .and_then(|n| resolve_actor_id_label_opt(caller, n))
            })
    })
}

fn pickup_ack_status(
    db: &TenantDb,
    order: &SalesOrderRecord,
    exempt: bool,
) -> DocsResult<AckStatus> {
    use MasterSalesOrderStatus as Status;
    if order.status == Status::Cancelled {
        return Ok(AckStatus::Released);
    }
    if matches!(order.status, Status::Invoiced | Status::Closed | Status::Shipped) {
        let invoices = db.query_documents(&order.company, Some("invoice"), None)?;
        let mut receipts = bomcad_sales::orders_service::pickup::pickup_receipts([order], &invoices);
        let receipt = receipts.remove(order.id.as_str()).ok_or_else(|| {
            DocsError::Validation("Check the pickup receipt in Books before printing.".into())
        })?;
        return Ok(AckStatus::Collected {
            date: receipt.date,
            tax: receipt.tax_amount,
            total: receipt.grand_total,
        });
    }
    let [line] = order.lines.as_slice() else {
        return Err(DocsError::Validation("Check the item held for pickup.".into()));
    };
    let rate = line
        .configuration_json
        .as_ref()
        .and_then(|fields| fields["pickup_hold"]["tax_rate"].as_str());
    let tax = if exempt {
        Some(Decimal::ZERO)
    } else if let Some(rate) = rate {
        let rate = Decimal::from_str_exact(rate)
            .map_err(|_| DocsError::Validation("Check the pickup tax rate.".into()))?;
        let (tax, _) = bomcad_books::CounterSaleRequest::amounts(
            line.qty_ordered, line.unit_price, rate, order.currency,
        )?;
        Some(tax)
    } else {
        None
    };
    Ok(AckStatus::Pickup { tax })
}

fn build_sales_order_ack_doc(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    order_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<SalesOrderAckDoc> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;

    let so: SalesOrderRecord = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, order_id.trim()))?
        .filter(|s| s.data.company == company && !s.status.eq_ignore_ascii_case("archived"))
        .map(|s| s.data)
        .ok_or_else(|| DocsError::NotFound(format!("sales order '{order_id}' not found")))?;

    if !caller.actor.can_access_scope(&company, Some(&so.plant_id)) {
        return Err(DocsError::Forbidden(
            "sales order plant is outside caller scope".into(),
        ));
    }

    let load_customer = |cid: &str| -> DocsResult<Option<CustomerRecord>> {
        let trimmed = cid.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        Ok(db.with_reader(|conn| {
            if let Some(s) = MasterStore::get::<CustomerRecord>(conn, trimmed)?
                && s.data.company == company
            {
                return Ok(Some(s.data));
            }
            if let Some(s) =
                MasterStore::get_by_code::<CustomerRecord>(conn, company.as_str(), trimmed)?
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })?)
    };

    let partners = so.partners.as_ref();
    let customer = load_customer(so.customer_id.as_str())?;
    let partner = |id: Option<&str>| -> DocsResult<Option<CustomerRecord>> {
        id.map(&load_customer).transpose().map(Option::flatten)
    };
    let bill_to_partner = partner(partners.and_then(|p| p.bill_to_customer_id.as_deref()))?;
    let payer_partner = partner(partners.and_then(|p| p.payer_customer_id.as_deref()))?;
    let ship_to_partner = partner(partners.and_then(|p| p.ship_to_customer_id.as_deref()))?;

    let named = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let customer_name = named(customer.as_ref().map(|c| c.name.as_str()))
        .unwrap_or_else(|| so.customer_id.as_str().to_string());
    let bill_to_name = named(partners.and_then(|p| p.bill_to_name.as_deref()))
        .or_else(|| named(bill_to_partner.as_ref().map(|c| c.name.as_str())))
        .unwrap_or_else(|| customer_name.clone());
    let ship_to_name = named(partners.and_then(|p| p.ship_to_name.as_deref()))
        .or_else(|| named(ship_to_partner.as_ref().map(|c| c.name.as_str())))
        .unwrap_or_else(|| customer_name.clone());

    let bill_addr = so
        .bill_to
        .as_ref()
        .or_else(|| bill_to_partner.as_ref().and_then(|c| c.billing_address.as_ref()))
        .or_else(|| payer_partner.as_ref().and_then(|c| c.billing_address.as_ref()))
        .or_else(|| customer.as_ref().and_then(|c| c.billing_address.as_ref()));
    let ship_addr = so
        .ship_to
        .as_ref()
        .or_else(|| ship_to_partner.as_ref().and_then(|c| c.shipping_address.as_ref()))
        .or_else(|| customer.as_ref().and_then(|c| c.shipping_address.as_ref()));

    let delivery_contact = customer.as_ref().filter(|_| !so.is_pickup_hold());
    let bill_to = party_from_postal_address(
        bill_to_name,
        None,
        bill_addr,
        delivery_contact.and_then(|c| c.email.clone()),
        delivery_contact.and_then(|c| c.phone.clone()),
        None,
    );
    let ship_to = party_from_postal_address(
        ship_to_name,
        None,
        ship_addr,
        None,
        ship_to_partner
            .as_ref()
            .and_then(|c| c.phone.clone())
            .or_else(|| delivery_contact.and_then(|c| c.phone.clone())),
        None,
    );

    let diagnostics = evaluate_sales_order_diagnostics(db, company.as_str(), &so)
        .map_err(|e| DocsError::Validation(e.to_string()))?;
    if diagnostics.price_pending {
        return Err(DocsError::Validation(format!(
            "Correct or approve the price on {} before creating a customer acknowledgement.",
            so.id
        )));
    }

    let status = match so.status {
        _ if so.is_pickup_hold() => pickup_ack_status(db, &so, diagnostics.customer.tax_exempt)?,
        MasterSalesOrderStatus::Draft => AckStatus::Draft,
        MasterSalesOrderStatus::Confirmed | MasterSalesOrderStatus::InProduction => {
            AckStatus::Confirmed
        }
        MasterSalesOrderStatus::PartiallyShipped => AckStatus::PartiallyShipped,
        MasterSalesOrderStatus::Shipped
        | MasterSalesOrderStatus::Invoiced
        | MasterSalesOrderStatus::Closed => AckStatus::Shipped,
        MasterSalesOrderStatus::Cancelled => AckStatus::Cancelled,
    };

    let mut lines = Vec::with_capacity(so.lines.len());
    for line in &so.lines {
        let item = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<ItemRecord>(conn, line.item_id.as_str())?
                    .filter(|s| s.data.company == company)
                    .map(|s| s.data))
            })
            .ok()
            .flatten();
        let description = named(Some(&line.description))
            .or_else(|| named(item.as_ref().map(|i| i.name.as_str())))
            .unwrap_or_else(|| line.item_id.as_str().to_string());
        lines.push(SalesOrderAckLine {
            line_no: line.line_no,
            part_id: named(line.configured_sku.as_deref())
                .unwrap_or_else(|| line.item_id.as_str().to_string()),
            revision: resolve_item_revision_fallback(
                db,
                &company,
                line.item_id.as_str(),
                item.as_ref(),
            ),
            description,
            qty: line.qty_ordered,
            qty_shipped: line.qty_shipped,
            unit: line.unit.code().to_string(),
            unit_price: line.unit_price,
            requested_date: line.requested_date,
        });
    }

    let mut branding = company_branding_from_master(db, &company)?;
    if branding.street.trim().is_empty()
        && branding.city.trim().is_empty()
        && let Ok(Some(plant)) = db.with_reader(|conn| {
            Ok(MasterStore::get::<PlantRecord>(conn, so.plant_id.as_str())?
                .filter(|s| s.data.company == company)
                .map(|s| s.data))
        })
        && (!plant.address.street.trim().is_empty() || !plant.address.city.trim().is_empty())
    {
        branding.street = match plant.address.street2.as_deref().map(str::trim) {
            Some(s2) if !s2.is_empty() && !plant.address.street.trim().is_empty() => {
                format!("{}, {s2}", plant.address.street.trim())
            }
            Some(s2) if !s2.is_empty() => s2.to_string(),
            _ => plant.address.street,
        };
        branding.city = plant.address.city;
        branding.state = plant.address.state;
        branding.postal_code = plant.address.postal_code;
        if !plant.address.country_iso2.trim().is_empty() {
            branding.country_iso2 = plant.address.country_iso2;
        } else if !plant.country_iso2.trim().is_empty() {
            branding.country_iso2 = plant.country_iso2;
        }
    }

    Ok(SalesOrderAckDoc {
        order_id: so.id.clone(),
        branding,
        order_date: so.order_date,
        customer_po: so.customer_po.clone(),
        requested_ship_date: so.requested_date,
        currency: so.currency,
        status,
        holds: shipment_holds(&so, &diagnostics),
        payment_terms: match so.payment_terms_days {
            0 if so.status == MasterSalesOrderStatus::Draft => customer
                .as_ref()
                .map(|c| c.payment_terms_days)
                .filter(|days| *days > 0)
                .map(|days| format!("Net {days}")),
            days => Some(bomcad_docs_pdf::payment_terms_label(days)),
        },
        bill_to,
        ship_to,
        lines,
        contact: account_owner_name(caller, db, &company, so.customer_id.as_str()),
        page_size_a4: false,
    })
}

pub fn render_sales_order_acknowledgement(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    order_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let doc = build_sales_order_ack_doc(db, caller, order_id, query)?;
    let bytes = render_sales_order_ack_pdf(&doc).map_err(|e| {
        DocsError::Validation(format!("sales order acknowledgement PDF failed: {e}"))
    })?;
    Ok(pdf_artifact(bytes, &format!("sales-order-ack-{}", doc.order_id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Actor, Role, Unit};
    use bomcad_master::{BusinessProfile, ItemKind};
    use serde_json::json;

    fn seed_ack_fixture(so_json: Value) -> (TenantDb, Actor) {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let company: CompanyRecord = serde_json::from_value(json!({
            "company_code": "US01",
            "legal_name": "Midwest Hydraulic Components Inc.",
            "business_profile": BusinessProfile::EnterpriseMfg,
            "base_currency": Currency::USD,
            "street": "900 Harbor Industrial Blvd",
            "city": "Milwaukee",
            "state": "WI",
            "postal_code": "53204",
            "country_iso2": "US"
        }))
        .expect("company");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P100",
            "company": "US01",
            "name": "Milwaukee Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "US-STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-ACK",
            "company": "US01",
            "code": "ACK",
            "name": "Northstar Heavy Equipment Inc.",
            "credit_limit": "50000.00",
            "billing_address": {
                "street": "500 Commerce Dr",
                "city": "Green Bay",
                "state": "WI",
                "postal_code": "54301",
                "country_iso2": "US"
            },
            "shipping_address": {
                "street": "880 Assembly Way",
                "city": "Appleton",
                "state": "WI",
                "postal_code": "54911",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "SVC-CAL-01",
            "company": "US01",
            "sku": "SVC-CAL-01",
            "name": "Hydraulic Bench Calibration",
            "kind": ItemKind::NonInventory,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "100.00",
            "default_sell_price": "250.00"
        }))
        .expect("item");
        let so: SalesOrderRecord = serde_json::from_value(so_json).expect("sales order");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &company)?;
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &so)?;
            Ok(())
        })
        .expect("seed ack fixture");

        let actor = Actor {
            id: "user-shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: Vec::new(),
            allowed_plants: Vec::new(),
        };
        (db, actor)
    }

    fn ack_caller_parts() -> (impl Fn(&str) -> Option<(String, String)>, HydratedPdfQuery) {
        (
            |_: &str| -> Option<(String, String)> { None },
            HydratedPdfQuery {
                company: Some("US01".to_string()),
                ..Default::default()
            },
        )
    }

    #[test]
    fn unapproved_price_cannot_be_sent_as_a_confirmation() {
        use bomcad_sales::workbench::{WorkbenchCaller, upsert_price_list};
        let mut lines = ack_line();
        lines[0]["unit_price"] = json!("7.80");
        let (db, actor) = seed_ack_fixture(json!({
            "id": "SO-PRICE", "company": "US01", "plant_id": "P100", "customer_id": "CUST-ACK",
            "order_date": "2026-06-10", "requested_date": "2026-06-25", "currency": Currency::USD,
            "status": MasterSalesOrderStatus::Confirmed, "lines": lines
        }));
        let admin = Actor::system_admin("manager");
        upsert_price_list(&db, &WorkbenchCaller { actor: &admin, display_name: "Manager", is_agent: false },
            serde_json::from_value(json!({
                "company":"US01","id":"PL-STD","name":"Standard","currency":"USD",
                "entries":[{"part_id":"SVC-CAL-01","base_unit_price":"78.00","max_discount_pct":"15"}]
            })).unwrap()
        ).unwrap();
        let (lookup, query) = ack_caller_parts();
        let caller = DocsCaller { actor: &actor, display_name: "Shari Sales", email: "sales@example.test", resolve_user: &lookup };
        let print = || render_sales_order_acknowledgement(&db, caller, "SO-PRICE", &query);
        assert!(matches!(print(), Err(DocsError::Validation(message)) if message.contains("approve the price")));
        db.with_writer_tx(|tx| {
            let mut order = MasterStore::get::<SalesOrderRecord>(tx, "SO-PRICE")?.unwrap();
            order.data.lines[0].unit_price = Decimal::from(78);
            MasterStore::update(tx, &order.data, order.version)?;
            Ok(())
        }).unwrap();
        assert!(print().unwrap().bytes.starts_with(b"%PDF-"));
    }

    fn ack_line() -> Value {
        json!([{
            "line_no": 1,
            "item_id": "SVC-CAL-01",
            "description": "Hydraulic Bench Calibration",
            "qty_ordered": "2",
            "unit": Unit::Ea,
            "unit_price": "250.00"
        }])
    }

    #[test]
    fn a_draft_order_is_acknowledged_as_a_draft_with_the_customers_addresses() {
        let (db, actor) = seed_ack_fixture(json!({
            "id": "SO-DRAFT-CLEAN",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-ACK",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": MasterSalesOrderStatus::Draft,
            "lines": ack_line()
        }));
        let (lookup, query) = ack_caller_parts();
        let caller = DocsCaller {
            actor: &actor,
            display_name: "Shari Sales",
            email: "shari@mhc.example",
            resolve_user: &lookup,
        };

        let doc = build_sales_order_ack_doc(&db, caller, "SO-DRAFT-CLEAN", &query)
            .expect("build ack doc");
        assert_eq!(doc.status, AckStatus::Draft);
        assert!(doc.holds.is_empty(), "{:?}", doc.holds);
        assert_eq!(doc.bill_to.street, "500 Commerce Dr");
        assert_eq!(doc.ship_to.street, "880 Assembly Way");
        assert_eq!(doc.requested_ship_date, NaiveDate::from_ymd_opt(2026, 6, 25));
        assert_eq!(doc.lines[0].requested_date, None);
        assert_eq!(doc.payment_terms, None, "no terms are on the order or the customer");
        assert_eq!(doc.contact, None);

        let pdf = render_sales_order_acknowledgement(&db, caller, "SO-DRAFT-CLEAN", &query)
            .expect("render ack pdf");
        assert!(pdf.bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn the_pickup_staff_note_never_changes_the_customer_acknowledgement() {
        let mut lines = ack_line();
        lines[0]["configuration_json"] = json!({"pickup_hold":{"tax_rate":"7.5"}});
        let (db, actor) = seed_ack_fixture(json!({
            "id":"SO-COLLECT", "company":"US01", "plant_id":"P100", "customer_id":"CUST-ACK",
            "order_date":"2026-06-10", "requested_date":"2026-06-25", "currency":"USD",
            "status":"confirmed", "lines":lines
        }));
        let (lookup, query) = ack_caller_parts();
        let caller = DocsCaller {
            actor:&actor, display_name:"Shari Sales", email:"shari@mhc.example", resolve_user:&lookup,
        };
        let document = || build_sales_order_ack_doc(&db, caller, "SO-COLLECT", &query).unwrap();
        let plain = document();
        assert_eq!(plain.status, AckStatus::Pickup { tax: Some(Decimal::new(375, 1)) });
        db.with_writer_tx(|tx| {
            let mut order = MasterStore::get::<SalesOrderRecord>(tx, "SO-COLLECT")?.unwrap();
            order.data.lines[0].configuration_json = Some(json!({
                "pickup_hold":{"tax_rate":"7.5","staff_note":"Get the dolly."}
            }));
            MasterStore::update(tx, &order.data, order.version)?;
            Ok(())
        }).unwrap();
        assert_eq!(document(), plain);
    }

    #[test]
    fn a_configured_valve_awaits_finished_stock_before_shipping() {
        let (db, actor) = seed_ack_fixture(json!({
            "id": "SO-VALVE", "company": "US01", "plant_id": "P100", "customer_id": "CUST-ACK",
            "order_date": "2026-06-10", "requested_date": "2026-06-25",
            "currency": Currency::USD, "status": MasterSalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 10, "item_id": "VALVE-VITON", "description": "Viton valve",
                "qty_ordered": "3", "unit": Unit::Ea, "unit_price": "720.00",
                "is_configured_mto": true, "configured_sku": "VALVE-VITON"
            }]
        }));
        let (lookup, query) = ack_caller_parts();
        let caller = DocsCaller {
            actor: &actor,
            display_name: "Shari Sales",
            email: "shari@mhc.example",
            resolve_user: &lookup,
        };
        let order = db.with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-VALVE"))
            .unwrap().unwrap().data;
        let diagnostics = evaluate_sales_order_diagnostics(&db, "US01", &order).unwrap();
        assert!(!diagnostics.can_ship);
        assert_eq!(diagnostics.line_availability[0].shortfall, "3");
        let doc = build_sales_order_ack_doc(&db, caller, "SO-VALVE", &query).unwrap();
        assert_eq!(doc.holds, vec![ShipmentHold::AwaitingStock]);
    }

    #[test]
    fn holds_come_from_the_record_and_a_confirmed_order_stays_confirmed() {
        let (db, actor) = seed_ack_fixture(json!({
            "id": "SO-HELD-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-ACK",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": MasterSalesOrderStatus::Confirmed,
            "payment_terms_days": 45,
            "delivery_block": "credit_review",
            "lines": ack_line()
        }));
        let blocked: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-CREDIT-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-ACK",
            "order_date": "2026-06-10",
            "currency": Currency::USD,
            "status": MasterSalesOrderStatus::Confirmed,
            "credit_status": "blocked",
            "payment_terms_days": 0,
            "lines": ack_line()
        }))
        .expect("credit-blocked so");
        db.with_writer_tx(|tx| MasterStore::create(tx, &blocked))
            .expect("seed credit-blocked order");
        let (lookup, query) = ack_caller_parts();
        let caller = DocsCaller {
            actor: &actor,
            display_name: "Shari Sales",
            email: "shari@mhc.example",
            resolve_user: &lookup,
        };

        let held = build_sales_order_ack_doc(&db, caller, "SO-HELD-1", &query)
            .expect("build held ack doc");
        assert_eq!(held.status, AckStatus::Confirmed);
        assert_eq!(held.holds, vec![ShipmentHold::DeliveryHold]);
        assert_eq!(held.payment_terms.as_deref(), Some("Net 45"));

        let credit = build_sales_order_ack_doc(&db, caller, "SO-CREDIT-1", &query)
            .expect("build credit-blocked ack doc");
        assert_eq!(credit.status, AckStatus::Confirmed);
        assert_eq!(credit.payment_terms.as_deref(), Some("Due on receipt"));
        assert!(credit.holds.contains(&ShipmentHold::AccountReview), "{:?}", credit.holds);
        assert!(!credit.holds.contains(&ShipmentHold::DeliveryHold), "{:?}", credit.holds);
    }

    #[test]
    fn supplier_copy_distinguishes_delivery_requests_from_confirmations() {
        let mut po: PurchaseOrderRecord = serde_json::from_value(json!({
            "id": "PO-UNCONF-01",
            "company": "US01",
            "plant_id": "P100",
            "vendor_id": "V-STEEL",
            "order_date": "2026-06-01",
            "expected_date": "2026-07-10",
            "currency": Currency::USD,
            "status": PurchaseOrderStatus::Issued,
            "lines": [
                {
                    "line_no": 10,
                    "item_id": "BAR-4140",
                    "description": "4140 Alloy Steel Bar",
                    "unit_cost": "25.00",
                    "unit": Unit::Ea,
                    "qty_ordered": "10",
                    "vendor_promise_date": "2026-07-10"
                },
                {
                    "line_no": 20,
                    "item_id": "SEAL-KIT",
                    "description": "Hydraulic Seal Kit",
                    "unit_cost": "14.50",
                    "unit": Unit::Ea,
                    "qty_ordered": "5",
                    "vendor_promise_date": "2026-07-10",
                    "vendor_confirmed_date": "2026-07-04"
                }
            ]
        }))
        .expect("po record");

        po.vendor_ack_status = Some("expedite_requested".into());
        po.required_date = NaiveDate::from_ymd_opt(2026, 7, 6);
        let request = delivery_request(&po).unwrap();
        assert!(request.contains("Please expedite delivery to 2026-07-06"));
        assert!(!request.contains("2026-07-10"));
        po.vendor_ack_status = Some("confirmed".into());
        po.vendor_confirmed_date = NaiveDate::from_ymd_opt(2026, 7, 7);
        assert_eq!(delivery_request(&po).as_deref(), Some("You confirmed delivery for 2026-07-07."));
        po.status = PurchaseOrderStatus::Cancelled;
        assert!(delivery_request(&po).is_none());

        let unconfirmed = build_hydrated_po_line(&po.lines[0], &po);
        assert!(
            !unconfirmed.description.contains("Confirmed:"),
            "unconfirmed promise date leaked Confirmed tag: {}",
            unconfirmed.description
        );
        assert_eq!(unconfirmed.description, "4140 Alloy Steel Bar");

        let confirmed = build_hydrated_po_line(&po.lines[1], &po);
        assert!(
            confirmed.description.contains("Confirmed: 2026-07-04"),
            "confirmed date missing Confirmed tag: {}",
            confirmed.description
        );
    }
}

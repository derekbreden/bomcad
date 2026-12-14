//! White-label Purchase Order and Sales Order Acknowledgement PDFs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;

use bomcad_books::{de_decimal_flex, de_opt_decimal_flex};
use bomcad_docs_pdf::po_doc::normalize_incoterms_2020;
use bomcad_docs_pdf::{
    PartyAddress, PoLineExtraMeta, PurchaseOrderDocContext, SalesOrderAckDoc, SalesOrderAckLine,
    merge_pdf_bytes, render_purchase_order_pdf_with_meta, render_sales_order_ack_pdf,
};
use bomcad_erp_core::{
    CompanyBranding, CompanyCode, Currency, EventFilter, EventStore, PartId, PlantId, Unit,
    VendorId, WbsId,
};
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemRecord, ListQuery, MasterStore, PlantRecord, PoLineRecord,
    PostalAddress, PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus, VendorRecord,
};
use bomcad_platform_db::{TenantDb, TenantFileRow};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder, SourcingCatalog};
use bomcad_sales::workbench::diagnostics::evaluate_sales_order_diagnostics;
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

#[derive(Debug, Deserialize)]
pub struct StandalonePoLineInput {
    #[serde(default)]
    pub line_no: Option<u32>,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(
        alias = "qty",
        alias = "qty_ordered",
        deserialize_with = "de_decimal_flex"
    )]
    pub ordered_qty: Decimal,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(alias = "unit_cost", deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub item_category: Option<String>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub expense_account: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default, alias = "expected_delivery")]
    pub required_date: Option<String>,
    #[serde(default)]
    pub vendor_confirmed_date: Option<String>,
    #[serde(default)]
    pub require_mtr_cert: bool,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub vendor_part_number: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PurchaseOrderPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "purchase_order_id")]
    pub po_id: Option<String>,
    #[serde(default)]
    pub purchase_order: Option<PurchaseOrder>,
    #[serde(default)]
    pub context: Option<PurchaseOrderDocContext>,
    #[serde(default, alias = "id")]
    pub po_number: Option<String>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub vendor_name: Option<String>,
    #[serde(default)]
    pub plant_id: Option<String>,
    #[serde(default)]
    pub order_date: Option<String>,
    #[serde(default)]
    pub required_date: Option<String>,
    #[serde(default)]
    pub vendor_confirmed_date: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub parent_wo_id: Option<String>,
    #[serde(default)]
    pub is_subcontract: bool,
    #[serde(default)]
    pub payment_terms: Option<String>,
    #[serde(default)]
    pub delivery_terms: Option<String>,
    #[serde(default)]
    pub shipping_method: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub freight_amount: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub lines: Vec<StandalonePoLineInput>,
    #[serde(default)]
    pub drawing_file_ids: Vec<String>,
    #[serde(default)]
    pub include_linked_drawings: bool,
    #[serde(default)]
    pub internal_draft_preview: bool,
    #[serde(default)]
    pub page_size_a4: bool,
}

fn parse_opt_naive_date(raw: Option<&str>, field: &str) -> DocsResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                DocsError::Validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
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

fn parse_po_status_str(raw: Option<&str>) -> PoStatus {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "draft" => PoStatus::Draft,
        "partially_received" | "partial" => PoStatus::PartiallyReceived,
        "received" => PoStatus::Received,
        "invoiced" => PoStatus::Invoiced,
        "closed" => PoStatus::Closed,
        "cancelled" | "canceled" => PoStatus::Cancelled,
        _ => PoStatus::Approved,
    }
}

fn humanize_vendor_ack_status(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "expedite_requested" => "Expedite Requested".to_string(),
        "expedited" => "Expedited".to_string(),
        "acknowledged" | "confirmed" => "Vendor Confirmed".to_string(),
        "pending" | "unconfirmed" | "pending_ack" | "pending_acknowledgment" => {
            "Pending Acknowledgment".to_string()
        }
        "backordered" => "Backordered".to_string(),
        "in_transit" => "In Transit".to_string(),
        "at_risk" => "At Risk".to_string(),
        "delayed" => "Delayed".to_string(),
        "partial" | "partially_confirmed" => "Partially Confirmed".to_string(),
        "rejected" | "declined" => "Declined by Vendor".to_string(),
        other => other
            .split(['_', '-'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => {
                        let mut word = first.to_uppercase().to_string();
                        word.push_str(chars.as_str());
                        word
                    }
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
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

    let mut linked_po_item_ids: Vec<String> = Vec::new();
    let mut hydrated_po_id: Option<String> = None;
    let mut explicit_line_meta: BTreeMap<u32, PoLineExtraMeta> = BTreeMap::new();

    let (po, ctx) = if let Some(po_id_raw) = req
        .po_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let rec: PurchaseOrderRecord = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id_raw)?.map(|s| s.data))
            })?
            .filter(|r| r.company == company)
            .ok_or_else(|| DocsError::NotFound(format!("purchase order '{po_id_raw}' not found")))?;

        if !caller.actor.can_access_scope(&company, Some(&rec.plant_id)) {
            return Err(DocsError::Forbidden(
                "purchase order plant is outside caller scope".into(),
            ));
        }

        hydrated_po_id = Some(rec.id.clone());
        let (vendor_party, vendor_rec) = load_vendor_party(
            db,
            &company,
            rec.vendor_id.as_str(),
            req.vendor_name.as_deref(),
        )?;
        let ship_to = load_plant_ship_to(db, &company, &rec.plant_id, &buyer)?;

        let mut lines = Vec::with_capacity(rec.lines.len());
        let mut header_wbs: Option<WbsId> = None;
        for line in &rec.lines {
            linked_po_item_ids.push(line.item_id.as_str().to_string());
            if header_wbs.is_none() && line.wbs_id.is_some() {
                header_wbs = line.wbs_id.clone();
            }
            lines.push(build_hydrated_po_line(line, &rec));
        }

        let landed_total: Decimal = rec.landed_cost_charges.iter().map(|c| c.amount).sum();
        let mut notes = Vec::new();
        if let Some(req_d) = rec.required_date.or(rec.expected_date) {
            notes.push(format!("Required Delivery Date: {req_d}"));
        }
        let ack_label = rec
            .vendor_ack_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(humanize_vendor_ack_status);
        if let Some(conf_d) = rec.vendor_confirmed_date {
            let ack = ack_label
                .as_deref()
                .map(|lbl| format!(" ({lbl})"))
                .unwrap_or_default();
            notes.push(format!("Vendor Confirmed Date: {conf_d}{ack}"));
        } else if let Some(lbl) = ack_label {
            notes.push(format!("Vendor Acknowledgment Status: {lbl}"));
        }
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
        for charge in &rec.landed_cost_charges {
            notes.push(format!(
                "Landed Cost ({}): {} — {} {}",
                charge.charge_type,
                charge.description,
                charge.amount.round_dp(2),
                charge.currency
            ));
        }
        notes.extend(req.notes.iter().cloned());

        let payment_terms = req.payment_terms.clone().unwrap_or_else(|| {
            let days = vendor_rec.as_ref().map(|v| v.payment_terms_days).unwrap_or(30);
            if days == 0 {
                "Due Upon Receipt".to_string()
            } else {
                format!("Net {days}")
            }
        });
        let delivery_terms = normalize_incoterms_2020(
            req.delivery_terms
                .as_deref()
                .unwrap_or("DAP (Delivered at Place)"),
        );
        let (recorded_creator, recorded_approver, recorded_approved_at) =
            resolve_po_audit_signers(caller, db, &company, &rec.id, rec.status);
        buyer.attention =
            resolve_buyer_attention_from_signer(recorded_creator.as_deref(), &branding);

        let proc_po = PurchaseOrder {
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

        let ctx = req.context.unwrap_or(PurchaseOrderDocContext {
            buyer,
            vendor: vendor_party,
            ship_to,
            wbs_id: header_wbs,
            payment_terms,
            delivery_terms,
            shipping_method: req.shipping_method.or(rec.carrier),
            freight_amount: req.freight_amount.unwrap_or(landed_total),
            tax_amount: req.tax_amount.unwrap_or(Decimal::ZERO),
            notes,
            qr_uri_override: None,
            page_size_a4: req.page_size_a4,
        });
        (proc_po, ctx)
    } else if let Some(proc_po) = req.purchase_order {
        let ctx = match req.context {
            Some(c) => c,
            None => {
                let (vendor_party, vendor_rec) = load_vendor_party(
                    db,
                    &company,
                    proc_po.vendor_id.as_str(),
                    req.vendor_name.as_deref(),
                )?;
                let ship_to = load_plant_ship_to(db, &company, &proc_po.plant, &buyer)?;
                let payment_terms = req.payment_terms.unwrap_or_else(|| {
                    let days = vendor_rec.as_ref().map(|v| v.payment_terms_days).unwrap_or(30);
                    format!("Net {days}")
                });
                buyer.attention = resolve_buyer_attention_from_signer(
                    resolve_actor_id_label_opt(caller, &proc_po.created_by).as_deref(),
                    &branding,
                );
                PurchaseOrderDocContext {
                    buyer,
                    vendor: vendor_party,
                    ship_to,
                    wbs_id: None,
                    payment_terms,
                    delivery_terms: normalize_incoterms_2020(
                        req.delivery_terms
                            .as_deref()
                            .unwrap_or("DAP (Delivered at Place)"),
                    ),
                    shipping_method: req.shipping_method,
                    freight_amount: req.freight_amount.unwrap_or(Decimal::ZERO),
                    tax_amount: req.tax_amount.unwrap_or(Decimal::ZERO),
                    notes: req.notes,
                    qr_uri_override: None,
                    page_size_a4: req.page_size_a4,
                }
            }
        };
        (proc_po, ctx)
    } else {
        let po_num = req
            .po_number
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DocsError::Validation(
                    "provide po_id, purchase_order, or po_number with vendor_id and lines".into(),
                )
            })?
            .to_string();
        let vendor_id_str = req
            .vendor_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                req.vendor_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| DocsError::Validation("vendor_id or vendor_name is required".into()))?;
        if req.lines.is_empty() {
            return Err(DocsError::Validation(
                "purchase order must include at least one line item".into(),
            ));
        }

        let plant_id = PlantId::new(
            req.plant_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("US-01"),
        );
        let ccy = match req
            .currency
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(c) => Currency::from_str(c)?,
            None => functional_ccy,
        };
        let order_date = parse_opt_naive_date(req.order_date.as_deref(), "order_date")?
            .unwrap_or_else(|| Utc::now().date_naive());
        let header_req_date = parse_opt_naive_date(req.required_date.as_deref(), "required_date")?;
        let header_conf_date = parse_opt_naive_date(
            req.vendor_confirmed_date.as_deref(),
            "vendor_confirmed_date",
        )?;

        let (vendor_party, vendor_rec) =
            load_vendor_party(db, &company, vendor_id_str, req.vendor_name.as_deref())?;
        let ship_to = load_plant_ship_to(db, &company, &plant_id, &buyer)?;

        let mut lines = Vec::with_capacity(req.lines.len());
        let mut header_wbs: Option<WbsId> = None;
        for (idx, inp) in req.lines.iter().enumerate() {
            let line_no = inp.line_no.unwrap_or((idx + 1) as u32);
            let unit = match inp.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(u) => Unit::from_str(u)?,
                None => Unit::Ea,
            };
            let req_d =
                parse_opt_naive_date(inp.required_date.as_deref(), "line.required_date")?
                    .or(header_req_date);
            let conf_d = parse_opt_naive_date(
                inp.vendor_confirmed_date.as_deref(),
                "line.vendor_confirmed_date",
            )?;
            let wbs = inp
                .wbs_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(WbsId::new);
            if header_wbs.is_none() && wbs.is_some() {
                header_wbs = wbs.clone();
            }
            let desc = enrich_po_line_description(
                inp.description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(inp.part_id.trim()),
                inp.item_category.as_deref().unwrap_or("stock"),
                inp.cost_center.as_deref(),
                inp.expense_account.as_deref(),
                inp.work_order_id.as_deref(),
                conf_d,
                inp.require_mtr_cert,
            );
            if inp.revision.is_some() || inp.vendor_part_number.is_some() {
                explicit_line_meta.insert(
                    line_no,
                    PoLineExtraMeta {
                        revision: inp.revision.clone(),
                        vendor_part_number: inp.vendor_part_number.clone(),
                    },
                );
            }
            lines.push(PoLine {
                line_no,
                part_id: PartId::new(inp.part_id.trim()),
                description: desc,
                ordered_qty: inp.ordered_qty,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit,
                unit_price: inp.unit_price,
                weight_kg_per_unit: None,
                wbs_id: wbs,
                expected_delivery: req_d,
            });
        }

        let mut notes = Vec::new();
        if let Some(d) = header_req_date {
            notes.push(format!("Required Delivery Date: {d}"));
        }
        if let Some(d) = header_conf_date {
            notes.push(format!("Vendor Confirmed Date: {d}"));
        }
        if let Some(ref wo) = req.parent_wo_id
            && !wo.trim().is_empty()
        {
            notes.push(format!("Linked Work Order: {}", wo.trim()));
        }
        if req.is_subcontract {
            notes.push(
                "Subcontract / Outside Processing Order: include process certification & lot traceability on return shipment."
                    .to_string(),
            );
        }
        notes.extend(req.notes.iter().cloned());

        let payment_terms = req.payment_terms.unwrap_or_else(|| {
            let days = vendor_rec.as_ref().map(|v| v.payment_terms_days).unwrap_or(30);
            format!("Net {days}")
        });
        let status = parse_po_status_str(req.status.as_deref());

        buyer.attention = resolve_buyer_attention_from_signer(None, &branding);
        let proc_po = PurchaseOrder {
            id: po_num,
            company: company.clone(),
            plant: plant_id,
            vendor_id: VendorId::new(vendor_id_str),
            currency: ccy,
            functional_currency: functional_ccy,
            fx_rate_to_functional: Decimal::ONE,
            status,
            rfq_id: None,
            created_by: String::new(),
            approved_by: None,
            created_at: naive_date_to_utc(order_date),
            approved_at: None,
            lines,
            receipts: Vec::new(),
            cancel_reason: None,
        };
        let ctx = req.context.unwrap_or(PurchaseOrderDocContext {
            buyer,
            vendor: vendor_party,
            ship_to,
            wbs_id: header_wbs,
            payment_terms,
            delivery_terms: normalize_incoterms_2020(
                req.delivery_terms
                    .as_deref()
                    .unwrap_or("DAP (Delivered at Place)"),
            ),
            shipping_method: req.shipping_method,
            freight_amount: req.freight_amount.unwrap_or(Decimal::ZERO),
            tax_amount: req.tax_amount.unwrap_or(Decimal::ZERO),
            notes,
            qr_uri_override: None,
            page_size_a4: req.page_size_a4,
        });
        (proc_po, ctx)
    };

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
    let mut line_meta: BTreeMap<u32, PoLineExtraMeta> = explicit_line_meta;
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

fn format_so_credit_status(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let formatted = match trimmed
        .to_ascii_lowercase()
        .replace(['-', ' '], "_")
        .as_str()
    {
        "ok" | "approved" | "cleared" | "pass" | "passed" | "good" => "Approved".to_string(),
        "released" | "credit_released" => "Released".to_string(),
        "hold" | "credit_hold" | "on_hold" | "on_credit_hold" | "blocked" | "credit_blocked"
        | "credit_exceeded" | "exceeded" => "Pending Account Review".to_string(),
        "pending" | "pending_review" | "review" | "credit_review" | "under_review" => {
            "Pending Review".to_string()
        }
        _ => {
            if trimmed.contains('_') || trimmed == trimmed.to_ascii_lowercase() {
                trimmed
                    .split(['_', ' '])
                    .filter(|w| !w.is_empty())
                    .map(|w| {
                        let mut chars = w.chars();
                        match chars.next() {
                            Some(first) => {
                                format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                            }
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                trimmed.to_string()
            }
        }
    };
    Some(formatted)
}

fn resolve_so_authorized_signer(
    caller: DocsCaller<'_>,
    db: &TenantDb,
    company: &CompanyCode,
    so: &SalesOrderRecord,
) -> Option<String> {
    if so.status == MasterSalesOrderStatus::Draft {
        return None;
    }

    let mut so_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_id: Some(so.id.clone()),
            ..Default::default()
        })
        .unwrap_or_default();
    so_events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));

    let mut confirmed_by: Option<String> = None;
    let mut created_by: Option<String> = None;
    for ev in &so_events {
        match ev.event_type.as_str() {
            "so.confirmed" => {
                let raw = ev
                    .payload
                    .get("confirmed_by")
                    .or_else(|| ev.payload.get("actor"))
                    .and_then(Value::as_str)
                    .unwrap_or(&ev.actor_id);
                if let Some(name) = resolve_actor_id_label_opt(caller, raw) {
                    confirmed_by = Some(name);
                }
            }
            "so.created" if created_by.is_none() => {
                let raw = ev
                    .payload
                    .get("created_by")
                    .or_else(|| ev.payload.get("actor"))
                    .and_then(Value::as_str)
                    .unwrap_or(&ev.actor_id);
                created_by = resolve_actor_id_label_opt(caller, raw);
            }
            _ => {}
        }
    }

    let mut account_owner: Option<String> = None;
    if confirmed_by.is_none()
        && let Ok(mut owner_events) = db.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("crm_customer_owner".to_string()),
            aggregate_id: Some(so.customer_id.as_str().to_string()),
            event_type: Some("crm.customer_owner_assigned".to_string()),
            ..Default::default()
        })
    {
        owner_events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
        for ev in owner_events {
            let from_uid = ev
                .payload
                .get("owner_user_id")
                .and_then(Value::as_str)
                .and_then(|id| resolve_actor_id_label_opt(caller, id));
            let from_name = ev
                .payload
                .get("owner_display_name")
                .and_then(Value::as_str)
                .and_then(|n| resolve_actor_id_label_opt(caller, n));
            if let Some(resolved) = from_uid.or(from_name) {
                account_owner = Some(resolved);
            }
        }
    }

    confirmed_by.or(account_owner).or(created_by)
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

    let customer_opt = load_customer(so.customer_id.as_str())?;
    let bill_to_partner = so
        .partners
        .as_ref()
        .and_then(|p| p.bill_to_customer_id.as_deref())
        .map(&load_customer)
        .transpose()?
        .flatten();
    let payer_partner = so
        .partners
        .as_ref()
        .and_then(|p| p.payer_customer_id.as_deref())
        .map(&load_customer)
        .transpose()?
        .flatten();
    let ship_to_partner = so
        .partners
        .as_ref()
        .and_then(|p| p.ship_to_customer_id.as_deref())
        .map(&load_customer)
        .transpose()?
        .flatten();

    let customer_name = customer_opt
        .as_ref()
        .map(|c| c.name.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| so.customer_id.as_str().to_string());

    let bill_to_name = so
        .partners
        .as_ref()
        .and_then(|p| p.bill_to_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            bill_to_partner
                .as_ref()
                .map(|c| c.name.trim())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| customer_name.clone());
    let ship_to_name = so
        .partners
        .as_ref()
        .and_then(|p| p.ship_to_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            ship_to_partner
                .as_ref()
                .map(|c| c.name.trim())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| customer_name.clone());

    let bill_addr = so
        .bill_to
        .as_ref()
        .or_else(|| {
            bill_to_partner
                .as_ref()
                .and_then(|c| c.billing_address.as_ref())
        })
        .or_else(|| {
            payer_partner
                .as_ref()
                .and_then(|c| c.billing_address.as_ref())
        })
        .or_else(|| {
            customer_opt
                .as_ref()
                .and_then(|c| c.billing_address.as_ref())
        });
    let ship_addr = so
        .ship_to
        .as_ref()
        .or_else(|| {
            ship_to_partner
                .as_ref()
                .and_then(|c| c.shipping_address.as_ref())
        })
        .or_else(|| {
            customer_opt
                .as_ref()
                .and_then(|c| c.shipping_address.as_ref())
        });

    let is_postal_populated = |addr: Option<&PostalAddress>| -> bool {
        addr.is_some_and(|a| {
            !a.street.trim().is_empty()
                || !a.city.trim().is_empty()
                || !a.postal_code.trim().is_empty()
        })
    };
    let has_bill_to = is_postal_populated(bill_addr);
    let has_ship_to = is_postal_populated(ship_addr);

    let bill_to = party_from_postal_address(
        bill_to_name,
        None,
        bill_addr,
        customer_opt.as_ref().and_then(|c| c.email.clone()),
        customer_opt.as_ref().and_then(|c| c.phone.clone()),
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
            .or_else(|| customer_opt.as_ref().and_then(|c| c.phone.clone())),
        None,
    );

    let diagnostics = evaluate_sales_order_diagnostics(db, company.as_str(), &so)
        .map_err(|e| DocsError::Validation(e.to_string()))?;

    let credit_released = so
        .credit_status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|s| matches!(s.as_str(), "released" | "credit_released"));
    let has_credit_blocker = (!credit_released && diagnostics.customer.credit_hold)
        || diagnostics.blockers.iter().any(|b| {
            b.severity.eq_ignore_ascii_case("error")
                && matches!(
                    b.code.as_str(),
                    "CREDIT_BLOCKED" | "CUSTOMER_CREDIT_HOLD" | "CREDIT_LIMIT_EXCEEDED"
                )
        });
    let credit_status = if has_credit_blocker {
        Some("Pending Account Review".to_string())
    } else {
        so.credit_status
            .as_deref()
            .and_then(format_so_credit_status)
            .or_else(|| Some("Approved".to_string()))
    };
    let has_credit_hold_status = credit_status.as_deref().is_some_and(|s| {
        let low = s.trim().to_ascii_lowercase();
        low.contains("hold")
            || low.contains("block")
            || low.contains("pending")
            || low.contains("review")
            || low.contains("exceed")
    });
    let delivery_block = so
        .delivery_block
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| diagnostics.customer.delivery_block.clone());
    let billing_block = so
        .billing_block
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| diagnostics.customer.billing_block.clone());

    let has_error_blocker = diagnostics.error_count > 0
        || diagnostics
            .blockers
            .iter()
            .any(|b| b.severity.eq_ignore_ascii_case("error"));
    let has_holds = has_credit_blocker
        || has_credit_hold_status
        || delivery_block.is_some()
        || billing_block.is_some();
    let has_missing_address = !has_ship_to || !has_bill_to;
    let has_any_blocker = has_error_blocker || has_holds || has_missing_address;

    let is_cancelled = so.status == MasterSalesOrderStatus::Cancelled;
    let is_draft = so.status == MasterSalesOrderStatus::Draft;
    let suppress_promised_dates = is_cancelled || is_draft || has_any_blocker;

    let mut lines = Vec::with_capacity(so.lines.len());
    for line in &so.lines {
        let item_opt = db
            .with_reader(|conn| {
                Ok(MasterStore::get::<ItemRecord>(conn, line.item_id.as_str())?
                    .filter(|s| s.data.company == company)
                    .map(|s| s.data))
            })
            .ok()
            .flatten();
        let revision =
            resolve_item_revision_fallback(db, &company, line.item_id.as_str(), item_opt.as_ref());
        let description = if !line.description.trim().is_empty() {
            line.description.trim().to_string()
        } else {
            item_opt
                .as_ref()
                .map(|i| i.name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| line.item_id.as_str().to_string())
        };
        lines.push(SalesOrderAckLine {
            line_no: line.line_no,
            part_id: line
                .configured_sku
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| line.item_id.as_str().to_string()),
            revision,
            description,
            qty: line.qty_ordered,
            unit: line.unit.code().to_string(),
            unit_price: line.unit_price,
            promised_date: if suppress_promised_dates {
                None
            } else {
                line.requested_date.or(so.requested_date)
            },
        });
    }

    let terms_days = if so.payment_terms_days > 0 {
        so.payment_terms_days
    } else {
        customer_opt
            .as_ref()
            .map(|c| c.payment_terms_days)
            .unwrap_or(30)
    };
    let payment_terms = if terms_days == 0 {
        "Due on Receipt".to_string()
    } else {
        format!("Net {terms_days}")
    };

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
        let plant_street = match plant.address.street2.as_deref().map(str::trim) {
            Some(s2) if !s2.is_empty() && !plant.address.street.trim().is_empty() => {
                format!("{}, {s2}", plant.address.street.trim())
            }
            Some(s2) if !s2.is_empty() => s2.to_string(),
            _ => plant.address.street,
        };
        branding.street = plant_street;
        branding.city = plant.address.city;
        branding.state = plant.address.state;
        branding.postal_code = plant.address.postal_code;
        if !plant.address.country_iso2.trim().is_empty() {
            branding.country_iso2 = plant.address.country_iso2;
        } else if !plant.country_iso2.trim().is_empty() {
            branding.country_iso2 = plant.country_iso2;
        }
    }

    let ack_status = if is_cancelled {
        "cancelled".to_string()
    } else if has_holds || has_missing_address {
        "draft_pending_holds_address".to_string()
    } else if has_error_blocker {
        "draft_pending_review".to_string()
    } else if is_draft {
        "draft_pending_confirmation".to_string()
    } else {
        so.status.as_str().to_string()
    };

    let mut notes: Vec<String> = Vec::new();
    if !is_cancelled && (is_draft || has_any_blocker) {
        let mut pending_actions: Vec<&str> = Vec::new();
        if !has_ship_to || diagnostics.blockers.iter().any(|b| b.code == "MISSING_SHIP_TO") {
            pending_actions.push("confirm shipping address");
        }
        if !has_bill_to || diagnostics.blockers.iter().any(|b| b.code == "MISSING_BILL_TO") {
            pending_actions.push("confirm billing address");
        }
        if has_credit_blocker || has_credit_hold_status {
            pending_actions.push("complete credit review");
        }
        if diagnostics
            .blockers
            .iter()
            .any(|b| b.code == "MISSING_TAX_EXEMPTION_CERT")
        {
            pending_actions.push("verify tax exemption certificate");
        }
        if delivery_block.is_some() {
            pending_actions.push("release delivery hold");
        }
        if billing_block.is_some() {
            pending_actions.push("clear billing hold");
        }
        let has_other_blocker = diagnostics.blockers.iter().any(|b| {
            b.severity.eq_ignore_ascii_case("error")
                && !matches!(
                    b.code.as_str(),
                    "MISSING_SHIP_TO"
                        | "MISSING_BILL_TO"
                        | "CREDIT_BLOCKED"
                        | "CUSTOMER_CREDIT_HOLD"
                        | "CREDIT_LIMIT_EXCEEDED"
                        | "MISSING_TAX_EXEMPTION_CERT"
                        | "ORDER_DELIVERY_BLOCK"
                        | "CUSTOMER_DELIVERY_BLOCK"
                        | "ORDER_BILLING_BLOCK"
                        | "CUSTOMER_BILLING_BLOCK"
                )
        });
        if has_other_blocker {
            pending_actions.push("complete order schedule and technical review");
        }
        if pending_actions.is_empty() {
            pending_actions.push("complete final order confirmation");
        }
        notes.push(format!(
            "Action required before shipment: {}.",
            pending_actions.join(" / ")
        ));
    }

    let authorized_by = if is_cancelled || is_draft || has_any_blocker {
        None
    } else {
        resolve_so_authorized_signer(caller, db, &company, &so)
    };

    let doc = SalesOrderAckDoc {
        order_id: so.id.clone(),
        branding,
        order_date: so.order_date,
        customer_po: so.customer_po.clone(),
        requested_ship_date: so.requested_date,
        promised_ship_date: if suppress_promised_dates {
            None
        } else {
            so.requested_date
        },
        currency: so.currency,
        status: ack_status,
        payment_terms,
        bill_to,
        ship_to,
        lines,
        tax_amount: Decimal::ZERO,
        freight_amount: Decimal::ZERO,
        credit_status,
        delivery_block,
        billing_block,
        notes,
        authorized_by,
        page_size_a4: false,
    };

    Ok(doc)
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
    use bomcad_erp_core::{Actor, Role};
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

    #[test]
    fn hold_free_approved_credit_draft_ack_marks_pending_confirmation() {
        let (db, actor) = seed_ack_fixture(json!({
            "id": "SO-DRAFT-CLEAN",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-ACK",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": MasterSalesOrderStatus::Draft,
            "lines": [{
                "line_no": 1,
                "item_id": "SVC-CAL-01",
                "description": "Hydraulic Bench Calibration",
                "qty_ordered": "2",
                "unit": Unit::Ea,
                "unit_price": "250.00"
            }]
        }));
        let lookup = |_: &str| -> Option<(String, String)> { None };
        let caller = DocsCaller {
            actor: &actor,
            display_name: "Shari Sales",
            email: "shari@mhc.example",
            resolve_user: &lookup,
        };
        let query = HydratedPdfQuery {
            company: Some("US01".to_string()),
            ..Default::default()
        };

        let doc = build_sales_order_ack_doc(&db, caller, "SO-DRAFT-CLEAN", &query)
            .expect("build ack doc");
        assert_eq!(doc.status, "draft_pending_confirmation");
        assert_eq!(doc.credit_status.as_deref(), Some("Approved"));
        assert!(doc.delivery_block.is_none());
        assert!(doc.billing_block.is_none());
        assert!(doc.promised_ship_date.is_none());
        assert!(doc.authorized_by.is_none());
        assert!(
            doc.notes
                .iter()
                .any(|n| n.contains("complete final order confirmation")),
            "{:?}",
            doc.notes
        );

        let pdf = render_sales_order_acknowledgement(&db, caller, "SO-DRAFT-CLEAN", &query)
            .expect("render ack pdf");
        assert!(pdf.bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn held_or_confirmed_sales_order_ack_preserves_distinct_status() {
        let (db, actor) = seed_ack_fixture(json!({
            "id": "SO-HELD-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-ACK",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": MasterSalesOrderStatus::Draft,
            "delivery_block": "credit_review",
            "lines": [{
                "line_no": 1,
                "item_id": "SVC-CAL-01",
                "description": "Hydraulic Bench Calibration",
                "qty_ordered": "2",
                "unit": Unit::Ea,
                "unit_price": "250.00"
            }]
        }));
        let confirmed: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-CONFIRMED-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-ACK",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": MasterSalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "SVC-CAL-01",
                "description": "Hydraulic Bench Calibration",
                "qty_ordered": "2",
                "unit": Unit::Ea,
                "unit_price": "250.00"
            }]
        }))
        .expect("confirmed so");
        db.with_writer_tx(|tx| MasterStore::create(tx, &confirmed))
            .expect("seed confirmed");

        let lookup = |_: &str| -> Option<(String, String)> { None };
        let caller = DocsCaller {
            actor: &actor,
            display_name: "Shari Sales",
            email: "shari@mhc.example",
            resolve_user: &lookup,
        };
        let query = HydratedPdfQuery {
            company: Some("US01".to_string()),
            ..Default::default()
        };

        let held_doc = build_sales_order_ack_doc(&db, caller, "SO-HELD-1", &query)
            .expect("build held ack doc");
        assert_eq!(held_doc.status, "draft_pending_holds_address");

        let conf_doc = build_sales_order_ack_doc(&db, caller, "SO-CONFIRMED-1", &query)
            .expect("build confirmed ack doc");
        assert_eq!(conf_doc.status, "confirmed");
        assert_eq!(
            conf_doc.promised_ship_date,
            NaiveDate::from_ymd_opt(2026, 6, 25)
        );
    }

    #[test]
    fn unconfirmed_po_line_promise_date_omits_confirmed_tag() {
        let po: PurchaseOrderRecord = serde_json::from_value(json!({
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

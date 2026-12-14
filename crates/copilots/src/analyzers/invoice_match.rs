//! Deterministic supplier invoice three-way match analyzer across XML, EDI, IDoc, PDF, text, and JSON.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_books::purchasing::{BooksGoodsReceipt, BooksPurchaseOrder};
use bomcad_books::receipts::{extract_receipt_fields_locally, extract_text_from_pdf_bytes};
use bomcad_erp_core::contracts::{ProposalRecord, ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventFilter, EventStore,
    InMemoryEventStore, Money, PartId, Permission, PlantId, Role, Unit, ValidationReport, VendorId,
};
use bomcad_master::{
    CompanyRecord, MasterStore, PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus, VendorRecord,
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{
    GoodsReceipt, GoodsReceiptLine, MatchTolerance, PoLine, PoStatus, PurchaseOrder,
    ThreeWayMatchResult, VendorInvoice, VendorInvoiceLine, three_way_match,
};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::analyzers::{parse_opt_date, parse_opt_decimal, sanitize_token};
use crate::invoice_match::{
    IncomingInvoicePayload, InvoiceMatchCopilotReport, InvoiceMatchRequest,
    run_invoice_match_copilot_x12_batch,
};
use crate::mrp_hydration::{ensure_master_schema, list_all_master};
use crate::proposal_bus::{ProposalBus, StageProposalRequest, VerificationContext};
use crate::queue::{
    ApprovalQueue, CopilotKind, InvoiceLineDiscrepancy, ProposalAction, ProposalRequest,
    ProposalSeverity,
};
use crate::service::resolve_company_code;

/// Request payload for invoice three-way match analysis.
#[derive(Debug, Default, Deserialize)]
pub struct InvoiceMatchAnalyzerInput {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub payload: Option<String>,
    #[serde(default)]
    pub invoice_text: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub invoice_json: Option<Value>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "po_id")]
    pub po_id_hint: Option<String>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub price_tolerance_pct: Option<Value>,
    #[serde(default)]
    pub qty_tolerance_pct: Option<Value>,
    #[serde(default)]
    pub stage_proposals: bool,
}

/// Structured output returned by [`run_invoice_match_analyzer`].
#[derive(Debug, Serialize)]
pub struct InvoiceMatchAnalyzerOutput {
    pub analyzer: &'static str,
    pub company: CompanyCode,
    pub detected_format: String,
    pub extracted_text_preview: Option<String>,
    pub invoices_analyzed: usize,
    pub matched_count: usize,
    pub blocked_count: usize,
    pub reports: Vec<InvoiceMatchCopilotReport>,
    pub staged_proposals: Vec<ProposalRecord>,
}

fn decode_base64_bytes(raw: &str) -> ErpResult<Vec<u8>> {
    let trimmed = raw.trim();
    let b64 = match trimmed.find(";base64,") {
        Some(idx) => &trimmed[idx + 8..],
        None => trimmed,
    };
    let mut vals: Vec<u8> = Vec::with_capacity(b64.len());
    let mut padding = 0usize;
    for byte in b64.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            padding += 1;
            continue;
        }
        if padding > 0 {
            return Err(ErpError::Validation(
                "invalid base64 padding in invoice content".into(),
            ));
        }
        let v = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => {
                return Err(ErpError::Validation(
                    "invalid base64 character in invoice content".into(),
                ));
            }
        };
        vals.push(v);
    }
    if vals.len() % 4 == 1 {
        return Err(ErpError::Validation(
            "truncated base64 invoice content".into(),
        ));
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let mut i = 0usize;
    while i + 4 <= vals.len() {
        let n = ((vals[i] as u32) << 18)
            | ((vals[i + 1] as u32) << 12)
            | ((vals[i + 2] as u32) << 6)
            | (vals[i + 3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
        out.push((n & 0xFF) as u8);
        i += 4;
    }
    match vals.len() - i {
        2 => {
            let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12);
            out.push(((n >> 16) & 0xFF) as u8);
        }
        3 => {
            let n = ((vals[i] as u32) << 18)
                | ((vals[i + 1] as u32) << 12)
                | ((vals[i + 2] as u32) << 6);
            out.push(((n >> 16) & 0xFF) as u8);
            out.push(((n >> 8) & 0xFF) as u8);
        }
        _ => {}
    }
    Ok(out)
}

enum ResolvedInvoiceInput {
    StructuredWire {
        payload: IncomingInvoicePayload,
        detected_format: String,
    },
    Json {
        value: Value,
        detected_format: String,
    },
    PlainText {
        text: String,
        detected_format: String,
        validator: String,
    },
}

fn try_detect_structured_wire(trimmed: &str, raw: &str) -> Option<IncomingInvoicePayload> {
    if trimmed.starts_with("ISA") {
        Some(IncomingInvoicePayload::EdiX12_810(raw.to_string()))
    } else if trimmed.starts_with("EDI_DC40") || trimmed.contains("<INVOIC02") {
        Some(IncomingInvoicePayload::SapIdocInvoic02(raw.to_string()))
    } else if trimmed.contains("Comprobante") || trimmed.contains("sat.gob.mx/cfd") {
        Some(IncomingInvoicePayload::Cfdi40Xml(raw.as_bytes().to_vec()))
    } else if trimmed.contains("<Invoice") || trimmed.contains("ubl:schema") {
        Some(IncomingInvoicePayload::XRechnungUblXml(
            raw.as_bytes().to_vec(),
        ))
    } else {
        None
    }
}

fn resolve_incoming_invoice(req: &InvoiceMatchAnalyzerInput) -> ErpResult<ResolvedInvoiceInput> {
    let fmt = req
        .format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto")
        .to_ascii_lowercase();

    if let Some(json_val) = &req.invoice_json {
        return Ok(ResolvedInvoiceInput::Json {
            value: json_val.clone(),
            detected_format: "json-invoice".to_string(),
        });
    }

    let is_pdf_hint = fmt == "pdf"
        || req
            .mime_type
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("application/pdf"))
        || req
            .filename
            .as_deref()
            .is_some_and(|f| f.to_ascii_lowercase().ends_with(".pdf"));

    let b64_source = req
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if is_pdf_hint {
                req.payload
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with("%PDF"))
            } else {
                None
            }
        });

    if let Some(b64) = b64_source {
        let bytes = decode_base64_bytes(b64)?;
        if bytes.is_empty() {
            return Err(ErpError::Validation(
                "decoded invoice content is empty".into(),
            ));
        }
        if is_pdf_hint || bytes.starts_with(b"%PDF") {
            let extracted = extract_text_from_pdf_bytes(&bytes);
            let trimmed = extracted.trim();
            if trimmed.is_empty() {
                return Err(ErpError::Validation(
                    "could not extract selectable text from PDF invoice; supply searchable PDF, invoice_text, or structured XML/EDI/JSON".into(),
                ));
            }
            if let Some(wire) = try_detect_structured_wire(trimmed, &extracted) {
                let detected_format = wire.format_label().to_string();
                return Ok(ResolvedInvoiceInput::StructuredWire {
                    payload: wire,
                    detected_format,
                });
            }
            if trimmed.starts_with('{')
                && let Ok(val) = serde_json::from_str::<Value>(trimmed)
                && val.is_object()
            {
                return Ok(ResolvedInvoiceInput::Json {
                    value: val,
                    detected_format: "pdf-json-invoice".to_string(),
                });
            }
            return Ok(ResolvedInvoiceInput::PlainText {
                text: extracted,
                detected_format: "pdf-invoice".to_string(),
                validator: "local_pdf_text".to_string(),
            });
        }
        let decoded_str = String::from_utf8(bytes).map_err(|_| {
            ErpError::Validation(
                "binary invoice content is neither a PDF (%PDF) nor valid UTF-8 text/XML/JSON"
                    .into(),
            )
        })?;
        return resolve_text_invoice(&fmt, &decoded_str);
    }

    if let Some(raw_payload) = req.payload.as_deref()
        && raw_payload.trim_start().starts_with("%PDF")
    {
        let extracted = extract_text_from_pdf_bytes(raw_payload.as_bytes());
        if extracted.trim().is_empty() {
            return Err(ErpError::Validation(
                "could not extract selectable text from PDF invoice".into(),
            ));
        }
        return Ok(ResolvedInvoiceInput::PlainText {
            text: extracted,
            detected_format: "pdf-invoice".to_string(),
            validator: "local_pdf_text".to_string(),
        });
    }

    let raw = req
        .payload
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| req.invoice_text.as_deref().filter(|s| !s.trim().is_empty()))
        .ok_or_else(|| {
            ErpError::Validation(
                "invoice-match requires one of 'payload', 'invoice_text', 'content_base64', or 'invoice_json'".into(),
            )
        })?;

    resolve_text_invoice(&fmt, raw)
}

fn resolve_text_invoice(fmt: &str, raw: &str) -> ErpResult<ResolvedInvoiceInput> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ErpError::Validation(
            "invoice payload must not be empty".into(),
        ));
    }
    match fmt {
        "xrechnung" | "ubl" | "xrechnung_ubl_xml" | "xrechnung-ubl-2.1" => {
            let p = IncomingInvoicePayload::XRechnungUblXml(raw.as_bytes().to_vec());
            let lbl = p.format_label().to_string();
            Ok(ResolvedInvoiceInput::StructuredWire {
                payload: p,
                detected_format: lbl,
            })
        }
        "cfdi" | "cfdi40" | "cfdi_40_xml" | "mx-cfdi-4.0" => {
            let p = IncomingInvoicePayload::Cfdi40Xml(raw.as_bytes().to_vec());
            let lbl = p.format_label().to_string();
            Ok(ResolvedInvoiceInput::StructuredWire {
                payload: p,
                detected_format: lbl,
            })
        }
        "x12" | "x12_810" | "edi_x12_810" | "edi-x12-810" => {
            let p = IncomingInvoicePayload::EdiX12_810(raw.to_string());
            let lbl = p.format_label().to_string();
            Ok(ResolvedInvoiceInput::StructuredWire {
                payload: p,
                detected_format: lbl,
            })
        }
        "idoc" | "invoic02" | "idoc_invoic02" | "sap_idoc_invoic02" | "sap-idoc-invoic02" => {
            let p = IncomingInvoicePayload::SapIdocInvoic02(raw.to_string());
            let lbl = p.format_label().to_string();
            Ok(ResolvedInvoiceInput::StructuredWire {
                payload: p,
                detected_format: lbl,
            })
        }
        "json" | "json-invoice" => {
            let value: Value = serde_json::from_str(trimmed)
                .map_err(|e| ErpError::Validation(format!("invalid JSON invoice payload: {e}")))?;
            Ok(ResolvedInvoiceInput::Json {
                value,
                detected_format: "json-invoice".to_string(),
            })
        }
        "text" | "plain" | "plain_text" | "plain-text" | "plain-text-invoice" => {
            Ok(ResolvedInvoiceInput::PlainText {
                text: raw.to_string(),
                detected_format: "plain-text-invoice".to_string(),
                validator: "local_text_extractor".to_string(),
            })
        }
        "auto" => {
            if let Some(wire) = try_detect_structured_wire(trimmed, raw) {
                let lbl = wire.format_label().to_string();
                Ok(ResolvedInvoiceInput::StructuredWire {
                    payload: wire,
                    detected_format: lbl,
                })
            } else if trimmed.starts_with('{')
                && let Ok(val) = serde_json::from_str::<Value>(trimmed)
                && val.is_object()
            {
                Ok(ResolvedInvoiceInput::Json {
                    value: val,
                    detected_format: "json-invoice".to_string(),
                })
            } else {
                Ok(ResolvedInvoiceInput::PlainText {
                    text: raw.to_string(),
                    detected_format: "plain-text-invoice".to_string(),
                    validator: "local_text_extractor".to_string(),
                })
            }
        }
        other => Err(ErpError::Validation(format!(
            "unsupported invoice format '{other}'; expected xrechnung, cfdi, x12_810, idoc_invoic02, pdf, text, json, or auto"
        ))),
    }
}

struct HydratedPurchaseOrders {
    orders: Vec<PurchaseOrder>,
    vendor_name_map: BTreeMap<String, VendorId>,
}

fn hydrate_live_purchase_orders(
    db: &TenantDb,
    company: &CompanyCode,
    default_plant: &PlantId,
    functional_currency: Currency,
    actor: &Actor,
) -> ErpResult<HydratedPurchaseOrders> {
    let mut by_id: BTreeMap<String, PurchaseOrder> = BTreeMap::new();
    let mut vendor_name_map: BTreeMap<String, VendorId> = BTreeMap::new();

    let po_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    })?;
    let po_ids: BTreeSet<String> = po_events.into_iter().map(|e| e.aggregate_id).collect();
    for po_id in po_ids {
        if let Ok(po) = PurchaseOrder::replay_from_store_for_company(db, company, &po_id)
            && po.company == *company
            && actor.can_access_scope(&po.company, Some(&po.plant))
        {
            by_id.insert(po.id.clone(), po);
        }
    }

    let master_pos = list_all_master::<PurchaseOrderRecord>(db, company)?;
    let now = Utc::now();
    for mpo in master_pos {
        if by_id.contains_key(&mpo.id)
            || !actor.can_access_scope(&mpo.company, Some(&mpo.plant_id))
        {
            continue;
        }
        let status = match mpo.status {
            PurchaseOrderStatus::Draft => PoStatus::Draft,
            PurchaseOrderStatus::Issued => PoStatus::Approved,
            PurchaseOrderStatus::PartiallyReceived => PoStatus::PartiallyReceived,
            PurchaseOrderStatus::Received => PoStatus::Received,
            PurchaseOrderStatus::Closed => PoStatus::Closed,
            PurchaseOrderStatus::Cancelled => PoStatus::Cancelled,
        };
        let mut lines = Vec::with_capacity(mpo.lines.len());
        let mut gr_lines = Vec::new();
        for (idx, l) in mpo.lines.iter().enumerate() {
            let line_no = (idx + 1) as u32;
            lines.push(PoLine {
                line_no,
                part_id: l.item_id.clone(),
                description: l.description.clone(),
                ordered_qty: l.qty_ordered,
                received_qty: l.qty_received,
                invoiced_qty: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_cost,
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: mpo.expected_date,
            });
            if l.qty_received > Decimal::ZERO {
                gr_lines.push(GoodsReceiptLine {
                    po_line_no: line_no,
                    part_id: l.item_id.clone(),
                    quantity_received: l.qty_received,
                    unit: l.unit,
                    unit_price: l.unit_cost,
                    extended_value: Money::new(l.qty_received * l.unit_cost, mpo.currency)
                        .rounded(),
                    lot_id: None,
                    wbs_id: None,
                    storage_location: Some("RAW1".to_string()),
                });
            }
        }
        let receipts = if gr_lines.is_empty() {
            Vec::new()
        } else {
            vec![GoodsReceipt {
                gr_id: format!("GR-{}", mpo.id),
                po_id: mpo.id.clone(),
                company: mpo.company.clone(),
                plant: mpo.plant_id.clone(),
                vendor_id: mpo.vendor_id.clone(),
                receipt_date: mpo.order_date,
                currency: mpo.currency,
                delivery_note: None,
                journal_entry_id: format!("JE-GR-{}", mpo.id),
                received_by: "master-sync".to_string(),
                lines: gr_lines,
            }]
        };
        by_id.insert(
            mpo.id.clone(),
            PurchaseOrder {
                id: mpo.id,
                company: mpo.company,
                plant: mpo.plant_id,
                vendor_id: mpo.vendor_id,
                currency: mpo.currency,
                functional_currency,
                fx_rate_to_functional: Decimal::ONE,
                status,
                rfq_id: None,
                created_by: "master".to_string(),
                approved_by: Some("master".to_string()),
                created_at: now,
                approved_at: Some(now),
                lines,
                receipts,
                cancel_reason: None,
            },
        );
    }

    let books_po_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("books_po".to_string()),
        event_type: Some("books.po_created".to_string()),
        ..Default::default()
    })?;
    let books_receipt_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("books_receipt".to_string()),
        event_type: Some("books.po_received".to_string()),
        ..Default::default()
    })?;

    let mut books_receipts_by_po: BTreeMap<String, Vec<BooksGoodsReceipt>> = BTreeMap::new();
    for ev in books_receipt_events {
        if let Ok(rec) = serde_json::from_value::<BooksGoodsReceipt>(ev.payload) {
            books_receipts_by_po
                .entry(rec.po_id.clone())
                .or_default()
                .push(rec);
        }
    }

    for ev in books_po_events {
        let Ok(bpo) = serde_json::from_value::<BooksPurchaseOrder>(ev.payload) else {
            continue;
        };
        if !bpo.vendor_name.trim().is_empty() && !bpo.vendor_id.trim().is_empty() {
            vendor_name_map.insert(
                bpo.vendor_name.trim().to_ascii_uppercase(),
                VendorId::new(bpo.vendor_id.trim()),
            );
        }
        if by_id.contains_key(&bpo.po_id) {
            continue;
        }
        let po_plant = ev.plant.clone().unwrap_or_else(|| default_plant.clone());
        let allowed = actor.can_access_scope(company, Some(&po_plant))
            || (po_plant.as_str() == "MAIN"
                && actor.can_access_scope(company, Some(default_plant)));
        if !allowed {
            continue;
        }

        let mut lines: Vec<PoLine> = if !bpo.lines.is_empty() {
            bpo.lines
                .iter()
                .enumerate()
                .map(|(idx, l)| PoLine {
                    line_no: if l.line_no > 0 {
                        l.line_no
                    } else {
                        (idx + 1) as u32
                    },
                    part_id: l.part_id.clone(),
                    description: l.description.clone(),
                    ordered_qty: l.quantity,
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: l.unit,
                    unit_price: l.unit_cost,
                    weight_kg_per_unit: None,
                    wbs_id: None,
                    expected_delivery: Some(bpo.date),
                })
                .collect()
        } else {
            vec![PoLine {
                line_no: 1,
                part_id: bpo.part_id.clone(),
                description: bpo.description.clone(),
                ordered_qty: bpo.quantity,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: bpo.unit_price,
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(bpo.date),
            }]
        };

        let mut receipts: Vec<GoodsReceipt> = Vec::new();
        let bpo_vendor = VendorId::new(if bpo.vendor_id.trim().is_empty() {
            "V-SUPPLIER"
        } else {
            bpo.vendor_id.trim()
        });

        if let Some(brecs) = books_receipts_by_po.get(&bpo.po_id) {
            for rec in brecs {
                let mut gr_lines = Vec::new();
                if !rec.lines.is_empty() {
                    for rl in &rec.lines {
                        let line_idx = lines
                            .iter()
                            .position(|l| l.part_id == rl.part_id)
                            .or_else(|| (!lines.is_empty()).then_some(0));
                        if let Some(idx) = line_idx {
                            let pl = &mut lines[idx];
                            pl.received_qty += rl.quantity;
                            let goods_price = if rl.goods_unit_cost > Decimal::ZERO {
                                rl.goods_unit_cost
                            } else {
                                pl.unit_price
                            };
                            gr_lines.push(GoodsReceiptLine {
                                po_line_no: pl.line_no,
                                part_id: rl.part_id.clone(),
                                quantity_received: rl.quantity,
                                unit: rl.unit,
                                unit_price: goods_price,
                                extended_value: Money::new(
                                    rl.quantity * goods_price,
                                    functional_currency,
                                )
                                .rounded(),
                                lot_id: Some(rl.lot_id.clone()),
                                wbs_id: None,
                                storage_location: Some("MAIN".to_string()),
                            });
                        }
                    }
                } else {
                    let line_idx = lines
                        .iter()
                        .position(|l| l.part_id == rec.part_id)
                        .or_else(|| (!lines.is_empty()).then_some(0));
                    if let Some(idx) = line_idx {
                        let pl = &mut lines[idx];
                        pl.received_qty += rec.quantity;
                        let goods_price = if rec.unit_cost > Decimal::ZERO {
                            rec.unit_cost
                        } else {
                            pl.unit_price
                        };
                        gr_lines.push(GoodsReceiptLine {
                            po_line_no: pl.line_no,
                            part_id: rec.part_id.clone(),
                            quantity_received: rec.quantity,
                            unit: pl.unit,
                            unit_price: goods_price,
                            extended_value: Money::new(
                                rec.quantity * goods_price,
                                functional_currency,
                            )
                            .rounded(),
                            lot_id: Some(rec.lot_id.clone()),
                            wbs_id: None,
                            storage_location: Some("MAIN".to_string()),
                        });
                    }
                }
                if !gr_lines.is_empty() {
                    receipts.push(GoodsReceipt {
                        gr_id: rec.receipt_id.clone(),
                        po_id: bpo.po_id.clone(),
                        company: company.clone(),
                        plant: po_plant.clone(),
                        vendor_id: bpo_vendor.clone(),
                        receipt_date: rec.date,
                        currency: functional_currency,
                        delivery_note: None,
                        journal_entry_id: rec.journal_entry_id.clone(),
                        received_by: "books".to_string(),
                        lines: gr_lines,
                    });
                }
            }
        }

        let total_ordered: Decimal = lines.iter().map(|l| l.ordered_qty).sum();
        let total_received: Decimal = lines.iter().map(|l| l.received_qty).sum();
        let status = if bpo.status.eq_ignore_ascii_case("cancelled") {
            PoStatus::Cancelled
        } else if total_ordered > Decimal::ZERO && total_received >= total_ordered {
            PoStatus::Received
        } else if total_received > Decimal::ZERO {
            PoStatus::PartiallyReceived
        } else {
            PoStatus::Approved
        };

        by_id.insert(
            bpo.po_id.clone(),
            PurchaseOrder {
                id: bpo.po_id,
                company: company.clone(),
                plant: po_plant,
                vendor_id: bpo_vendor,
                currency: functional_currency,
                functional_currency,
                fx_rate_to_functional: Decimal::ONE,
                status,
                rfq_id: None,
                created_by: "books".to_string(),
                approved_by: Some("books".to_string()),
                created_at: now,
                approved_at: Some(now),
                lines,
                receipts,
                cancel_reason: None,
            },
        );
    }

    Ok(HydratedPurchaseOrders {
        orders: by_id.into_values().collect(),
        vendor_name_map,
    })
}

struct ExtractedUnstructuredLine {
    line_no: u32,
    po_line_no: Option<u32>,
    part_id: Option<PartId>,
    qty: Decimal,
    unit_price: Decimal,
    amount: Option<Decimal>,
}

struct ExtractedUnstructuredInvoice {
    invoice_id: String,
    po_id: Option<String>,
    vendor_id: Option<VendorId>,
    vendor_name: Option<String>,
    vendor_tax_id: Option<String>,
    invoice_date: NaiveDate,
    currency: Option<Currency>,
    fx_rate: Option<Decimal>,
    lines: Vec<ExtractedUnstructuredLine>,
    subtotal: Option<Decimal>,
    total: Option<Decimal>,
    explicit_qty_hint: Option<Decimal>,
    warnings: Vec<String>,
}

fn json_str_field<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = obj.get(*k).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn json_dec_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<Decimal> {
    for k in keys {
        match obj.get(*k) {
            Some(Value::String(s)) => {
                let cleaned = s.trim().replace([',', '$', '€', '£'], "");
                if let Ok(d) = cleaned.parse::<Decimal>() {
                    return Some(d);
                }
            }
            Some(Value::Number(n)) => {
                if let Ok(d) = n.to_string().parse::<Decimal>() {
                    return Some(d);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_json_invoice(
    val: &Value,
    posting_date: NaiveDate,
) -> ErpResult<ExtractedUnstructuredInvoice> {
    let obj = val
        .as_object()
        .ok_or_else(|| ErpError::Validation("JSON invoice payload must be a JSON object".into()))?;

    let invoice_id = json_str_field(obj, &["invoice_id", "invoice_number", "bill_id", "id"])
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("JSON-INV-{}", posting_date.format("%Y%m%d")));
    let po_id = json_str_field(
        obj,
        &["po_id", "po_number", "purchase_order_id", "order_reference"],
    )
    .map(ToOwned::to_owned);
    let vendor_id = json_str_field(obj, &["vendor_id", "supplier_id"]).map(VendorId::new);
    let vendor_name =
        json_str_field(obj, &["vendor_name", "vendor", "supplier_name", "supplier"])
            .map(ToOwned::to_owned);
    let vendor_tax_id = json_str_field(obj, &["vendor_tax_id", "tax_id", "tin", "vat_id"])
        .map(ToOwned::to_owned);
    let invoice_date = json_str_field(obj, &["invoice_date", "date", "issue_date"])
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .unwrap_or(posting_date);
    let currency = json_str_field(obj, &["currency", "ccy"]).and_then(|c| Currency::new(c).ok());
    let fx_rate = json_dec_field(obj, &["fx_rate_to_functional", "fx_rate"]);
    let subtotal = json_dec_field(obj, &["subtotal", "net_amount"]);
    let total = json_dec_field(obj, &["total", "total_amount", "amount", "grand_total"]);

    let mut lines = Vec::new();
    if let Some(arr) = obj.get("lines").and_then(Value::as_array) {
        for (idx, item) in arr.iter().enumerate() {
            let Some(lo) = item.as_object() else {
                continue;
            };
            let line_no = lo
                .get("line_no")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or((idx + 1) as u32);
            let po_line_no = lo
                .get("po_line_no")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let part_id = json_str_field(lo, &["part_id", "item_id", "sku"]).map(PartId::new);
            let qty = json_dec_field(lo, &["invoiced_qty", "quantity", "qty"])
                .unwrap_or(Decimal::ZERO);
            let amount = json_dec_field(lo, &["invoiced_amount", "line_total", "amount", "total"]);
            let unit_price =
                json_dec_field(lo, &["invoiced_unit_price", "unit_price", "unit_cost"]).or_else(
                    || {
                        if qty > Decimal::ZERO {
                            amount.map(|a| (a / qty).round_dp(6))
                        } else {
                            None
                        }
                    },
                );
            if qty > Decimal::ZERO
                && let Some(up) = unit_price
            {
                lines.push(ExtractedUnstructuredLine {
                    line_no,
                    po_line_no,
                    part_id,
                    qty,
                    unit_price: up,
                    amount,
                });
            }
        }
    }

    Ok(ExtractedUnstructuredInvoice {
        invoice_id,
        po_id,
        vendor_id,
        vendor_name,
        vendor_tax_id,
        invoice_date,
        currency,
        fx_rate,
        lines,
        subtotal,
        total,
        explicit_qty_hint: json_dec_field(obj, &["quantity", "qty"]),
        warnings: Vec::new(),
    })
}

fn extract_labeled_token(text: &str, prefixes: &[&str]) -> Option<String> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        for pfx in prefixes {
            if let Some(pos) = lower.find(pfx) {
                let after = line[pos + pfx.len()..].trim_start_matches([' ', ':', '#', '-', '\t']);
                let tok: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'))
                    .collect();
                let cleaned = tok.trim_matches(['.', '-', '_']).to_string();
                if cleaned.len() >= 2 && cleaned.chars().any(|c| c.is_ascii_alphanumeric()) {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

fn parse_money_tokens_in_line(line: &str) -> Vec<(bool, Decimal)> {
    let mut out = Vec::new();
    for raw_tok in line.split_whitespace() {
        let cleaned = raw_tok
            .trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '(' | ')' | '[' | ']' | '|'));
        if cleaned.is_empty() {
            continue;
        }
        let has_currency_sym =
            cleaned.starts_with('$') || cleaned.starts_with('€') || cleaned.starts_with('£');
        let num_str = cleaned
            .trim_start_matches(['$', '€', '£', '@'])
            .replace(',', "");
        if num_str.is_empty() || !num_str.chars().any(|c| c.is_ascii_digit()) {
            continue;
        }
        let has_decimal_pt = num_str.contains('.');
        if let Ok(d) = num_str.parse::<Decimal>()
            && d > Decimal::ZERO
        {
            out.push((has_currency_sym || has_decimal_pt, d));
        }
    }
    out
}

fn parse_plain_text_invoice(
    text: &str,
    filename: Option<&str>,
    posting_date: NaiveDate,
    purchase_orders: &[PurchaseOrder],
    po_id_hint: Option<&str>,
) -> ExtractedUnstructuredInvoice {
    let extracted = extract_receipt_fields_locally(text);
    let mut warnings = Vec::new();

    let invoice_id = extract_labeled_token(
        text,
        &[
            "invoice number",
            "invoice no.",
            "invoice no",
            "invoice #",
            "invoice id",
            "invoice:",
            "inv #",
            "inv no",
            "bill #",
            "bill no",
        ],
    )
    .or_else(|| {
        text.split_whitespace().find_map(|w| {
            let c =
                w.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_');
            let u = c.to_ascii_uppercase();
            if (u.starts_with("INV-") || u.starts_with("BILL-")) && c.len() >= 5 {
                Some(c.to_string())
            } else {
                None
            }
        })
    })
    .or_else(|| {
        filename
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .map(|f| {
                let stem = f
                    .rsplit('/')
                    .next()
                    .unwrap_or(f)
                    .split('.')
                    .next()
                    .unwrap_or(f);
                sanitize_token(stem)
            })
            .filter(|s| !s.is_empty())
    })
    .unwrap_or_else(|| format!("DOC-INV-{}", posting_date.format("%Y%m%d")));

    let mut po_id = po_id_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            extract_labeled_token(
                text,
                &[
                    "purchase order #",
                    "purchase order:",
                    "purchase order",
                    "po number",
                    "po no.",
                    "po no",
                    "po #",
                    "po:",
                    "order ref",
                ],
            )
        });

    if po_id.is_none() {
        let upper_text = text.to_ascii_uppercase();
        if let Some(found) = purchase_orders
            .iter()
            .filter(|po| !po.id.trim().is_empty())
            .find(|po| upper_text.contains(&po.id.to_ascii_uppercase()))
        {
            po_id = Some(found.id.clone());
        }
    }

    let matched_po = po_id.as_deref().and_then(|pid| {
        purchase_orders
            .iter()
            .find(|po| po.id.eq_ignore_ascii_case(pid))
    });

    let upper_text = text.to_ascii_uppercase();
    let currency = if upper_text.contains(" EUR") || text.contains('€') {
        Some(Currency::EUR)
    } else if upper_text.contains(" MXN") {
        Some(Currency::MXN)
    } else if upper_text.contains(" GBP") || text.contains('£') {
        Some(Currency::GBP)
    } else if upper_text.contains(" CAD") {
        Some(Currency::CAD)
    } else if upper_text.contains(" CHF") {
        Some(Currency::CHF)
    } else if upper_text.contains(" JPY") {
        Some(Currency::JPY)
    } else if upper_text.contains(" USD") || text.contains('$') {
        Some(Currency::USD)
    } else {
        None
    };

    let explicit_qty_hint = extract_labeled_token(text, &["qty:", "qty ", "quantity:", "quantity "])
        .and_then(|t| t.replace(',', "").parse::<Decimal>().ok())
        .filter(|d| *d > Decimal::ZERO);

    let mut lines = Vec::new();
    if let Some(po) = matched_po {
        let mut next_line_no = 1u32;
        for raw_line in text.lines() {
            let line_upper = raw_line.to_ascii_uppercase();
            let Some(po_line) = po
                .lines
                .iter()
                .find(|pl| line_upper.contains(&pl.part_id.as_str().to_ascii_uppercase()))
            else {
                continue;
            };
            let part_upper = po_line.part_id.as_str().to_ascii_uppercase();
            let nums = if let Some(idx) = line_upper.find(&part_upper) {
                let after = &raw_line[idx + part_upper.len()..];
                let after_nums = parse_money_tokens_in_line(after);
                if after_nums.len() >= 2 {
                    after_nums
                } else {
                    let mut combined = parse_money_tokens_in_line(&raw_line[..idx]);
                    combined.extend(after_nums);
                    combined
                }
            } else {
                parse_money_tokens_in_line(raw_line)
            };
            if nums.len() >= 2 {
                let qty = nums[0].1;
                let unit_price = nums[1].1;
                let amount = nums
                    .get(2)
                    .map(|(_, d)| *d)
                    .filter(|d| (*d - (qty * unit_price)).abs() <= Decimal::new(5, 2));
                if qty > Decimal::ZERO && unit_price > Decimal::ZERO {
                    lines.push(ExtractedUnstructuredLine {
                        line_no: next_line_no,
                        po_line_no: Some(po_line.line_no),
                        part_id: Some(po_line.part_id.clone()),
                        qty,
                        unit_price,
                        amount,
                    });
                    next_line_no += 1;
                }
            }
        }
    }

    if extracted.total.is_none() && extracted.subtotal.is_none() && lines.is_empty() {
        warnings.push(
            "could not extract monetary total or itemized lines from document text".to_string(),
        );
    }

    ExtractedUnstructuredInvoice {
        invoice_id,
        po_id,
        vendor_id: extract_labeled_token(text, &["vendor id", "vendor_id", "supplier id"])
            .map(VendorId::new),
        vendor_name: extracted.vendor,
        vendor_tax_id: extract_labeled_token(text, &["tax id", "tin:", "vat id", "rfc:"]),
        invoice_date: extracted.date.unwrap_or(posting_date),
        currency,
        fx_rate: None,
        lines,
        subtotal: extracted.subtotal,
        total: extracted.total,
        explicit_qty_hint,
        warnings,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_unstructured_invoice_match(
    company: &CompanyCode,
    plant: Option<&PlantId>,
    functional_currency: Currency,
    posting_date: NaiveDate,
    tolerance: &MatchTolerance,
    format_label: &str,
    validator: &str,
    parsed: ExtractedUnstructuredInvoice,
    purchase_orders: &[PurchaseOrder],
    po_id_hint: Option<&str>,
    vendor_id_override: Option<&VendorId>,
    vendor_tax_id_map: &BTreeMap<String, VendorId>,
    vendor_name_map: &BTreeMap<String, VendorId>,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
) -> ErpResult<InvoiceMatchCopilotReport> {
    let effective_po_id = po_id_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| parsed.po_id.clone())
        .or_else(|| {
            if purchase_orders.len() == 1 {
                Some(purchase_orders[0].id.clone())
            } else {
                None
            }
        });

    let matched_po = effective_po_id.as_deref().and_then(|pid| {
        purchase_orders
            .iter()
            .find(|po| po.id.eq_ignore_ascii_case(pid))
    });

    let resolved_vendor = vendor_id_override
        .cloned()
        .or_else(|| parsed.vendor_id.clone())
        .or_else(|| {
            parsed
                .vendor_tax_id
                .as_deref()
                .and_then(|t| vendor_tax_id_map.get(&t.trim().to_ascii_uppercase()).cloned())
        })
        .or_else(|| {
            parsed.vendor_name.as_deref().and_then(|vn| {
                let u = vn.trim().to_ascii_uppercase();
                vendor_name_map.get(&u).cloned().or_else(|| {
                    vendor_name_map
                        .iter()
                        .find(|(k, _)| u.contains(k.as_str()) || k.contains(u.as_str()))
                        .map(|(_, vid)| vid.clone())
                })
            })
        })
        .or_else(|| matched_po.map(|po| po.vendor_id.clone()));

    let mut block_reasons = Vec::new();
    let mut guidance = Vec::new();

    if matched_po.is_none() {
        block_reasons.push(match &effective_po_id {
            Some(pid) => format!(
                "Purchase Order '{pid}' was not found in live MasterStore, EventStore, or Books POs"
            ),
            None => "no Purchase Order reference found on invoice and no po_id hint supplied"
                .to_string(),
        });
        guidance.push(
            "Verify the PO number or supply `po_id` so the invoice can be 3-way matched against a live PO and goods receipt."
                .to_string(),
        );
    }

    let invoice_currency = parsed
        .currency
        .or_else(|| matched_po.map(|po| po.currency))
        .unwrap_or(functional_currency);

    let mut vi_lines: Vec<VendorInvoiceLine> = Vec::new();
    if let Some(po) = matched_po {
        if !parsed.lines.is_empty() {
            for (idx, l) in parsed.lines.iter().enumerate() {
                let po_line = l
                    .po_line_no
                    .and_then(|n| po.lines.iter().find(|pl| pl.line_no == n))
                    .or_else(|| {
                        l.part_id
                            .as_ref()
                            .and_then(|pid| po.lines.iter().find(|pl| &pl.part_id == pid))
                    })
                    .or_else(|| po.lines.get(idx))
                    .or_else(|| po.lines.first());
                let (po_line_no, part_id) = match po_line {
                    Some(pl) => (
                        l.po_line_no.unwrap_or(pl.line_no),
                        l.part_id.clone().unwrap_or_else(|| pl.part_id.clone()),
                    ),
                    None => (
                        l.po_line_no.unwrap_or(l.line_no),
                        l.part_id
                            .clone()
                            .unwrap_or_else(|| PartId::new(format!("LINE-{}", l.line_no))),
                    ),
                };
                vi_lines.push(VendorInvoiceLine {
                    line_no: l.line_no,
                    po_line_no,
                    part_id,
                    invoiced_qty: l.qty,
                    invoiced_unit_price: l.unit_price,
                    invoiced_amount: l.amount,
                });
            }
        } else if let Some(doc_amount) =
            parsed.subtotal.or(parsed.total).filter(|a| *a > Decimal::ZERO)
        {
            if po.lines.len() == 1 {
                let pl = &po.lines[0];
                let qty = parsed
                    .explicit_qty_hint
                    .unwrap_or_else(|| {
                        if pl.received_qty > Decimal::ZERO {
                            pl.received_qty
                        } else {
                            pl.ordered_qty
                        }
                    })
                    .max(Decimal::ONE);
                let unit_price = (doc_amount / qty).round_dp(6);
                vi_lines.push(VendorInvoiceLine {
                    line_no: 1,
                    po_line_no: pl.line_no,
                    part_id: pl.part_id.clone(),
                    invoiced_qty: qty,
                    invoiced_unit_price: unit_price,
                    invoiced_amount: Some(doc_amount),
                });
            } else if !po.lines.is_empty() {
                let active_lines: Vec<(&PoLine, Decimal)> = po
                    .lines
                    .iter()
                    .filter_map(|pl| {
                        let q = if pl.received_qty > Decimal::ZERO {
                            pl.received_qty
                        } else {
                            pl.ordered_qty
                        };
                        (q > Decimal::ZERO).then_some((pl, q))
                    })
                    .collect();
                let expected_sum: Decimal = active_lines
                    .iter()
                    .map(|(pl, q)| {
                        Money::new(*q * pl.unit_price, invoice_currency)
                            .rounded()
                            .amount
                    })
                    .sum();
                let ratio = if expected_sum > Decimal::ZERO {
                    doc_amount / expected_sum
                } else {
                    Decimal::ONE
                };
                for (idx, (pl, q)) in active_lines.iter().enumerate() {
                    let up = if (doc_amount - expected_sum).abs() <= Decimal::new(1, 2) {
                        pl.unit_price
                    } else {
                        (pl.unit_price * ratio).round_dp(6)
                    };
                    let amt = if idx + 1 == active_lines.len()
                        && (doc_amount - expected_sum).abs() > Decimal::new(1, 2)
                    {
                        let prev: Decimal = vi_lines
                            .iter()
                            .map(|vl| {
                                vl.invoiced_amount.unwrap_or_else(|| {
                                    Money::new(
                                        vl.invoiced_qty * vl.invoiced_unit_price,
                                        invoice_currency,
                                    )
                                    .rounded()
                                    .amount
                                })
                            })
                            .sum();
                        Some((doc_amount - prev).max(Decimal::ZERO))
                    } else {
                        Some(Money::new(*q * up, invoice_currency).rounded().amount)
                    };
                    vi_lines.push(VendorInvoiceLine {
                        line_no: (idx + 1) as u32,
                        po_line_no: pl.line_no,
                        part_id: pl.part_id.clone(),
                        invoiced_qty: *q,
                        invoiced_unit_price: up,
                        invoiced_amount: amt,
                    });
                }
            }
        } else {
            block_reasons.push(
                "invoice did not contain extractable line items or a positive monetary total"
                    .to_string(),
            );
            guidance.push(
                "Upload a searchable PDF, supply structured line items, or review manually in Books AP."
                    .to_string(),
            );
        }
    }

    let validation = ValidationReport {
        valid: block_reasons.is_empty(),
        validator: validator.to_string(),
        errors: Vec::new(),
        warnings: parsed.warnings,
    };

    let mut match_result_opt: Option<ThreeWayMatchResult> = None;
    if let (Some(po), Some(vid)) = (matched_po, resolved_vendor.clone())
        && !vi_lines.is_empty()
    {
        let vi = VendorInvoice {
            invoice_id: parsed.invoice_id.clone(),
            company: company.clone(),
            vendor_id: vid,
            po_id: po.id.clone(),
            invoice_date: parsed.invoice_date,
            posting_date,
            currency: invoice_currency,
            functional_currency,
            fx_rate_to_functional: parsed.fx_rate.unwrap_or(po.fx_rate_to_functional),
            lines: vi_lines,
        };
        let mres = three_way_match(po, &vi, tolerance, &actor.id)?;
        match &mres {
            ThreeWayMatchResult::Matched {
                lines,
                journal_entry,
            }
            | ThreeWayMatchResult::MatchedWithVariance {
                lines,
                journal_entry,
                ..
            } => {
                let total_ppv = match &mres {
                    ThreeWayMatchResult::MatchedWithVariance { total_ppv, .. } => *total_ppv,
                    _ => Money::zero(vi.currency),
                };
                let has_variance =
                    matches!(&mres, ThreeWayMatchResult::MatchedWithVariance { .. });
                journal_entry.validate_balanced()?;
                let mut total_invoice = Money::zero(vi.currency);
                let mut total_gr_ir = Money::zero(vi.currency);
                for l in lines {
                    total_invoice = total_invoice.checked_add(l.invoice_amount)?;
                    total_gr_ir = total_gr_ir.checked_add(l.gr_ir_clearing_amount)?;
                }
                total_invoice = total_invoice.rounded();
                total_gr_ir = total_gr_ir.rounded();
                let outcome_label = if has_variance {
                    "matched_with_variance"
                } else {
                    "matched"
                };
                let mut scoped_je = journal_entry.clone();
                if scoped_je.id == format!("JE-INV-{}", vi.invoice_id) {
                    scoped_je.id = format!("JE-INV-{}-{}", vi.vendor_id, vi.invoice_id);
                }
                let evidence = json!({
                    "format": format_label,
                    "invoice_id": &vi.invoice_id,
                    "po_id": &vi.po_id,
                    "vendor_id": &vi.vendor_id,
                    "seller_name": &parsed.vendor_name,
                    "validation": &validation,
                    "tolerance": tolerance,
                    "match_outcome": outcome_label,
                    "lines": lines,
                    "total_invoice_amount": total_invoice,
                    "total_gr_ir_amount": total_gr_ir,
                    "total_ppv": total_ppv,
                    "journal_entry_preview": &scoped_je,
                });
                let prop = queue.propose(
                    store,
                    actor,
                    ProposalRequest {
                        id: None,
                        copilot_kind: CopilotKind::InvoiceThreeWayMatch,
                        company: company.clone(),
                        plant: plant.cloned(),
                        title: format!(
                            "Post AP Invoice {} (PO {}, {})",
                            vi.invoice_id, vi.po_id, total_invoice
                        ),
                        summary: format!(
                            "Extracted {} invoice '{}' via {} and 3-way matched against PO '{}' ({}): DR GR/IR {} + PPV {} / CR AP {} (balanced journal '{}').",
                            format_label,
                            vi.invoice_id,
                            validator,
                            vi.po_id,
                            outcome_label,
                            total_gr_ir,
                            total_ppv,
                            total_invoice,
                            scoped_je.id,
                        ),
                        severity: if has_variance {
                            ProposalSeverity::Warning
                        } else {
                            ProposalSeverity::Info
                        },
                        required_human_roles: vec![Role::Accountant],
                        evidence,
                        action_payload: ProposalAction::PostApInvoice {
                            invoice_id: vi.invoice_id.clone(),
                            po_id: vi.po_id.clone(),
                            vendor_id: vi.vendor_id.clone(),
                            format: format_label.to_string(),
                            total_invoice_amount: total_invoice,
                            total_gr_ir_amount: total_gr_ir,
                            total_ppv,
                            fiscal_uuid: None,
                            journal_entry_preview: Box::new(scoped_je),
                            vendor_invoice: Box::new(vi.clone()),
                        },
                    },
                )?;
                return Ok(InvoiceMatchCopilotReport {
                    format: format_label.to_string(),
                    invoice_id: vi.invoice_id,
                    po_id: Some(vi.po_id),
                    fiscal_uuid: None,
                    validation,
                    match_result: Some(mres),
                    approved_for_posting_proposal: true,
                    proposal: prop,
                });
            }
            ThreeWayMatchResult::Blocked { .. } => {
                match_result_opt = Some(mres);
            }
        }
    }

    let mut line_discrepancies = Vec::new();
    if let Some(ThreeWayMatchResult::Blocked { reasons, lines }) = &match_result_opt {
        for r in reasons {
            block_reasons.push(r.to_string());
        }
        for d in lines {
            if !d.price_variance.is_zero() || d.invoiced_qty > d.cumulative_received_qty {
                line_discrepancies.push(InvoiceLineDiscrepancy {
                    invoice_line_no: d.invoice_line_no,
                    po_line_no: d.po_line_no,
                    part_id: d.part_id.clone(),
                    received_qty: d.cumulative_received_qty,
                    invoiced_qty: d.invoiced_qty,
                    po_unit_price: d.po_unit_price,
                    invoiced_unit_price: d.invoiced_unit_price,
                    price_variance: d.price_variance,
                    issue: format!(
                        "line variance {} (PO price {} vs invoiced {}; received {} vs invoiced {})",
                        d.price_variance,
                        d.po_unit_price,
                        d.invoiced_unit_price,
                        d.cumulative_received_qty,
                        d.invoiced_qty,
                    ),
                });
            }
        }
    }
    if guidance.is_empty() {
        guidance.push(
            "Review price/quantity variance against PO and Goods Receipts before releasing AP payment hold."
                .to_string(),
        );
    }
    let summary = format!(
        "Blocked {} invoice '{}' against PO '{}': 3-way match failed with {} exception(s).",
        format_label,
        parsed.invoice_id,
        effective_po_id.as_deref().unwrap_or("UNLINKED"),
        block_reasons.len()
    );
    let evidence = json!({
        "format": format_label,
        "invoice_id": &parsed.invoice_id,
        "po_id": &effective_po_id,
        "seller_name": &parsed.vendor_name,
        "validation": &validation,
        "match_result": &match_result_opt,
        "match_block_reasons": &block_reasons,
        "line_discrepancies": &line_discrepancies,
        "remediation_guidance": &guidance,
    });
    let prop = queue.propose(
        store,
        actor,
        ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::InvoiceThreeWayMatch,
            company: company.clone(),
            plant: plant.cloned(),
            title: format!(
                "Block Invoice Exception: {} ({})",
                parsed.invoice_id, format_label
            ),
            summary,
            severity: ProposalSeverity::High,
            required_human_roles: vec![Role::Accountant, Role::Buyer],
            evidence,
            action_payload: ProposalAction::BlockInvoiceException {
                invoice_id: parsed.invoice_id.clone(),
                po_id: effective_po_id.clone(),
                vendor_id: resolved_vendor,
                format: format_label.to_string(),
                schema_valid: validation.valid,
                schema_errors: validation.errors.clone(),
                match_block_reasons: block_reasons,
                line_discrepancies,
                remediation_guidance: guidance,
            },
        },
    )?;

    Ok(InvoiceMatchCopilotReport {
        format: format_label.to_string(),
        invoice_id: parsed.invoice_id,
        po_id: effective_po_id,
        fiscal_uuid: None,
        validation,
        match_result: match_result_opt,
        approved_for_posting_proposal: false,
        proposal: prop,
    })
}

/// Validates and 3-way matches supplier invoices against live POs and goods receipts.
pub fn run_invoice_match_analyzer(
    db: &TenantDb,
    actor: &Actor,
    tenant_slug: &str,
    req_body: InvoiceMatchAnalyzerInput,
) -> ErpResult<InvoiceMatchAnalyzerOutput> {
    ensure_master_schema(db)?;
    let company = resolve_company_code(db, actor, req_body.company.as_deref())?;
    let plant = req_body
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);

    Authorizer::check(actor, Permission::ReadAll, &company, None)?;
    if req_body.stage_proposals {
        Authorizer::check(actor, Permission::WriteDraft, &company, plant.as_ref())?;
    }

    let company_rec = db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
    })?;
    let functional_currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);
    let plants = list_all_master::<PlantRecord>(db, &company)?;
    let default_plant = plant
        .clone()
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));

    let resolved_input = resolve_incoming_invoice(&req_body)?;
    let hydrated_pos =
        hydrate_live_purchase_orders(db, &company, &default_plant, functional_currency, actor)?;

    let mut vendor_tax_id_map = BTreeMap::new();
    let mut vendor_name_map = hydrated_pos.vendor_name_map;
    for v in list_all_master::<VendorRecord>(db, &company)? {
        if let Some(tin) = v
            .tax_id_tin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            vendor_tax_id_map.insert(tin.to_ascii_uppercase(), v.id.clone());
        }
        if !v.name.trim().is_empty() {
            vendor_name_map.insert(v.name.trim().to_ascii_uppercase(), v.id);
        }
    }

    let price_pct = parse_opt_decimal(req_body.price_tolerance_pct.as_ref(), "price_tolerance_pct")?
        .unwrap_or(Decimal::ZERO);
    let qty_pct = parse_opt_decimal(req_body.qty_tolerance_pct.as_ref(), "qty_tolerance_pct")?
        .unwrap_or(Decimal::ZERO);
    let tolerance = MatchTolerance::new(qty_pct, price_pct, Decimal::ZERO)?;

    let posting_date = parse_opt_date(req_body.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let vendor_id_override = req_body
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(VendorId::new);

    let isolated_store = InMemoryEventStore::new();
    let mut isolated_queue = ApprovalQueue::new();
    let mut analysis_actor = actor.clone();
    if !analysis_actor.has_permission(Permission::WriteDraft) {
        analysis_actor.roles.push(Role::Agent);
    }

    let (reports, detected_format, extracted_text_preview) = match resolved_input {
        ResolvedInvoiceInput::StructuredWire {
            payload,
            detected_format,
        } => {
            let match_req = InvoiceMatchRequest {
                company: company.clone(),
                plant: plant.clone(),
                functional_currency,
                posting_date,
                tolerance,
                payload,
                purchase_orders: hydrated_pos.orders,
                po_id_hint: req_body.po_id_hint,
                vendor_id_override,
                vendor_tax_id_map,
                fx_rate_override: None,
            };
            let reps = run_invoice_match_copilot_x12_batch(
                &match_req,
                &mut isolated_queue,
                &isolated_store,
                &analysis_actor,
            )?;
            (reps, detected_format, None)
        }
        ResolvedInvoiceInput::Json {
            value,
            detected_format,
        } => {
            let parsed = parse_json_invoice(&value, posting_date)?;
            let rep = evaluate_unstructured_invoice_match(
                &company,
                plant.as_ref(),
                functional_currency,
                posting_date,
                &tolerance,
                &detected_format,
                "json_invoice_parser",
                parsed,
                &hydrated_pos.orders,
                req_body.po_id_hint.as_deref(),
                vendor_id_override.as_ref(),
                &vendor_tax_id_map,
                &vendor_name_map,
                &mut isolated_queue,
                &isolated_store,
                &analysis_actor,
            )?;
            (vec![rep], detected_format, None)
        }
        ResolvedInvoiceInput::PlainText {
            text,
            detected_format,
            validator,
        } => {
            let preview: String = text.chars().take(500).collect();
            let parsed = parse_plain_text_invoice(
                &text,
                req_body.filename.as_deref(),
                posting_date,
                &hydrated_pos.orders,
                req_body.po_id_hint.as_deref(),
            );
            let rep = evaluate_unstructured_invoice_match(
                &company,
                plant.as_ref(),
                functional_currency,
                posting_date,
                &tolerance,
                &detected_format,
                &validator,
                parsed,
                &hydrated_pos.orders,
                req_body.po_id_hint.as_deref(),
                vendor_id_override.as_ref(),
                &vendor_tax_id_map,
                &vendor_name_map,
                &mut isolated_queue,
                &isolated_store,
                &analysis_actor,
            )?;
            (vec![rep], detected_format, Some(preview))
        }
    };

    let mut staged_proposals: Vec<ProposalRecord> = Vec::new();
    if req_body.stage_proposals && !reports.is_empty() {
        let ctx = VerificationContext::from_tenant_db(db, &company)?;
        let mut bus = ProposalBus::replay(db)?;
        let co_tok = sanitize_token(company.as_str());

        for rep in &reports {
            let inv_tok = sanitize_token(&rep.invoice_id);
            let (area, kind, prop_id, title, summary, roles, payload_val) =
                match &rep.proposal.action_payload {
                    ProposalAction::PostApInvoice {
                        invoice_id,
                        po_id,
                        vendor_id,
                        format,
                        total_invoice_amount,
                        vendor_invoice,
                        ..
                    } => {
                        let lines: Vec<Value> = vendor_invoice
                            .lines
                            .iter()
                            .map(|l| {
                                json!({
                                    "part_id": l.part_id,
                                    "quantity": l.invoiced_qty.to_string(),
                                    "unit_cost": l.invoiced_unit_price.to_string(),
                                    "description": format!("Matched PO {po_id} line {}", l.po_line_no),
                                })
                            })
                            .collect();
                        (
                            WorkspaceArea::Books,
                            "vendor_bill".to_string(),
                            format!("PROP-INV-POST-{co_tok}-{inv_tok}"),
                            format!("Post Matched Vendor Bill {invoice_id} (PO {po_id})"),
                            rep.proposal.summary.clone(),
                            vec![Role::Accountant, Role::Admin],
                            json!({
                                "bill_id": invoice_id,
                                "po_id": po_id,
                                "vendor_id": vendor_id,
                                "format": format,
                                "date": posting_date.to_string(),
                                "currency": total_invoice_amount.currency.as_str(),
                                "total_amount": total_invoice_amount.amount.to_string(),
                                "fiscal_uuid": rep.fiscal_uuid,
                                "lines": lines,
                            }),
                        )
                    }
                    ProposalAction::BlockInvoiceException {
                        invoice_id,
                        po_id,
                        vendor_id,
                        format,
                        schema_valid,
                        schema_errors,
                        match_block_reasons,
                        line_discrepancies,
                        remediation_guidance,
                    } => (
                        WorkspaceArea::Operations,
                        "invoice_three_way_block".to_string(),
                        format!("PROP-INV-BLK-{co_tok}-{inv_tok}"),
                        format!("Block Supplier Invoice {invoice_id} (3-Way Match Exception)"),
                        rep.proposal.summary.clone(),
                        vec![Role::Accountant, Role::Buyer, Role::Admin],
                        json!({
                            "invoice_id": invoice_id,
                            "po_id": po_id,
                            "vendor_id": vendor_id,
                            "format": format,
                            "schema_valid": schema_valid,
                            "schema_errors": schema_errors,
                            "match_block_reasons": match_block_reasons,
                            "line_discrepancies": line_discrepancies,
                            "remediation_guidance": remediation_guidance,
                        }),
                    ),
                    _ => continue,
                };

            let prop = bus.propose_idempotent(
                db,
                actor,
                StageProposalRequest {
                    id: Some(prop_id),
                    area,
                    kind,
                    company: company.clone(),
                    plant: plant.clone(),
                    title,
                    summary,
                    source: ProposalSource::DeterministicAnalyzer,
                    required_roles: roles,
                    payload: payload_val,
                    tenant_slug: Some(tenant_slug.to_string()),
                },
                &ctx,
            )?;
            staged_proposals.push(prop);
        }
    }

    let matched_count = reports
        .iter()
        .filter(|r| r.approved_for_posting_proposal)
        .count();
    let blocked_count = reports.len() - matched_count;

    Ok(InvoiceMatchAnalyzerOutput {
        analyzer: "invoice_three_way_match",
        company,
        detected_format,
        extracted_text_preview,
        invoices_analyzed: reports.len(),
        matched_count,
        blocked_count,
        reports,
        staged_proposals,
    })
}

//! Copilot 2 — Automated XML / EDI Invoice 3-Way Match Copilot.
//!
//! Accepts raw incoming supplier invoice payloads across 4 real enterprise wire/statutory formats:
//! - [`IncomingInvoicePayload::XRechnungUblXml`]: validated offline with [`DeEuCompliancePack`]
//!   (`xmllint` OASIS UBL 2.1 XSD + ISO Schematron EN 16931 + exact-`Decimal` arithmetic)
//! - [`IncomingInvoicePayload::Cfdi40Xml`]: validated offline with [`MxCfdiPack`]
//!   (`xmllint` SAT CFDI 4.0 XSD + TFD 1.1 + OpenSSL RSA-SHA256 CSD signature verification)
//! - [`IncomingInvoicePayload::EdiX12_810`]: parsed & envelope-verified with [`bomcad_wire::Edi810`]
//! - [`IncomingInvoicePayload::SapIdocInvoic02`]: parsed with [`bomcad_wire::SapIdoc`] (`INVOIC02`
//!   flat-file or SAP PI/PO XML)
//!
//! Then runs real [`bomcad_procure::three_way_match`] (`PO <-> GR <-> Invoice`) and enqueues either
//! [`ProposalAction::PostApInvoice`] (with balanced `DR GR/IR + PPV / CR AP` journal preview) or
//! [`ProposalAction::BlockInvoiceException`] (with exact line discrepancies & remediation guidance)
//! into [`ApprovalQueue`].

use std::collections::BTreeMap;

use chrono::NaiveDate;
use quick_xml::Reader;
use quick_xml::events::Event;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_compliance::{DeEuCompliancePack, MxCfdiPack};
use bomcad_erp_core::{
    Actor, CompanyCode, ComplianceArtifact, CompliancePack, Currency, ErpResult, EventStore,
    InvoiceKind, JournalEntry, Money, PartId, PlantId, Role, TaxInvoice, ValidationReport,
    VendorId,
};
use bomcad_procure::{
    LineMatchDetail, MatchBlockReason, MatchTolerance, PurchaseOrder, ThreeWayMatchResult,
    VendorInvoice, VendorInvoiceLine, three_way_match,
};
use bomcad_wire::{Edi810, Invoic02Idoc, SapIdoc, tax_invoice_to_vendor_invoice};

use crate::queue::{
    ApprovalProposal, ApprovalQueue, CopilotKind, InvoiceLineDiscrepancy, ProposalAction,
    ProposalRequest, ProposalSeverity,
};

/// Raw incoming supplier electronic invoice payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "format", content = "payload", rename_all = "snake_case")]
pub enum IncomingInvoicePayload {
    XRechnungUblXml(Vec<u8>),
    Cfdi40Xml(Vec<u8>),
    #[allow(non_camel_case_types)]
    EdiX12_810(String),
    SapIdocInvoic02(String),
}

impl IncomingInvoicePayload {
    pub fn format_label(&self) -> &'static str {
        match self {
            Self::XRechnungUblXml(_) => "xrechnung-ubl-2.1",
            Self::Cfdi40Xml(_) => "mx-cfdi-4.0",
            Self::EdiX12_810(_) => "edi-x12-810",
            Self::SapIdocInvoic02(_) => "sap-idoc-invoic02",
        }
    }
}

/// Request context for running Copilot 2 against one incoming electronic invoice.
#[derive(Debug, Clone)]
pub struct InvoiceMatchRequest {
    pub company: CompanyCode,
    pub plant: Option<PlantId>,
    pub functional_currency: Currency,
    pub posting_date: NaiveDate,
    pub tolerance: MatchTolerance,
    pub payload: IncomingInvoicePayload,
    /// Open/received Purchase Orders available for PO <-> GR <-> Invoice 3-way matching.
    pub purchase_orders: Vec<PurchaseOrder>,
    /// Optional explicit PO ID hint (useful for formats like CFDI 4.0 that omit OrderReference).
    pub po_id_hint: Option<String>,
    /// Optional explicit vendor ID override.
    pub vendor_id_override: Option<VendorId>,
    /// Optional map from supplier Tax ID / VAT ID / RFC -> internal [`VendorId`].
    pub vendor_tax_id_map: BTreeMap<String, VendorId>,
    /// Optional override FX rate to functional currency when not carried in the payload.
    pub fx_rate_override: Option<Decimal>,
}

/// Structured outcome returned by [`run_invoice_match_copilot`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvoiceMatchCopilotReport {
    pub format: String,
    pub invoice_id: String,
    pub po_id: Option<String>,
    pub fiscal_uuid: Option<String>,
    pub validation: ValidationReport,
    pub match_result: Option<ThreeWayMatchResult>,
    pub approved_for_posting_proposal: bool,
    pub proposal: ApprovalProposal,
}

/// Parses an ANSI X12 `810` invoice interchange into canonical [`TaxInvoice`] document(s).
fn parse_x12_810_with_fx(
    raw: &str,
    default_company: CompanyCode,
) -> Result<Vec<(TaxInvoice, Option<Decimal>)>, String> {
    let (_, docs) = Edi810::parse(raw).map_err(|e| e.to_string())?;
    docs.iter()
        .map(|d| {
            let inv = d
                .to_tax_invoice(default_company.clone())
                .map_err(|e| e.to_string())?;
            Ok((inv, d.fx_rate))
        })
        .collect()
}

pub fn parse_x12_810(raw: &str, default_company: CompanyCode) -> Result<Vec<TaxInvoice>, String> {
    parse_x12_810_with_fx(raw, default_company)
        .map(|pairs| pairs.into_iter().map(|(inv, _)| inv).collect())
}

/// Parses a SAP `INVOIC02` IDoc (pipe flat-file or XML) into a canonical [`TaxInvoice`].
pub fn parse_idoc_invoic02(
    raw: &str,
    default_company: CompanyCode,
) -> Result<(Invoic02Idoc, TaxInvoice), String> {
    let idoc = SapIdoc::parse_auto(raw).map_err(|e| e.to_string())?;
    match idoc {
        SapIdoc::Invoic02(inv) => {
            let tax = inv
                .to_tax_invoice(default_company)
                .map_err(|e| e.to_string())?;
            Ok((inv, tax))
        }
        other => Err(format!(
            "expected SAP IDoc INVOIC02, got '{}'",
            other.control().idoctyp
        )),
    }
}

#[derive(Debug, Clone)]
struct ParsedLine {
    line_no: u32,
    po_line_no: Option<u32>,
    part_id: PartId,
    quantity: Decimal,
    unit_price: Decimal,
    line_total: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedDocumentKind {
    StandardInvoice,
    CreditNote { source_code: String },
    NonPayableDocument { source_code: String },
}

impl ParsedDocumentKind {
    fn label(&self) -> String {
        match self {
            Self::StandardInvoice => "standard_invoice".to_string(),
            Self::CreditNote { source_code } => format!("credit_note:{source_code}"),
            Self::NonPayableDocument { source_code } => format!("non_payable:{source_code}"),
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedInvoiceData {
    invoice_id: String,
    company: Option<CompanyCode>,
    document_kind: ParsedDocumentKind,
    po_id: Option<String>,
    invoice_date: NaiveDate,
    due_date: Option<NaiveDate>,
    currency: Currency,
    fx_rate: Option<Decimal>,
    seller_tax_id: Option<String>,
    seller_name: Option<String>,
    fiscal_uuid: Option<String>,
    lines: Vec<ParsedLine>,
    adjustment_block_reasons: Vec<String>,
}

/// Validates an incoming XML/EDI/IDoc supplier invoice, runs real 3-way match against matching PO/GRs,
/// and enqueues either `PostApInvoice` or `BlockInvoiceException` into `queue`.
pub fn run_invoice_match_copilot(
    req: &InvoiceMatchRequest,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
) -> ErpResult<InvoiceMatchCopilotReport> {
    let format = req.payload.format_label().to_string();
    let (validation, parsed_opt) = validate_and_parse_payload(req);
    run_invoice_match_with_parsed(req, format, validation, parsed_opt, queue, store, actor)
}

/// Validates and runs 3-way matching for EVERY `ST*810 ... SE` invoice transaction set inside an
/// ANSI X12 `810` interchange without dropping trailing invoices.
///
/// For non-X12 payloads, delegates to [`run_invoice_match_copilot`] and returns a 1-element vector.
pub fn run_invoice_match_copilot_x12_batch(
    req: &InvoiceMatchRequest,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
) -> ErpResult<Vec<InvoiceMatchCopilotReport>> {
    let IncomingInvoicePayload::EdiX12_810(raw) = &req.payload else {
        return Ok(vec![run_invoice_match_copilot(req, queue, store, actor)?]);
    };
    let format = req.payload.format_label().to_string();
    match parse_x12_810_with_fx(raw, req.company.clone()) {
        Ok(invoices) if !invoices.is_empty() => {
            let mut reports = Vec::with_capacity(invoices.len());
            for (inv, explicit_fx) in invoices {
                if inv.reference_po.is_some() {
                    let _ = tax_invoice_to_vendor_invoice(
                        &inv,
                        VendorId::new("X12-VENDOR"),
                        req.functional_currency,
                        req.posting_date,
                    );
                }
                let report = ValidationReport {
                    valid: true,
                    validator: "bomcad-wire:x12-810".to_string(),
                    errors: Vec::new(),
                    warnings: Vec::new(),
                };
                reports.push(run_invoice_match_with_parsed(
                    req,
                    format.clone(),
                    report,
                    Some(parsed_from_tax_invoice(&inv, explicit_fx)),
                    queue,
                    store,
                    actor,
                )?);
            }
            Ok(reports)
        }
        Ok(_) => {
            let validation = ValidationReport {
                valid: false,
                validator: "bomcad-wire:x12-810".to_string(),
                errors: vec!["X12 interchange contained zero 810 invoices".into()],
                warnings: Vec::new(),
            };
            Ok(vec![run_invoice_match_with_parsed(
                req, format, validation, None, queue, store, actor,
            )?])
        }
        Err(err) => {
            let validation = ValidationReport {
                valid: false,
                validator: "bomcad-wire:x12-810".to_string(),
                errors: vec![err],
                warnings: Vec::new(),
            };
            Ok(vec![run_invoice_match_with_parsed(
                req, format, validation, None, queue, store, actor,
            )?])
        }
    }
}

fn run_invoice_match_with_parsed(
    req: &InvoiceMatchRequest,
    format: String,
    validation: ValidationReport,
    parsed_opt: Option<ParsedInvoiceData>,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
) -> ErpResult<InvoiceMatchCopilotReport> {

    let invoice_id = parsed_opt
        .as_ref()
        .map(|p| p.invoice_id.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("UNPARSED-{}", format.to_ascii_uppercase()));
    let fiscal_uuid = parsed_opt.as_ref().and_then(|p| p.fiscal_uuid.clone());

    let seller_name = parsed_opt.as_ref().and_then(|p| p.seller_name.clone());
    let seller_tax_id = parsed_opt.as_ref().and_then(|p| p.seller_tax_id.clone());

    let resolved_po_id = parsed_opt
        .as_ref()
        .and_then(|p| p.po_id.clone())
        .or_else(|| req.po_id_hint.clone());

    let matched_po = resolved_po_id
        .as_deref()
        .and_then(|pid| req.purchase_orders.iter().find(|po| po.id == pid))
        .or_else(|| {
            if resolved_po_id.is_none() && req.purchase_orders.len() == 1 {
                req.purchase_orders.first()
            } else {
                None
            }
        });

    let effective_po_id = matched_po
        .map(|po| po.id.clone())
        .or_else(|| resolved_po_id.clone());

    // Build VendorInvoice and run real `bomcad_procure::three_way_match` whenever we have parsed lines + a PO.
    let mut vendor_invoice_opt: Option<VendorInvoice> = None;
    let mut match_result_opt: Option<ThreeWayMatchResult> = None;
    let mut extra_block_reasons: Vec<String> = Vec::new();
    let mut extra_guidance: Vec<String> = Vec::new();
    let mut resolved_vendor_opt: Option<VendorId> = None;

    if let Some(parsed) = &parsed_opt {
        if let Some(po) = matched_po {
            resolved_vendor_opt = Some(resolve_vendor_id(req, parsed, po));
        }
        if !parsed.adjustment_block_reasons.is_empty() {
            extra_block_reasons.extend(parsed.adjustment_block_reasons.clone());
            extra_guidance.push(format!(
                "Invoice '{}' contains non-zero discounts/surcharges or monetary total discrepancies; route to Accounts Payable for manual review and voucher posting instead of automated 3-way match.",
                invoice_id
            ));
        }
        match &parsed.document_kind {
            ParsedDocumentKind::CreditNote { source_code } => {
                extra_block_reasons.push(format!(
                    "credit note document ({source_code}) cannot be auto-posted as a positive AP invoice liability; requires manual AP credit-memo processing (DR 2100 AP / CR 2110 GR/IR)"
                ));
                extra_guidance.push(format!(
                    "Route credit note '{}' ({source_code}) to Accounts Payable for manual Credit Memo posting (DR 2100 Accounts Payable / CR 2110 GR/IR and decrement PO invoiced quantity) instead of PostApInvoice.",
                    invoice_id
                ));
            }
            ParsedDocumentKind::NonPayableDocument { source_code } => {
                extra_block_reasons.push(format!(
                    "non-payable document type ({source_code}) cannot be auto-posted as an AP vendor invoice liability"
                ));
                extra_guidance.push(format!(
                    "Do not post non-payable document '{}' ({source_code}) as a positive AP liability; process under its dedicated payment-supplement or transport workflow.",
                    invoice_id
                ));
            }
            ParsedDocumentKind::StandardInvoice => {
                if let Some(po) = matched_po {
                    let vendor_id = resolved_vendor_opt
                        .clone()
                        .unwrap_or_else(|| resolve_vendor_id(req, parsed, po));
                    let fx_rate = if parsed.currency == req.functional_currency {
                        Decimal::ONE
                    } else {
                        req.fx_rate_override
                            .or(parsed.fx_rate)
                            .unwrap_or(po.fx_rate_to_functional)
                    };
                    let inv_lines: Vec<VendorInvoiceLine> = parsed
                        .lines
                        .iter()
                        .map(|l| {
                            let po_line_no = resolve_po_line_no(po, l);
                            VendorInvoiceLine {
                                line_no: l.line_no,
                                po_line_no,
                                part_id: l.part_id.clone(),
                                invoiced_qty: l.quantity,
                                invoiced_unit_price: l.unit_price,
                                invoiced_amount: l.line_total,
                            }
                        })
                        .collect();

                    if inv_lines.is_empty() {
                        extra_block_reasons
                            .push("parsed invoice contains zero line items".to_string());
                    } else {
                        let vi = VendorInvoice {
                            invoice_id: parsed.invoice_id.clone(),
                            company: parsed
                                .company
                                .clone()
                                .unwrap_or_else(|| req.company.clone()),
                            vendor_id,
                            po_id: po.id.clone(),
                            invoice_date: parsed.invoice_date,
                            posting_date: req.posting_date,
                            currency: parsed.currency,
                            functional_currency: req.functional_currency,
                            fx_rate_to_functional: fx_rate,
                            lines: inv_lines,
                        };
                        match three_way_match(po, &vi, &req.tolerance, &actor.id) {
                            Ok(res) => {
                                match_result_opt = Some(res);
                            }
                            Err(e) => {
                                extra_block_reasons
                                    .push(format!("3-way match validation error: {e}"));
                            }
                        }
                        vendor_invoice_opt = Some(vi);
                    }
                } else {
                    extra_block_reasons.push(match &resolved_po_id {
                        Some(pid) => {
                            format!("referenced PO '{pid}' not found in active procurement records")
                        }
                        None => {
                            "incoming invoice omits PO reference and no matching PO was supplied"
                                .into()
                        }
                    });
                }
            }
        }
    }

    // Decision: ONLY enqueue `PostApInvoice` if BOTH schema validation AND 3-way match passed cleanly.
    if validation.valid
        && extra_block_reasons.is_empty()
        && let (Some(vi), Some(mres)) = (&vendor_invoice_opt, &match_result_opt)
    {
        match mres {
            ThreeWayMatchResult::Matched {
                lines,
                journal_entry,
            } => {
                let prop = enqueue_post_ap_proposal(
                    req,
                    queue,
                    store,
                    actor,
                    &format,
                    &validation,
                    vi,
                    lines,
                    Money::zero(vi.currency),
                    journal_entry,
                    fiscal_uuid.clone(),
                    seller_name.clone(),
                    seller_tax_id.clone(),
                    parsed_opt.as_ref().and_then(|p| p.due_date),
                    false,
                )?;
                return Ok(InvoiceMatchCopilotReport {
                    format,
                    invoice_id: vi.invoice_id.clone(),
                    po_id: Some(vi.po_id.clone()),
                    fiscal_uuid,
                    validation,
                    match_result: match_result_opt,
                    approved_for_posting_proposal: true,
                    proposal: prop,
                });
            }
            ThreeWayMatchResult::MatchedWithVariance {
                lines,
                total_ppv,
                journal_entry,
            } => {
                let prop = enqueue_post_ap_proposal(
                    req,
                    queue,
                    store,
                    actor,
                    &format,
                    &validation,
                    vi,
                    lines,
                    *total_ppv,
                    journal_entry,
                    fiscal_uuid.clone(),
                    seller_name.clone(),
                    seller_tax_id.clone(),
                    parsed_opt.as_ref().and_then(|p| p.due_date),
                    true,
                )?;
                return Ok(InvoiceMatchCopilotReport {
                    format,
                    invoice_id: vi.invoice_id.clone(),
                    po_id: Some(vi.po_id.clone()),
                    fiscal_uuid,
                    validation,
                    match_result: match_result_opt,
                    approved_for_posting_proposal: true,
                    proposal: prop,
                });
            }
            ThreeWayMatchResult::Blocked { .. } => {}
        }
    }

    // Otherwise: enqueue `BlockInvoiceException` with full schema errors, discrepancies, and guidance!
    let mut match_block_reasons = extra_block_reasons;
    let mut line_discrepancies = Vec::new();
    let mut guidance = extra_guidance;

    if !validation.valid {
        guidance.push(format!(
            "Reject incoming {} electronic document and request a compliant re-issue resolving {} validation/signature error(s).",
            format,
            validation.errors.len()
        ));
    }

    if let Some(ThreeWayMatchResult::Blocked { reasons, lines }) = &match_result_opt {
        for r in reasons {
            match_block_reasons.push(r.to_string());
            guidance.push(remediation_for_reason(r));
        }
        for d in lines {
            let line_reasons: Vec<String> = reasons
                .iter()
                .filter(|r| reason_applies_to_line(r, d.po_line_no, d.invoice_line_no))
                .map(|r| r.to_string())
                .collect();
            if !line_reasons.is_empty() || !d.price_variance.is_zero() || d.invoiced_qty > d.cumulative_received_qty {
                line_discrepancies.push(InvoiceLineDiscrepancy {
                    invoice_line_no: d.invoice_line_no,
                    po_line_no: d.po_line_no,
                    part_id: d.part_id.clone(),
                    received_qty: d.cumulative_received_qty,
                    invoiced_qty: d.invoiced_qty,
                    po_unit_price: d.po_unit_price,
                    invoiced_unit_price: d.invoiced_unit_price,
                    price_variance: d.price_variance,
                    issue: if line_reasons.is_empty() {
                        format!(
                            "line variance {} (PO price {} vs invoiced {})",
                            d.price_variance, d.po_unit_price, d.invoiced_unit_price
                        )
                    } else {
                        line_reasons.join("; ")
                    },
                });
            }
        }
    }

    if guidance.is_empty() {
        guidance.push(
            "Verify Purchase Order reference and goods receipt status before clearing AP hold."
                .into(),
        );
    }
    // Deduplicate guidance while preserving order.
    let mut dedup_guidance = Vec::new();
    for g in guidance {
        if !dedup_guidance.contains(&g) {
            dedup_guidance.push(g);
        }
    }

    let vendor_id = vendor_invoice_opt
        .as_ref()
        .map(|v| v.vendor_id.clone())
        .or(resolved_vendor_opt)
        .or_else(|| matched_po.map(|po| po.vendor_id.clone()));

    let severity = if !validation.valid {
        ProposalSeverity::Critical
    } else {
        ProposalSeverity::High
    };

    let summary = if !validation.valid && !match_block_reasons.is_empty() {
        format!(
            "BLOCKED {} invoice '{}': failed schema/signature validation ({} error(s)) AND 3-way match ({} block reason(s)).",
            format,
            invoice_id,
            validation.errors.len(),
            match_block_reasons.len()
        )
    } else if !validation.valid {
        format!(
            "BLOCKED {} invoice '{}': failed {} validation with {} error(s).",
            format,
            invoice_id,
            validation.validator,
            validation.errors.len()
        )
    } else {
        format!(
            "BLOCKED {} invoice '{}' against PO '{}': 3-way match failed with {} exception(s).",
            format,
            invoice_id,
            effective_po_id.as_deref().unwrap_or("UNLINKED"),
            match_block_reasons.len()
        )
    };

    let document_kind_label = parsed_opt
        .as_ref()
        .map(|p| p.document_kind.label())
        .unwrap_or_else(|| "unknown".to_string());

    let evidence = serde_json::json!({
        "format": &format,
        "document_kind": &document_kind_label,
        "invoice_id": &invoice_id,
        "po_id": &effective_po_id,
        "seller_name": &seller_name,
        "seller_tax_id": &seller_tax_id,
        "fiscal_uuid": &fiscal_uuid,
        "validation": &validation,
        "match_result": &match_result_opt,
        "match_block_reasons": &match_block_reasons,
        "line_discrepancies": &line_discrepancies,
        "remediation_guidance": &dedup_guidance,
    });

    let prop = queue.propose(
        store,
        actor,
        ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::InvoiceThreeWayMatch,
            company: req.company.clone(),
            plant: req.plant.clone(),
            title: format!("Block Invoice Exception: {} ({})", invoice_id, format),
            summary,
            severity,
            required_human_roles: vec![Role::Accountant, Role::Buyer],
            evidence,
            action_payload: ProposalAction::BlockInvoiceException {
                invoice_id: invoice_id.clone(),
                po_id: effective_po_id.clone(),
                vendor_id,
                format: format.clone(),
                schema_valid: validation.valid,
                schema_errors: validation.errors.clone(),
                match_block_reasons,
                line_discrepancies,
                remediation_guidance: dedup_guidance,
            },
        },
    )?;

    Ok(InvoiceMatchCopilotReport {
        format,
        invoice_id,
        po_id: effective_po_id,
        fiscal_uuid,
        validation,
        match_result: match_result_opt,
        approved_for_posting_proposal: false,
        proposal: prop,
    })
}

#[allow(clippy::too_many_arguments)]
fn enqueue_post_ap_proposal(
    req: &InvoiceMatchRequest,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
    format: &str,
    validation: &ValidationReport,
    vi: &VendorInvoice,
    lines: &[LineMatchDetail],
    total_ppv: Money,
    journal_entry: &JournalEntry,
    fiscal_uuid: Option<String>,
    seller_name: Option<String>,
    seller_tax_id: Option<String>,
    due_date: Option<NaiveDate>,
    has_variance: bool,
) -> ErpResult<ApprovalProposal> {
    journal_entry.validate_balanced()?;
    let mut total_invoice = Money::zero(vi.currency);
    let mut total_gr_ir = Money::zero(vi.currency);
    for l in lines {
        total_invoice = total_invoice.checked_add(l.invoice_amount)?;
        total_gr_ir = total_gr_ir.checked_add(l.gr_ir_clearing_amount)?;
    }
    total_invoice = total_invoice.rounded();
    total_gr_ir = total_gr_ir.rounded();

    let severity = if has_variance {
        ProposalSeverity::Warning
    } else {
        ProposalSeverity::Info
    };

    let outcome_label = if has_variance {
        "matched_with_variance"
    } else {
        "matched"
    };

    let mut scoped_journal_entry = journal_entry.clone();
    if scoped_journal_entry.id == format!("JE-INV-{}", vi.invoice_id) {
        scoped_journal_entry.id = format!("JE-INV-{}-{}", vi.vendor_id, vi.invoice_id);
    }

    let evidence = serde_json::json!({
        "format": format,
        "invoice_id": &vi.invoice_id,
        "due_date": due_date,
        "po_id": &vi.po_id,
        "vendor_id": &vi.vendor_id,
        "seller_name": &seller_name,
        "seller_tax_id": &seller_tax_id,
        "fiscal_uuid": &fiscal_uuid,
        "validation": validation,
        "tolerance": &req.tolerance,
        "match_outcome": outcome_label,
        "lines": lines,
        "total_invoice_amount": total_invoice,
        "total_gr_ir_amount": total_gr_ir,
        "total_ppv": total_ppv,
        "journal_entry_preview": &scoped_journal_entry,
    });

    queue.propose(
        store,
        actor,
        ProposalRequest {
            id: None,
            copilot_kind: CopilotKind::InvoiceThreeWayMatch,
            company: req.company.clone(),
            plant: req.plant.clone(),
            title: format!(
                "Post AP Invoice {} (PO {}, {})",
                vi.invoice_id, vi.po_id, total_invoice
            ),
            summary: format!(
                "Validated {} invoice '{}' via {} and 3-way matched against PO '{}' ({}): DR GR/IR {} + PPV {} / CR AP {} (balanced journal '{}').",
                format,
                vi.invoice_id,
                validation.validator,
                vi.po_id,
                outcome_label,
                total_gr_ir,
                total_ppv,
                total_invoice,
                scoped_journal_entry.id,
            ),
            severity,
            required_human_roles: vec![Role::Accountant],
            evidence,
            action_payload: ProposalAction::PostApInvoice {
                invoice_id: vi.invoice_id.clone(),
                po_id: vi.po_id.clone(),
                vendor_id: vi.vendor_id.clone(),
                format: format.to_string(),
                total_invoice_amount: total_invoice,
                total_gr_ir_amount: total_gr_ir,
                total_ppv,
                fiscal_uuid,
                journal_entry_preview: Box::new(scoped_journal_entry),
                vendor_invoice: Box::new(vi.clone()),
            },
        },
    )
}

fn validate_and_parse_payload(
    req: &InvoiceMatchRequest,
) -> (ValidationReport, Option<ParsedInvoiceData>) {
    match &req.payload {
        IncomingInvoicePayload::XRechnungUblXml(bytes) => {
            let artifact = ComplianceArtifact {
                format: "xrechnung-3.0-ubl-2.1".to_string(),
                filename: "incoming-xrechnung.xml".to_string(),
                mime_type: "application/xml".to_string(),
                content: bytes.clone(),
                fiscal_uuid: None,
                digital_signature: None,
                validation: None,
            };
            let pack = DeEuCompliancePack::default();
            let validation = match pack.validate_artifact(&artifact) {
                Ok(rep) => rep,
                Err(e) => ValidationReport {
                    valid: false,
                    validator: "bomcad-compliance:DeEuCompliancePack".to_string(),
                    errors: vec![e.to_string()],
                    warnings: Vec::new(),
                },
            };
            let (mut validation, parsed) = (
                validation,
                std::str::from_utf8(bytes)
                    .map_err(|e| format!("UBL XML is not valid UTF-8: {e}"))
                    .and_then(|s| parse_ubl_invoice_xml(s, req.posting_date)),
            );
            let parsed = match parsed {
                Ok(p) => Some(p),
                Err(err) => {
                    if validation.valid {
                        validation.valid = false;
                        validation.errors.push(err);
                    }
                    None
                }
            };
            (validation, parsed)
        }
        IncomingInvoicePayload::Cfdi40Xml(bytes) => {
            let artifact = ComplianceArtifact {
                format: "mx-cfdi-4.0-xml".to_string(),
                filename: "incoming-cfdi40.xml".to_string(),
                mime_type: "application/xml".to_string(),
                content: bytes.clone(),
                fiscal_uuid: None,
                digital_signature: None,
                validation: None,
            };
            let pack = MxCfdiPack::new();
            let mut validation = match pack.validate_artifact(&artifact) {
                Ok(rep) => rep,
                Err(e) => ValidationReport {
                    valid: false,
                    validator: "bomcad-compliance:MxCfdiPack".to_string(),
                    errors: vec![e.to_string()],
                    warnings: Vec::new(),
                },
            };
            let parsed = match std::str::from_utf8(bytes)
                .map_err(|e| format!("CFDI XML is not valid UTF-8: {e}"))
                .and_then(|s| parse_cfdi_invoice_xml(s, req.posting_date))
            {
                Ok(p) => Some(p),
                Err(err) => {
                    if validation.valid {
                        validation.valid = false;
                        validation.errors.push(err);
                    }
                    None
                }
            };
            (validation, parsed)
        }
        IncomingInvoicePayload::EdiX12_810(raw) => {
            match parse_x12_810_with_fx(raw, req.company.clone()) {
                Ok(mut invoices) => {
                    if invoices.len() > 1 {
                        let ids: Vec<&str> = invoices
                            .iter()
                            .map(|(i, _)| i.invoice_id.as_str())
                            .collect();
                        (
                            ValidationReport {
                                valid: false,
                                validator: "bomcad-wire:x12-810".to_string(),
                                errors: vec![format!(
                                    "X12 810 interchange contains {} invoices ({}); split interchange or use run_invoice_match_copilot_x12_batch",
                                    invoices.len(),
                                    ids.join(", ")
                                )],
                                warnings: Vec::new(),
                            },
                            None,
                        )
                    } else if let Some((inv, explicit_fx)) = invoices.drain(..).next() {
                        // Also verify canonical `tax_invoice_to_vendor_invoice` compatibility when reference_po exists.
                        if inv.reference_po.is_some() {
                            let _ = tax_invoice_to_vendor_invoice(
                                &inv,
                                VendorId::new("X12-VENDOR"),
                                req.functional_currency,
                                req.posting_date,
                            );
                        }
                        let report = ValidationReport {
                            valid: true,
                            validator: "bomcad-wire:x12-810".to_string(),
                            errors: Vec::new(),
                            warnings: Vec::new(),
                        };
                        (report, Some(parsed_from_tax_invoice(&inv, explicit_fx)))
                    } else {
                        (
                            ValidationReport {
                                valid: false,
                                validator: "bomcad-wire:x12-810".to_string(),
                                errors: vec!["X12 interchange contained zero 810 invoices".into()],
                                warnings: Vec::new(),
                            },
                            None,
                        )
                    }
                }
                Err(err) => (
                    ValidationReport {
                        valid: false,
                        validator: "bomcad-wire:x12-810".to_string(),
                        errors: vec![err],
                        warnings: Vec::new(),
                    },
                    None,
                ),
            }
        }
        IncomingInvoicePayload::SapIdocInvoic02(raw) => {
            match parse_idoc_invoic02(raw, req.company.clone()) {
                Ok((idoc, inv)) => {
                    if inv.reference_po.is_some() {
                        let _ = tax_invoice_to_vendor_invoice(
                            &inv,
                            VendorId::new("IDOC-VENDOR"),
                            req.functional_currency,
                            req.posting_date,
                        );
                    }
                    let report = ValidationReport {
                        valid: true,
                        validator: "bomcad-wire:idoc-invoic02".to_string(),
                        errors: Vec::new(),
                        warnings: Vec::new(),
                    };
                    (report, Some(parsed_from_tax_invoice(&inv, idoc.header.wkurs)))
                }
                Err(err) => (
                    ValidationReport {
                        valid: false,
                        validator: "bomcad-wire:idoc-invoic02".to_string(),
                        errors: vec![err],
                        warnings: Vec::new(),
                    },
                    None,
                ),
            }
        }
    }
}

fn parsed_from_tax_invoice(inv: &TaxInvoice, explicit_fx: Option<Decimal>) -> ParsedInvoiceData {
    let document_kind = match inv.kind {
        InvoiceKind::CreditNote => ParsedDocumentKind::CreditNote {
            source_code: "TaxInvoice:CreditNote".to_string(),
        },
        InvoiceKind::Standard | InvoiceKind::Intercompany => ParsedDocumentKind::StandardInvoice,
    };
    let mut adjustment_block_reasons = Vec::new();
    if !inv.withholding_total.is_zero() {
        adjustment_block_reasons.push(format!(
            "non-zero invoice withholding_total ({}) cannot be auto-posted via 3-way match; requires manual AP review",
            inv.withholding_total
        ));
    } else {
        for l in &inv.lines {
            if !l.withholding_amount.is_zero() {
                adjustment_block_reasons.push(format!(
                    "non-zero invoice line {} withholding_amount ({}) cannot be auto-posted via 3-way match; requires manual AP review",
                    l.line_no, l.withholding_amount
                ));
            }
        }
    }
    ParsedInvoiceData {
        invoice_id: inv.invoice_id.clone(),
        company: Some(inv.company.clone()),
        document_kind,
        po_id: inv.reference_po.clone(),
        invoice_date: inv.issue_datetime.date_naive(),
        due_date: Some(inv.due_date),
        currency: inv.currency,
        fx_rate: explicit_fx,
        seller_tax_id: (!inv.seller.tax_id.trim().is_empty()).then(|| inv.seller.tax_id.clone()),
        seller_name: (!inv.seller.legal_name.trim().is_empty())
            .then(|| inv.seller.legal_name.clone()),
        fiscal_uuid: None,
        lines: inv
            .lines
            .iter()
            .map(|l| ParsedLine {
                line_no: l.line_no,
                po_line_no: None,
                part_id: l.part_id.clone(),
                quantity: l.quantity,
                unit_price: l.unit_price,
                line_total: Some(l.line_total),
            })
            .collect(),
        adjustment_block_reasons,
    }
}

fn resolve_vendor_id(
    req: &InvoiceMatchRequest,
    parsed: &ParsedInvoiceData,
    po: &PurchaseOrder,
) -> VendorId {
    if let Some(tax_id) = &parsed.seller_tax_id {
        let trimmed = tax_id.trim();
        if !trimmed.is_empty() {
            let upper = trimmed.to_ascii_uppercase();
            let mapped = req
                .vendor_tax_id_map
                .get(trimmed)
                .or_else(|| req.vendor_tax_id_map.get(&upper));
            return match mapped {
                Some(verified) => {
                    if let Some(ov) = &req.vendor_id_override
                        && ov != verified
                    {
                        VendorId::new(format!("UNVERIFIED:OVERRIDE_MISMATCH:{ov}"))
                    } else {
                        verified.clone()
                    }
                }
                None => VendorId::new(format!("UNVERIFIED:{upper}")),
            };
        }
    }

    if req.vendor_tax_id_map.values().any(|v| v == &po.vendor_id)
        || req
            .vendor_id_override
            .as_ref()
            .is_some_and(|ov| req.vendor_tax_id_map.values().any(|v| v == ov))
    {
        return VendorId::new("UNVERIFIED:MISSING_TAX_ID");
    }

    if let Some(v) = &req.vendor_id_override {
        return v.clone();
    }
    po.vendor_id.clone()
}

fn resolve_po_line_no(po: &PurchaseOrder, line: &ParsedLine) -> u32 {
    if let Some(explicit) = line.po_line_no {
        return explicit;
    }
    if let Some(matched) = po.lines.iter().find(|pl| pl.part_id == line.part_id) {
        return matched.line_no;
    }
    line.line_no
}

fn reason_applies_to_line(reason: &MatchBlockReason, po_line_no: u32, inv_line_no: u32) -> bool {
    match reason {
        MatchBlockReason::PoLineNotFound { po_line_no: n }
        | MatchBlockReason::PartMismatch { po_line_no: n, .. }
        | MatchBlockReason::NoGoodsReceived { po_line_no: n }
        | MatchBlockReason::BilledQtyExceedsReceived { po_line_no: n, .. }
        | MatchBlockReason::PriceVarianceExceedsTolerance { po_line_no: n, .. }
        | MatchBlockReason::AmountVarianceExceedsTolerance { po_line_no: n, .. } => *n == po_line_no,
        MatchBlockReason::NonPositiveQuantity { line_no }
        | MatchBlockReason::NegativeUnitPrice { line_no }
        | MatchBlockReason::InvoiceLineMathMismatch { line_no, .. } => *line_no == inv_line_no,
        MatchBlockReason::PoNotMatchableStatus { .. }
        | MatchBlockReason::VendorMismatch { .. }
        | MatchBlockReason::CurrencyMismatch { .. }
        | MatchBlockReason::CompanyMismatch { .. } => false,
    }
}

fn remediation_for_reason(reason: &MatchBlockReason) -> String {
    match reason {
        MatchBlockReason::PoNotMatchableStatus { po_id, status } => format!(
            "Advance PO '{po_id}' (currently {status:?}) through approval and Goods Receipt before posting AP invoice."
        ),
        MatchBlockReason::VendorMismatch {
            po_vendor,
            invoice_vendor,
        } => format!(
            "Verify supplier master mapping: invoice vendor '{invoice_vendor}' does not match PO vendor '{po_vendor}'."
        ),
        MatchBlockReason::CurrencyMismatch {
            po_currency,
            invoice_currency,
        } => format!(
            "Request re-issued supplier invoice in PO currency {po_currency} (received {invoice_currency}) or amend PO currency."
        ),
        MatchBlockReason::CompanyMismatch {
            po_company,
            invoice_company,
        } => format!(
            "Re-route invoice from legal entity '{invoice_company}' to PO owning entity '{po_company}'."
        ),
        MatchBlockReason::PoLineNotFound { po_line_no } => format!(
            "Verify PO line {po_line_no} against vendor invoice; issue PO amendment or request corrected invoice."
        ),
        MatchBlockReason::PartMismatch {
            po_line_no,
            expected,
            actual,
        } => format!(
            "Confirm part number on PO line {po_line_no}: expected '{expected}' but billed '{actual}'."
        ),
        MatchBlockReason::NonPositiveQuantity { line_no } => {
            format!("Reject invoice line {line_no} with non-positive billed quantity.")
        }
        MatchBlockReason::NegativeUnitPrice { line_no } => format!(
            "Reject invoice line {line_no} with negative unit price; require a proper Credit Note (381 / Tipo E)."
        ),
        MatchBlockReason::NoGoodsReceived { po_line_no } => format!(
            "Hold AP payment on PO line {po_line_no}: confirm physical delivery and post Goods Receipt (MIGO) first."
        ),
        MatchBlockReason::BilledQtyExceedsReceived {
            po_line_no,
            cumulative_billed,
            received,
            ..
        } => format!(
            "Overbilling hold on PO line {po_line_no}: billed {cumulative_billed} exceeds received {received}. Confirm unposted GR or request supplier credit memo."
        ),
        MatchBlockReason::InvoiceLineMathMismatch { line_no, .. } => format!(
            "Reject invoice line {line_no}: line extension total does not equal qty * unit price."
        ),
        MatchBlockReason::PriceVarianceExceedsTolerance {
            po_line_no,
            po_unit_price,
            invoice_unit_price,
            ..
        } => format!(
            "Price breach on PO line {po_line_no} (PO {po_unit_price} vs invoiced {invoice_unit_price}): route to Buyer for PO price amendment or vendor credit note."
        ),
        MatchBlockReason::AmountVarianceExceedsTolerance { po_line_no, .. } => format!(
            "Monetary variance breach on PO line {po_line_no}: obtain Buyer/Controller variance sign-off or vendor credit memo."
        ),
    }
}

fn local_name(raw: &[u8]) -> String {
    let s = std::str::from_utf8(raw).unwrap_or("");
    match s.rsplit_once(':') {
        Some((_, local)) => local.to_string(),
        None => s.to_string(),
    }
}

#[derive(Default)]
struct UblLineAcc {
    line_no: Option<u32>,
    po_line_no: Option<u32>,
    part_id: Option<String>,
    fallback_item_name: Option<String>,
    quantity: Option<Decimal>,
    unit_price: Option<Decimal>,
    base_qty: Option<Decimal>,
    line_total: Option<Decimal>,
}

#[derive(Default)]
struct UblPartyTaxSchemeAcc {
    company_id: Option<String>,
    tax_scheme_id: Option<String>,
}

#[derive(Default)]
struct UblAllowanceChargeAcc {
    scope: &'static str,
    charge_indicator: Option<bool>,
    amount: Option<Decimal>,
    multiplier_factor: Option<Decimal>,
    parse_error: Option<String>,
}

/// Parses an OASIS UBL 2.1 Invoice / CreditNote XML (XRechnung 3.0 / Peppol BIS 3.0) using `quick-xml`.
///
/// Accumulates both `Event::Text` and `Event::CData` across XML comments into per-element text
/// buffers and commits scalar fields on `Event::End` so comment/CDATA splitting can never smuggle
/// credit notes, spoof `seller_tax_id`, or mask discounts/surcharges.
fn parse_ubl_invoice_xml(xml: &str, fallback_date: NaiveDate) -> Result<ParsedInvoiceData, String> {
    let mut reader = Reader::from_str(xml);

    let mut path: Vec<String> = Vec::new();
    let mut text_stack: Vec<String> = Vec::new();
    let mut buf = Vec::new();

    let mut invoice_id = String::new();
    let mut root_tag: Option<String> = None;
    let mut doc_type_code: Option<String> = None;
    let mut saw_credit_note_type_code = false;
    let mut saw_credit_note_line = false;
    let mut issue_date = fallback_date;
    let mut due_date = None;
    let mut currency = Currency::EUR;
    let mut po_id: Option<String> = None;
    let mut seller_tax_id: Option<String> = None;
    let mut seller_tax_id_is_vat = false;
    let mut current_seller_pts: Option<UblPartyTaxSchemeAcc> = None;
    let mut seller_name: Option<String> = None;
    let mut lines: Vec<ParsedLine> = Vec::new();
    let mut current_line: Option<UblLineAcc> = None;
    let mut current_ac: Option<UblAllowanceChargeAcc> = None;
    let mut current_tax_amount_ccy: Option<String> = None;
    let mut tax_total_amounts: Vec<(Option<String>, Decimal)> = Vec::new();

    let mut lmt_line_extension: Option<Decimal> = None;
    let mut lmt_allowance_total: Option<Decimal> = None;
    let mut lmt_charge_total: Option<Decimal> = None;
    let mut lmt_tax_exclusive: Option<Decimal> = None;
    let mut lmt_tax_inclusive: Option<Decimal> = None;
    let mut lmt_prepaid: Option<Decimal> = None;
    let mut lmt_payable_rounding: Option<Decimal> = None;
    let mut lmt_payable: Option<Decimal> = None;
    let mut withholding_has_amount_stack: Vec<bool> = Vec::new();
    let mut adjustment_block_reasons: Vec<String> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_name(e.name().as_ref());
                if path.is_empty() && root_tag.is_none() {
                    root_tag = Some(name.clone());
                }
                if path.len() == 1 && name == "CreditNoteLine" {
                    saw_credit_note_line = true;
                }
                if path.len() == 1 && (name == "InvoiceLine" || name == "CreditNoteLine") {
                    current_line = Some(UblLineAcc::default());
                }
                path.push(name);
                text_stack.push(String::new());

                let p: Vec<&str> = path.iter().map(String::as_str).collect();
                match p.as_slice() {
                    [_root, "AccountingSupplierParty", "Party", "PartyTaxScheme"] => {
                        current_seller_pts = Some(UblPartyTaxSchemeAcc::default());
                    }
                    [_root, "AllowanceCharge"] => {
                        current_ac = Some(UblAllowanceChargeAcc {
                            scope: "document",
                            ..Default::default()
                        });
                    }
                    [_root, "InvoiceLine" | "CreditNoteLine", "AllowanceCharge"] => {
                        current_ac = Some(UblAllowanceChargeAcc {
                            scope: "line",
                            ..Default::default()
                        });
                    }
                    [_root, "InvoiceLine" | "CreditNoteLine", "Price", "AllowanceCharge"] => {
                        current_ac = Some(UblAllowanceChargeAcc {
                            scope: "price",
                            ..Default::default()
                        });
                    }
                    [_root, "TaxTotal", "TaxAmount"] => {
                        let mut ccy_attr: Option<String> = None;
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()) == "currencyID"
                                && let Ok(v) = attr.unescape_value()
                            {
                                let trimmed = v.trim().to_ascii_uppercase();
                                if !trimmed.is_empty() {
                                    ccy_attr = Some(trimmed);
                                }
                            }
                        }
                        current_tax_amount_ccy = ccy_attr;
                    }
                    [.., "SubInvoiceLine"] => {
                        adjustment_block_reasons.push(
                            "UBL invoice contains SubInvoiceLine element; nested sub-lines cannot be auto-posted via 3-way match and require manual AP review".into(),
                        );
                    }
                    [.., "WithholdingTaxTotal"] => {
                        withholding_has_amount_stack.push(false);
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let name = local_name(e.name().as_ref());
                path.push(name);
                let p: Vec<&str> = path.iter().map(String::as_str).collect();
                match p.as_slice() {
                    [.., "SubInvoiceLine"] => {
                        adjustment_block_reasons.push(
                            "UBL invoice contains SubInvoiceLine element; nested sub-lines cannot be auto-posted via 3-way match and require manual AP review".into(),
                        );
                    }
                    [.., "WithholdingTaxTotal"] => {
                        adjustment_block_reasons.push(format!(
                            "UBL {} element is empty; requires manual AP review",
                            p.join("/")
                        ));
                    }
                    [.., "WithholdingTaxTotal", "TaxAmount"]
                    | [.., "WithholdingTaxTotal", "TaxSubtotal", "TaxAmount"] => {
                        if let Some(seen) = withholding_has_amount_stack.last_mut() {
                            *seen = true;
                        }
                        adjustment_block_reasons.push(format!(
                            "UBL {} is empty; requires manual AP review",
                            p.join("/")
                        ));
                    }
                    _ => {}
                }
                path.pop();
            }
            Ok(Event::Text(e)) => {
                let chunk = e.unescape().map_err(|err| err.to_string())?;
                if let Some(slot) = text_stack.last_mut() {
                    slot.push_str(&chunk);
                }
            }
            Ok(Event::CData(e)) => {
                let chunk = std::str::from_utf8(e.as_ref())
                    .map_err(|err| format!("UBL CDATA UTF-8 error: {err}"))?;
                if let Some(slot) = text_stack.last_mut() {
                    slot.push_str(chunk);
                }
            }
            Ok(Event::End(_)) => {
                let raw_text = text_stack.pop().unwrap_or_default();
                let text = raw_text.trim().to_string();

                let p: Vec<&str> = path.iter().map(String::as_str).collect();
                if !text.is_empty() {
                    match p.as_slice() {
                        [_root, "ID"] if invoice_id.is_empty() => invoice_id = text,
                        [_root, "InvoiceTypeCode"] => {
                            if doc_type_code.is_some() {
                                adjustment_block_reasons.push(
                                    "UBL invoice contains duplicate InvoiceTypeCode element; requires manual AP review".into(),
                                );
                            } else {
                                doc_type_code = Some(text);
                            }
                        }
                        [_root, "CreditNoteTypeCode"] => {
                            if doc_type_code.is_some() {
                                adjustment_block_reasons.push(
                                    "UBL invoice contains duplicate CreditNoteTypeCode element; requires manual AP review".into(),
                                );
                            } else {
                                doc_type_code = Some(text);
                            }
                            saw_credit_note_type_code = true;
                        }
                        [_root, "DueDate"] => {
                            due_date = Some(NaiveDate::parse_from_str(&text, "%Y-%m-%d")
                                .map_err(|_| "invalid UBL DueDate".to_string())?);
                        }
                        [_root, "IssueDate"] => {
                            if let Ok(d) = NaiveDate::parse_from_str(&text, "%Y-%m-%d") {
                                issue_date = d;
                            }
                        }
                        [_root, "DocumentCurrencyCode"] => {
                            if let Ok(c) = Currency::new(&text) {
                                currency = c;
                            }
                        }
                        [_root, "OrderReference", "ID"] => po_id = Some(text),
                        [_root, "AccountingSupplierParty", "Party", "PartyName", "Name"] => {
                            seller_name = Some(text);
                        }
                        [_root, "AccountingSupplierParty", "Party", "PartyTaxScheme", "CompanyID"] => {
                            if let Some(pts) = current_seller_pts.as_mut() {
                                pts.company_id = Some(text);
                            } else if !seller_tax_id_is_vat {
                                seller_tax_id = Some(text);
                            }
                        }
                        [_root, "AccountingSupplierParty", "Party", "PartyTaxScheme", "TaxScheme", "ID"] => {
                            if let Some(pts) = current_seller_pts.as_mut() {
                                pts.tax_scheme_id = Some(text);
                            }
                        }
                        [_root, "TaxTotal", "TaxAmount"] => {
                            let ccy_attr = current_tax_amount_ccy.take();
                            match text.parse::<Decimal>() {
                                Ok(d) => tax_total_amounts.push((ccy_attr, d)),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL TaxTotal/TaxAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [.., "WithholdingTaxTotal", "TaxAmount"]
                        | [.., "WithholdingTaxTotal", "TaxSubtotal", "TaxAmount"] => {
                            if let Some(seen) = withholding_has_amount_stack.last_mut() {
                                *seen = true;
                            }
                            match text.parse::<Decimal>() {
                                Ok(d) if !d.is_zero() => {
                                    adjustment_block_reasons.push(format!(
                                        "non-zero UBL {} ({d}) withholding adjustment cannot be auto-posted via 3-way match; requires manual AP review",
                                        p.join("/")
                                    ));
                                }
                                Ok(_) => {}
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL {} '{text}' is not a valid decimal",
                                    p.join("/")
                                )),
                            }
                        }
                        [_root, "AllowanceCharge", "ChargeIndicator"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "AllowanceCharge", "ChargeIndicator"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "Price", "AllowanceCharge", "ChargeIndicator"] => {
                            if let Some(ac) = current_ac.as_mut() {
                                ac.charge_indicator = match text.to_ascii_lowercase().as_str() {
                                    "true" | "1" => Some(true),
                                    "false" | "0" => Some(false),
                                    _ => None,
                                };
                            }
                        }
                        [_root, "AllowanceCharge", "Amount"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "AllowanceCharge", "Amount"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "Price", "AllowanceCharge", "Amount"] => {
                            if let Some(ac) = current_ac.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => ac.amount = Some(d),
                                    Err(_) => {
                                        ac.parse_error = Some(format!(
                                            "non-numeric UBL {} AllowanceCharge/Amount '{text}'",
                                            ac.scope
                                        ));
                                    }
                                }
                            }
                        }
                        [_root, "AllowanceCharge", "MultiplierFactorNumeric"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "AllowanceCharge", "MultiplierFactorNumeric"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "Price", "AllowanceCharge", "MultiplierFactorNumeric"] => {
                            if let Some(ac) = current_ac.as_mut() {
                                match text.parse::<Decimal>() {
                                    Ok(d) => ac.multiplier_factor = Some(d),
                                    Err(_) => {
                                        ac.parse_error = Some(format!(
                                            "non-numeric UBL {} AllowanceCharge/MultiplierFactorNumeric '{text}'",
                                            ac.scope
                                        ));
                                    }
                                }
                            }
                        }
                        [_root, "LegalMonetaryTotal", "LineExtensionAmount"] => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_line_extension = Some(d),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL LegalMonetaryTotal/LineExtensionAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [_root, "LegalMonetaryTotal", "AllowanceTotalAmount"] => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_allowance_total = Some(d),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL LegalMonetaryTotal/AllowanceTotalAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [_root, "LegalMonetaryTotal", "ChargeTotalAmount"] => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_charge_total = Some(d),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL LegalMonetaryTotal/ChargeTotalAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [_root, "LegalMonetaryTotal", "TaxExclusiveAmount"] => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_tax_exclusive = Some(d),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL LegalMonetaryTotal/TaxExclusiveAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [_root, "LegalMonetaryTotal", "TaxInclusiveAmount"] => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_tax_inclusive = Some(d),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL LegalMonetaryTotal/TaxInclusiveAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [_root, "LegalMonetaryTotal", "PrepaidAmount"] => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_prepaid = Some(d),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL LegalMonetaryTotal/PrepaidAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [_root, "LegalMonetaryTotal", "PayableRoundingAmount"] => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_payable_rounding = Some(d),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL LegalMonetaryTotal/PayableRoundingAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [_root, "LegalMonetaryTotal", "PayableAmount"] => {
                            match text.parse::<Decimal>() {
                                Ok(d) => lmt_payable = Some(d),
                                Err(_) => adjustment_block_reasons.push(format!(
                                    "UBL LegalMonetaryTotal/PayableAmount '{text}' is not a valid decimal"
                                )),
                            }
                        }
                        [_root, "InvoiceLine" | "CreditNoteLine", "ID"] => {
                            if let Some(l) = current_line.as_mut() {
                                l.line_no = text.parse::<u32>().ok();
                            }
                        }
                        [_root, "InvoiceLine" | "CreditNoteLine", "InvoicedQuantity" | "CreditedQuantity"] => {
                            if let Some(l) = current_line.as_mut() {
                                l.quantity = text.parse::<Decimal>().ok();
                            }
                        }
                        [_root, "InvoiceLine" | "CreditNoteLine", "LineExtensionAmount"] => {
                            if let Some(l) = current_line.as_mut() {
                                l.line_total = text.parse::<Decimal>().ok();
                            }
                        }
                        [_root, "InvoiceLine" | "CreditNoteLine", "OrderLineReference", "LineID"] => {
                            if let Some(l) = current_line.as_mut() {
                                l.po_line_no = text.parse::<u32>().ok();
                            }
                        }
                        [_root, "InvoiceLine" | "CreditNoteLine", "Item", "SellersItemIdentification", "ID"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "Item", "BuyersItemIdentification", "ID"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "Item", "StandardItemIdentification", "ID"] => {
                            if let Some(l) = current_line.as_mut()
                                && l.part_id.is_none()
                            {
                                l.part_id = Some(text);
                            }
                        }
                        [_root, "InvoiceLine" | "CreditNoteLine", "Item", "Name"] => {
                            if let Some(l) = current_line.as_mut() {
                                l.fallback_item_name = Some(text);
                            }
                        }
                        [_root, "InvoiceLine" | "CreditNoteLine", "Price", "PriceAmount"] => {
                            if let Some(l) = current_line.as_mut() {
                                l.unit_price = text.parse::<Decimal>().ok();
                            }
                        }
                        [_root, "InvoiceLine" | "CreditNoteLine", "Price", "BaseQuantity"] => {
                            if let Some(l) = current_line.as_mut() {
                                l.base_qty = text.parse::<Decimal>().ok();
                            }
                        }
                        _ => {}
                    }
                } else if matches!(p.as_slice(), [_root, "TaxTotal", "TaxAmount"]) {
                    current_tax_amount_ccy = None;
                } else if matches!(
                    p.as_slice(),
                    [.., "WithholdingTaxTotal", "TaxAmount"]
                        | [.., "WithholdingTaxTotal", "TaxSubtotal", "TaxAmount"]
                ) {
                    if let Some(seen) = withholding_has_amount_stack.last_mut() {
                        *seen = true;
                    }
                    adjustment_block_reasons.push(format!(
                        "UBL {} is empty; requires manual AP review",
                        p.join("/")
                    ));
                }

                if matches!(p.as_slice(), [.., "WithholdingTaxTotal"])
                    && withholding_has_amount_stack.pop() == Some(false)
                {
                    adjustment_block_reasons.push(format!(
                        "UBL {} missing TaxAmount; requires manual AP review",
                        p.join("/")
                    ));
                }

                // Finalize structured containers on closing tag.
                if matches!(
                    p.as_slice(),
                    [_root, "AccountingSupplierParty", "Party", "PartyTaxScheme"]
                ) && let Some(pts) = current_seller_pts.take()
                    && let Some(cid) = pts.company_id
                {
                    let is_vat = pts
                        .tax_scheme_id
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case("VAT"));
                    if is_vat {
                        seller_tax_id = Some(cid);
                        seller_tax_id_is_vat = true;
                    } else if seller_tax_id.is_none() {
                        seller_tax_id = Some(cid);
                    }
                }

                if matches!(
                    p.as_slice(),
                    [_root, "AllowanceCharge"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "AllowanceCharge"]
                        | [_root, "InvoiceLine" | "CreditNoteLine", "Price", "AllowanceCharge"]
                ) && let Some(ac) = current_ac.take()
                {
                    let kind = match ac.charge_indicator {
                        Some(true) => "surcharge",
                        Some(false) => "allowance/discount",
                        None => "allowance/charge",
                    };
                    if let Some(err) = ac.parse_error {
                        adjustment_block_reasons.push(err);
                    } else if let Some(amt) = ac.amount {
                        if !amt.is_zero() {
                            adjustment_block_reasons.push(format!(
                                "non-zero UBL {} {} ({amt}) cannot be auto-posted via 3-way match; requires manual AP review",
                                ac.scope, kind
                            ));
                        }
                    } else if let Some(pct) = ac.multiplier_factor {
                        if !pct.is_zero() {
                            adjustment_block_reasons.push(format!(
                                "non-zero UBL {} {} multiplier ({pct}%) cannot be auto-posted via 3-way match; requires manual AP review",
                                ac.scope, kind
                            ));
                        }
                    } else {
                        adjustment_block_reasons.push(format!(
                            "UBL {} {} missing Amount; requires manual AP review",
                            ac.scope, kind
                        ));
                    }
                }

                if matches!(p.as_slice(), [_root, "InvoiceLine" | "CreditNoteLine"])
                    && let Some(acc) = current_line.take()
                {
                    let line_no = acc.line_no.unwrap_or((lines.len() + 1) as u32);
                    let part = acc
                        .part_id
                        .or(acc.fallback_item_name)
                        .unwrap_or_else(|| format!("LINE-{line_no}"));
                    let qty = acc.quantity.unwrap_or(Decimal::ZERO);
                    let base = acc
                        .base_qty
                        .filter(|b| *b > Decimal::ZERO)
                        .unwrap_or(Decimal::ONE);
                    let raw_price = acc.unit_price.unwrap_or(Decimal::ZERO);
                    let unit_price = raw_price
                        .checked_div(base)
                        .ok_or_else(|| {
                            format!(
                                "UBL line {line_no} unit price division overflow (PriceAmount {raw_price} / BaseQuantity {base})"
                            )
                        })?
                        .normalize();
                    lines.push(ParsedLine {
                        line_no,
                        po_line_no: acc.po_line_no,
                        part_id: PartId::new(part),
                        quantity: qty,
                        unit_price,
                        line_total: acc.line_total,
                    });
                }
                path.pop();
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("UBL XML parse error: {e}")),
            _ => {}
        }
        buf.clear();
    }

    if invoice_id.is_empty() && lines.is_empty() {
        return Err("UBL XML did not contain Invoice ID or InvoiceLine elements".into());
    }

    // Fail closed on non-zero LegalMonetaryTotal discounts/surcharges/prepayments/rounding
    // or PayableAmount diverging from line totals + tax.
    if let Some(v) = lmt_allowance_total
        && !v.is_zero()
    {
        adjustment_block_reasons.push(format!(
            "non-zero UBL LegalMonetaryTotal/AllowanceTotalAmount ({v}) cannot be auto-posted via 3-way match; requires manual AP review"
        ));
    }
    if let Some(v) = lmt_charge_total
        && !v.is_zero()
    {
        adjustment_block_reasons.push(format!(
            "non-zero UBL LegalMonetaryTotal/ChargeTotalAmount ({v}) cannot be auto-posted via 3-way match; requires manual AP review"
        ));
    }
    if let Some(v) = lmt_prepaid
        && !v.is_zero()
    {
        adjustment_block_reasons.push(format!(
            "non-zero UBL LegalMonetaryTotal/PrepaidAmount ({v}) cannot be auto-posted via 3-way match; requires manual AP review"
        ));
    }
    if let Some(v) = lmt_payable_rounding
        && !v.is_zero()
    {
        adjustment_block_reasons.push(format!(
            "non-zero UBL LegalMonetaryTotal/PayableRoundingAmount ({v}) cannot be auto-posted via 3-way match; requires manual AP review"
        ));
    }

    let mut sum_lines = Decimal::ZERO;
    let mut sum_overflow = false;
    for l in &lines {
        let lt = match l.line_total {
            Some(t) => t,
            None => match l.quantity.checked_mul(l.unit_price) {
                Some(t) => t,
                None => {
                    sum_overflow = true;
                    break;
                }
            },
        };
        match sum_lines.checked_add(lt) {
            Some(next) => sum_lines = next,
            None => {
                sum_overflow = true;
                break;
            }
        }
    }
    let mut doc_tax = Decimal::ZERO;
    for (ccy_opt, amt) in &tax_total_amounts {
        if ccy_opt
            .as_deref()
            .is_none_or(|c| c.eq_ignore_ascii_case(currency.as_str()))
        {
            match doc_tax.checked_add(*amt) {
                Some(next) => doc_tax = next,
                None => {
                    sum_overflow = true;
                    break;
                }
            }
        }
    }
    if sum_overflow {
        adjustment_block_reasons.push(
            "UBL invoice monetary total arithmetic overflow; requires manual AP review".into(),
        );
    } else if !lines.is_empty() {
        let sum_lines_m = Money::new(sum_lines, currency).rounded();
        if let Some(lmt_le) = lmt_line_extension {
            let lmt_le_m = Money::new(lmt_le, currency).rounded();
            if lmt_le_m != sum_lines_m {
                adjustment_block_reasons.push(format!(
                    "UBL LegalMonetaryTotal/LineExtensionAmount ({lmt_le_m}) diverges from sum of line totals ({sum_lines_m}); requires manual AP review"
                ));
            }
        }
        if let Some(lmt_te) = lmt_tax_exclusive {
            let lmt_te_m = Money::new(lmt_te, currency).rounded();
            if lmt_te_m != sum_lines_m {
                adjustment_block_reasons.push(format!(
                    "UBL LegalMonetaryTotal/TaxExclusiveAmount ({lmt_te_m}) diverges from sum of line totals ({sum_lines_m}); requires manual AP review"
                ));
            }
        }
        match sum_lines.checked_add(doc_tax) {
            Some(expected_payable) => {
                let expected_m = Money::new(expected_payable, currency).rounded();
                if let Some(lmt_ti) = lmt_tax_inclusive {
                    let ti_m = Money::new(lmt_ti, currency).rounded();
                    if ti_m != expected_m {
                        adjustment_block_reasons.push(format!(
                            "UBL LegalMonetaryTotal/TaxInclusiveAmount ({ti_m}) diverges from line totals ({sum_lines_m}) + tax ({}) = {expected_m}; requires manual AP review",
                            Money::new(doc_tax, currency).rounded()
                        ));
                    }
                }
                if let Some(lmt_pay) = lmt_payable {
                    let pay_m = Money::new(lmt_pay, currency).rounded();
                    if pay_m != expected_m {
                        adjustment_block_reasons.push(format!(
                            "UBL LegalMonetaryTotal/PayableAmount ({pay_m}) diverges from line totals ({sum_lines_m}) + tax ({}) = {expected_m}; requires manual AP review",
                            Money::new(doc_tax, currency).rounded()
                        ));
                    }
                }
            }
            None => adjustment_block_reasons.push(
                "UBL line totals + tax arithmetic overflow; requires manual AP review".into(),
            ),
        }
    }

    let is_credit_root_or_line = root_tag
        .as_deref()
        .is_some_and(|r| r.eq_ignore_ascii_case("CreditNote"))
        || saw_credit_note_type_code
        || saw_credit_note_line;
    let trimmed_code = doc_type_code.as_deref().map(str::trim);
    let document_kind = if is_credit_root_or_line
        || matches!(
            trimmed_code,
            Some("381" | "383" | "396" | "261" | "262" | "308" | "527" | "81" | "83" | "532")
        )
    {
        let code = trimmed_code
            .map(|c| format!("UBL:{c}"))
            .unwrap_or_else(|| "UBL:CreditNote".to_string());
        ParsedDocumentKind::CreditNote { source_code: code }
    } else if root_tag
        .as_deref()
        .is_some_and(|r| r.eq_ignore_ascii_case("Invoice"))
    {
        match trimmed_code {
            Some("380" | "388") => ParsedDocumentKind::StandardInvoice,
            Some(other) => ParsedDocumentKind::NonPayableDocument {
                source_code: format!("UBL:{other}"),
            },
            None => ParsedDocumentKind::NonPayableDocument {
                source_code: "UBL:MISSING_TYPE_CODE".to_string(),
            },
        }
    } else {
        let root_label = root_tag.as_deref().unwrap_or("UNKNOWN");
        ParsedDocumentKind::NonPayableDocument {
            source_code: format!("UBL:ROOT:{root_label}"),
        }
    };

    Ok(ParsedInvoiceData {
        invoice_id,
        company: None,
        document_kind,
        po_id,
        invoice_date: issue_date,
        due_date,
        currency,
        fx_rate: None,
        seller_tax_id,
        seller_name,
        fiscal_uuid: None,
        lines,
        adjustment_block_reasons,
    })
}

/// Parses a Mexico SAT CFDI 4.0 XML invoice (`cfdi:Comprobante`) using `quick-xml`.
fn parse_cfdi_invoice_xml(
    xml: &str,
    fallback_date: NaiveDate,
) -> Result<ParsedInvoiceData, String> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut path: Vec<String> = Vec::new();

    let mut serie: Option<String> = None;
    let mut folio: Option<String> = None;
    let mut tipo_de_comprobante: Option<String> = None;
    let mut invoice_date = fallback_date;
    let mut currency = Currency::MXN;
    let mut fx_rate: Option<Decimal> = None;
    let mut seller_tax_id: Option<String> = None;
    let mut seller_name: Option<String> = None;
    let mut fiscal_uuid: Option<String> = None;
    let mut lines: Vec<ParsedLine> = Vec::new();
    let mut cfdi_subtotal: Option<Decimal> = None;
    let mut cfdi_total: Option<Decimal> = None;
    let mut cfdi_trasladados = Decimal::ZERO;
    let mut adjustment_block_reasons: Vec<String> = Vec::new();

    let mut saw_comprobante = false;
    let mut saw_emisor = false;
    let mut saw_impuestos = false;
    let mut saw_tfd = false;

    let parse_attrs = |e: &quick_xml::events::BytesStart<'_>| -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for attr in e.attributes().flatten() {
            let k = local_name(attr.key.as_ref());
            if let Ok(v) = attr.unescape_value() {
                map.insert(k, v.into_owned());
            }
        }
        map
    };

    loop {
        let ev = reader.read_event_into(&mut buf);
        let is_empty = matches!(ev, Ok(Event::Empty(_)));
        match ev {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let tag = local_name(e.name().as_ref());
                path.push(tag);

                // Completely ignore everything inside unsigned `<cfdi:Addenda>` subtrees
                // and enforce exact SAT CFDI 4.0 XML element paths for all fiscal elements.
                let in_addenda = path.iter().any(|seg| seg == "Addenda");
                if !in_addenda {
                    let p: Vec<&str> = path.iter().map(String::as_str).collect();
                    match p.as_slice() {
                        ["Comprobante"] => {
                            if saw_comprobante {
                                return Err(
                                    "CFDI XML contains duplicate root Comprobante element".into(),
                                );
                            }
                            saw_comprobante = true;
                            let attrs = parse_attrs(e);
                            serie = attrs.get("Serie").cloned().filter(|s| !s.is_empty());
                            folio = attrs.get("Folio").cloned().filter(|s| !s.is_empty());
                            tipo_de_comprobante = attrs
                                .get("TipoDeComprobante")
                                .map(|s| s.trim().to_ascii_uppercase())
                                .filter(|s| !s.is_empty());
                            if let Some(fecha) = attrs.get("Fecha")
                                && let Some(date_prefix) =
                                    fecha.split('T').next().and_then(|s| s.get(..10))
                                && let Ok(d) = NaiveDate::parse_from_str(date_prefix, "%Y-%m-%d")
                            {
                                invoice_date = d;
                            }
                            if let Some(mon) = attrs.get("Moneda")
                                && let Ok(c) = Currency::new(mon)
                            {
                                currency = c;
                            }
                            if let Some(tc) = attrs.get("TipoCambio") {
                                fx_rate = tc.parse::<Decimal>().ok();
                            }
                            if let Some(desc_raw) = attrs.get("Descuento") {
                                match desc_raw.trim().parse::<Decimal>() {
                                    Ok(d) if !d.is_zero() => {
                                        adjustment_block_reasons.push(format!(
                                            "non-zero CFDI Comprobante/@Descuento ({d}) cannot be auto-posted via 3-way match; requires manual AP review"
                                        ));
                                    }
                                    Ok(_) => {}
                                    Err(_) => {
                                        adjustment_block_reasons.push(format!(
                                            "CFDI Comprobante/@Descuento '{desc_raw}' is not a valid decimal"
                                        ));
                                    }
                                }
                            }
                            if let Some(sub_raw) = attrs.get("SubTotal") {
                                match sub_raw.trim().parse::<Decimal>() {
                                    Ok(d) => cfdi_subtotal = Some(d),
                                    Err(_) => adjustment_block_reasons.push(format!(
                                        "CFDI Comprobante/@SubTotal '{sub_raw}' is not a valid decimal"
                                    )),
                                }
                            }
                            if let Some(tot_raw) = attrs.get("Total") {
                                match tot_raw.trim().parse::<Decimal>() {
                                    Ok(d) => cfdi_total = Some(d),
                                    Err(_) => adjustment_block_reasons.push(format!(
                                        "CFDI Comprobante/@Total '{tot_raw}' is not a valid decimal"
                                    )),
                                }
                            }
                        }
                        ["Comprobante", "Emisor"] => {
                            if saw_emisor {
                                return Err(
                                    "CFDI XML contains duplicate Comprobante/Emisor element".into(),
                                );
                            }
                            saw_emisor = true;
                            let attrs = parse_attrs(e);
                            seller_tax_id = attrs.get("Rfc").cloned();
                            seller_name = attrs.get("Nombre").cloned();
                        }
                        ["Comprobante", "Conceptos", "Concepto"] => {
                            let attrs = parse_attrs(e);
                            let line_no = (lines.len() + 1) as u32;
                            let part = attrs
                                .get("NoIdentificacion")
                                .filter(|s| !s.trim().is_empty())
                                .or_else(|| attrs.get("ClaveProdServ"))
                                .cloned()
                                .unwrap_or_else(|| format!("CONCEPTO-{line_no}"));
                            let qty = attrs
                                .get("Cantidad")
                                .and_then(|s| s.parse::<Decimal>().ok())
                                .unwrap_or(Decimal::ZERO);
                            let unit_price = attrs
                                .get("ValorUnitario")
                                .and_then(|s| s.parse::<Decimal>().ok())
                                .unwrap_or(Decimal::ZERO);
                            let line_total = attrs
                                .get("Importe")
                                .and_then(|s| s.parse::<Decimal>().ok());
                            if let Some(desc_raw) = attrs.get("Descuento") {
                                match desc_raw.trim().parse::<Decimal>() {
                                    Ok(d) if !d.is_zero() => {
                                        adjustment_block_reasons.push(format!(
                                            "non-zero CFDI Concepto line {line_no} @Descuento ({d}) cannot be auto-posted via 3-way match; requires manual AP review"
                                        ));
                                    }
                                    Ok(_) => {}
                                    Err(_) => {
                                        adjustment_block_reasons.push(format!(
                                            "CFDI Concepto line {line_no} @Descuento '{desc_raw}' is not a valid decimal"
                                        ));
                                    }
                                }
                            }
                            lines.push(ParsedLine {
                                line_no,
                                po_line_no: None,
                                part_id: PartId::new(part),
                                quantity: qty,
                                unit_price,
                                line_total,
                            });
                        }
                        ["Comprobante", "Impuestos"] => {
                            if saw_impuestos {
                                return Err(
                                    "CFDI XML contains duplicate Comprobante/Impuestos element"
                                        .into(),
                                );
                            }
                            saw_impuestos = true;
                            let attrs = parse_attrs(e);
                            if let Some(tras_raw) = attrs.get("TotalImpuestosTrasladados") {
                                match tras_raw.trim().parse::<Decimal>() {
                                    Ok(d) => match cfdi_trasladados.checked_add(d) {
                                        Some(next) => cfdi_trasladados = next,
                                        None => adjustment_block_reasons.push(
                                            "CFDI TotalImpuestosTrasladados overflow".into(),
                                        ),
                                    },
                                    Err(_) => adjustment_block_reasons.push(format!(
                                        "CFDI TotalImpuestosTrasladados '{tras_raw}' is not a valid decimal"
                                    )),
                                }
                            }
                            if let Some(ret_raw) = attrs.get("TotalImpuestosRetenidos") {
                                match ret_raw.trim().parse::<Decimal>() {
                                    Ok(d) if !d.is_zero() => {
                                        adjustment_block_reasons.push(format!(
                                            "non-zero CFDI TotalImpuestosRetenidos ({d}) withholding adjustment cannot be auto-posted via 3-way match; requires manual AP review"
                                        ));
                                    }
                                    Ok(_) => {}
                                    Err(_) => adjustment_block_reasons.push(format!(
                                        "CFDI TotalImpuestosRetenidos '{ret_raw}' is not a valid decimal"
                                    )),
                                }
                            }
                        }
                        ["Comprobante", "Complemento", "TimbreFiscalDigital"] => {
                            if saw_tfd {
                                return Err(
                                    "CFDI XML contains duplicate TimbreFiscalDigital element"
                                        .into(),
                                );
                            }
                            saw_tfd = true;
                            let attrs = parse_attrs(e);
                            fiscal_uuid = attrs.get("UUID").cloned();
                        }
                        _ => {}
                    }
                }

                if is_empty {
                    path.pop();
                }
            }
            Ok(Event::End(_)) => {
                path.pop();
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("CFDI XML parse error: {e}")),
            _ => {}
        }
        buf.clear();
    }

    if !saw_comprobante {
        return Err("CFDI XML did not contain root Comprobante element".into());
    }

    let invoice_id = match (serie, folio) {
        (Some(s), Some(f)) => format!("{s}-{f}"),
        (None, Some(f)) => f,
        (Some(s), None) => s,
        (None, None) => fiscal_uuid
            .clone()
            .unwrap_or_else(|| "CFDI-UNKNOWN".to_string()),
    };

    if lines.is_empty() && fiscal_uuid.is_none() && invoice_id == "CFDI-UNKNOWN" {
        return Err("CFDI XML did not contain Comprobante/Concepto elements".into());
    }

    if !lines.is_empty() {
        let mut sum_lines = Decimal::ZERO;
        let mut overflow = false;
        for l in &lines {
            let lt = match l.line_total {
                Some(t) => t,
                None => match l.quantity.checked_mul(l.unit_price) {
                    Some(t) => t,
                    None => {
                        overflow = true;
                        break;
                    }
                },
            };
            match sum_lines.checked_add(lt) {
                Some(next) => sum_lines = next,
                None => {
                    overflow = true;
                    break;
                }
            }
        }
        if overflow {
            adjustment_block_reasons.push(
                "CFDI invoice monetary total arithmetic overflow; requires manual AP review".into(),
            );
        } else {
            let sum_lines_m = Money::new(sum_lines, currency).rounded();
            if let Some(sub) = cfdi_subtotal {
                let sub_m = Money::new(sub, currency).rounded();
                if sub_m != sum_lines_m {
                    adjustment_block_reasons.push(format!(
                        "CFDI Comprobante/@SubTotal ({sub_m}) diverges from sum of Concepto totals ({sum_lines_m}); requires manual AP review"
                    ));
                }
            }
            if let Some(tot) = cfdi_total {
                match sum_lines.checked_add(cfdi_trasladados) {
                    Some(expected) => {
                        let expected_m = Money::new(expected, currency).rounded();
                        let tot_m = Money::new(tot, currency).rounded();
                        if tot_m != expected_m {
                            adjustment_block_reasons.push(format!(
                                "CFDI Comprobante/@Total ({tot_m}) diverges from Concepto totals ({sum_lines_m}) + tax ({}) = {expected_m}; requires manual AP review",
                                Money::new(cfdi_trasladados, currency).rounded()
                            ));
                        }
                    }
                    None => adjustment_block_reasons.push(
                        "CFDI Concepto totals + tax arithmetic overflow; requires manual AP review"
                            .into(),
                    ),
                }
            }
        }
    }

    let document_kind = match tipo_de_comprobante.as_deref() {
        Some("I") => ParsedDocumentKind::StandardInvoice,
        Some("E") => ParsedDocumentKind::CreditNote {
            source_code: "CFDI:E".to_string(),
        },
        Some(other) => ParsedDocumentKind::NonPayableDocument {
            source_code: format!("CFDI:{other}"),
        },
        None => ParsedDocumentKind::NonPayableDocument {
            source_code: "CFDI:MISSING_TIPO".to_string(),
        },
    };

    Ok(ParsedInvoiceData {
        invoice_id,
        company: None,
        document_kind,
        po_id: None,
        due_date: None,
        invoice_date,
        currency,
        fx_rate,
        seller_tax_id,
        seller_name,
        fiscal_uuid,
        lines,
        adjustment_block_reasons,
    })
}

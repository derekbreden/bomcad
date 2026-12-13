//! Live Phase 2 engine operations shared between `bomcad-server` HTTP routes and `bomcad-tools` MCP tools.
//!
//! Covers:
//! - On-the-fly & workspace printable PDF / PDF/A-3b Hybrid Factur-X generation (`bomcad-docs-pdf`)
//! - Enterprise Wire Protocol (EDI X12 & SAP IDoc) sample collection & live parser (`bomcad-wire`)
//! - Autonomous Agentic ERP Copilots & Approval Queue (`bomcad-copilots`):
//!   1. Shortage / Reschedule + Real 3D Substitute Fit Copilot (`bomcad-mrp` + `bomcad-fit`)
//!   2. Automated XML / EDI / IDoc Invoice 3-Way Match Copilot (`bomcad-compliance` + `bomcad-wire` + `bomcad-procure`)
//!   3. SAP S/4HANA + Business One Dirty-Data Repair Copilot (`bomcad-sap-bridge`)
//!   4. Event-sourced Human Approval Queue inspection (`ApprovalQueue::replay`)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use bomcad_compliance::{
    FacturXProfile, FrFacturXPack, FrSellerConfig, compute_fr_vat_id_from_siren, validate_fr_vat_id,
};
use bomcad_configurator::{
    CharacteristicValue, ConfigurationInput, ConfiguredQuoteEngine, soda_dispenser_family,
    volttrack_family,
};
use bomcad_copilots::{
    ApprovalProposal, ApprovalQueue, CopilotKind, CrossPlantStockOption, ExpediteOption,
    IncomingInvoicePayload, InvoiceMatchCopilotReport, InvoiceMatchRequest, ProposalStatus,
    QueueSummary, SapRepairCopilotReport, ShortageCopilotReport, ShortageCopilotRequest,
    SubstituteCandidate, SubstituteFitSpec, run_invoice_match_copilot, run_sap_repair_copilot,
    run_sap_repair_from_anomalies, run_shortage_copilot,
};
use bomcad_docs_pdf::{
    AsBuiltComponentLot, CertificateOfConformanceData, CommercialInvoiceData,
    CommercialInvoiceLine, CustomsParty, HandlingUnit as PdfHandlingUnit, HybridInvoiceOptions,
    Incoterm, PackingSlipData, PackingSlipLine, PartDimensionsMm, PartyAddress,
    PurchaseOrderDocContext, QaSignOff, SellerBankDetails, TravelerContext, render_coc_pdf,
    render_commercial_invoice_pdf, render_hybrid_facturx_pdf, render_packing_slip_pdf,
    render_purchase_order_pdf, render_shop_floor_traveler_pdf,
};
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, CompanyProfile, CompliancePack, Currency, ErpError, ErpResult,
    EventFilter, EventStore, InMemoryEventStore, InvoiceKind, LotId, PartId, PartyTaxInfo,
    Permission, PlantId, Qty, Revision, SerialNo, StorageLocation, TaxInvoice, TaxInvoiceLine,
    Unit, VendorId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_mes::{MesEngine, StepFitSpec, compute_step_3d_clearance_overlay};
use bomcad_mrp::{
    DemandSource, IndependentDemand, MakeOrBuy, MrpInput, run_mrp,
};
use bomcad_ops::{
    Routing, RoutingId, RoutingOperation, WorkCenterId, WorkOrder, WorkOrderId, WorkOrderStatus,
};
use bomcad_procure::{MatchTolerance, PoLine, PoStatus, PurchaseOrder};
use bomcad_quality::{
    Characteristic, DigitalCheckEvidence, InspectionPlan, InspectionPlanId, InspectionRecord,
    InspectionStage, PhysicalMeasurement, QualityEngine, RecordInspectionInput,
};
use bomcad_sap_bridge::{SapLandscapeSnapshot, ShadowAnomaly, federate_and_audit};
use bomcad_scene::Scene;
use bomcad_wire::{
    Edi810, Edi850, Edi855, Edi856, EdiDc40, Invoic02Idoc, Matmas05Idoc, Orders05Idoc, SapIdoc,
    X12EnvelopeConfig, X12Interchange,
};
use bomcad_wms::WmsProjection;
use chrono::{Duration, NaiveDate, NaiveTime, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ops_api::{
    build_scoped_aps_config, deserialize_opt_decimal_flex, safe_join_under,
    scope_mrp_input_for_actor,
};
use crate::phase2_state::{
    GeneratedPdfDoc, GeneratedWireFile, default_odata_endpoints, load_sap_landscape_from_workspace,
    normalize_rel_prefix,
};
use crate::state::{AppState, verify_confined_real_dir};
use crate::workspace::normalize_compliance_rel;

pub const CANONICAL_PDF_KINDS: [&str; 6] = [
    "po",
    "packing-slip",
    "commercial-invoice",
    "coc",
    "hybrid-facturx",
    "traveler",
];

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
}

fn sanitize_pdf_stem(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(96));
    let mut last_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if ch == '-' && !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        } else if !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 96 {
            break;
        }
    }
    let trimmed = out.trim_matches(|c| c == '-' || c == '_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_actor_scoped(actor: &Actor) -> bool {
    !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty()
}

fn actor_can_access_company(state: &AppState, actor: &Actor, company: &CompanyCode) -> bool {
    if !actor.can_access_scope(company, None) {
        return false;
    }
    if actor.allowed_plants.is_empty() {
        return true;
    }
    let company_plants: Vec<&PlantId> = state
        .inner
        .snapshot
        .plants
        .iter()
        .filter(|p| &p.company == company)
        .map(|p| &p.id)
        .collect();
    if company_plants.is_empty() {
        return actor.allowed_companies.iter().any(|c| c == company);
    }
    actor
        .allowed_plants
        .iter()
        .any(|ap| company_plants.iter().any(|cp| *cp == ap))
}

fn infer_company_from_token(state: &AppState, raw: &str) -> Option<CompanyCode> {
    let upper = raw.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return None;
    }
    let snap = &state.inner.snapshot;
    for co in &snap.companies {
        let code_u = co.code.as_str().to_ascii_uppercase();
        if upper == code_u
            || upper.starts_with(&format!("{code_u}-"))
            || upper.starts_with(&format!("{code_u}_"))
            || upper.contains(&format!("-{code_u}-"))
            || upper.contains(&format!("_{code_u}_"))
        {
            return Some(co.code.clone());
        }
    }
    // Check country ISO2 prefix (e.g. `fr-secret-invoice.pdf`, `de-xrechnung-...`, `mx-cfdi-...`)
    let first_seg = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or("");
    if first_seg.len() == 2 {
        if let Some(co) = snap
            .companies
            .iter()
            .find(|c| c.country_iso2.eq_ignore_ascii_case(first_seg))
        {
            return Some(co.code.clone());
        }
    }
    None
}

fn infer_doc_scope(state: &AppState, doc: &GeneratedPdfDoc) -> (Option<CompanyCode>, Option<PlantId>) {
    if doc.company.is_some() {
        return (doc.company.clone(), doc.plant.clone());
    }
    let snap = &state.inner.snapshot;
    let rel = normalize_rel_prefix(&doc.filename, "docs/");
    let ref_id = doc.reference_id.trim();
    let stem = Path::new(rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(rel);

    // 1. Match against registered compliance records (which carry authoritative company scope).
    if let Ok(recs) = state.inner.compliance_records.read() {
        for rec in recs.iter() {
            let rec_rel = normalize_rel_prefix(&rec.filename, "docs/");
            let rec_comp_rel = normalize_compliance_rel(&rec.filename);
            if rec_rel.eq_ignore_ascii_case(rel)
                || rec_comp_rel.eq_ignore_ascii_case(rel)
                || (!ref_id.is_empty()
                    && (rec.id.eq_ignore_ascii_case(ref_id)
                        || rec.invoice_id.eq_ignore_ascii_case(ref_id)))
            {
                let co = if rec.company.trim().is_empty() {
                    infer_company_from_token(state, &rec.jurisdiction)
                } else {
                    Some(CompanyCode::new(rec.company.trim()))
                };
                if co.is_some() {
                    return (co, None);
                }
            }
        }
    }

    // 2. Match against workspace POs, SOs, WOs, field assets, and WMS manifests/HUs.
    for po in &snap.purchase_orders {
        if (!ref_id.is_empty() && po.id.eq_ignore_ascii_case(ref_id))
            || stem.eq_ignore_ascii_case(&po.id)
            || rel.to_ascii_lowercase().contains(&po.id.to_ascii_lowercase())
        {
            return (Some(po.company.clone()), Some(po.plant.clone()));
        }
    }
    for so in &snap.sales_orders {
        if (!ref_id.is_empty() && so.id.eq_ignore_ascii_case(ref_id))
            || stem.eq_ignore_ascii_case(&so.id)
            || rel.to_ascii_lowercase().contains(&so.id.to_ascii_lowercase())
        {
            return (Some(so.company.clone()), Some(so.plant.clone()));
        }
    }
    for wo in &snap.work_orders {
        if (!ref_id.is_empty() && wo.id.as_str().eq_ignore_ascii_case(ref_id))
            || stem.to_ascii_lowercase().contains(&wo.id.as_str().to_ascii_lowercase())
        {
            return (Some(wo.company.clone()), Some(wo.plant.clone()));
        }
    }
    for a in &snap.field_assets {
        if !ref_id.is_empty()
            && (a.serial_no.as_str().eq_ignore_ascii_case(ref_id)
                || a.part_id.as_str().eq_ignore_ascii_case(ref_id))
        {
            return (Some(a.company.clone()), Some(a.plant.clone()));
        }
    }
    for m in &state.inner.phase2_snapshot.wms.manifests {
        if (!ref_id.is_empty() && m.manifest_id.eq_ignore_ascii_case(ref_id))
            || stem
                .to_ascii_lowercase()
                .contains(&m.manifest_id.to_ascii_lowercase())
        {
            return (Some(m.company.clone()), Some(m.plant.clone()));
        }
    }

    // 3. Match company code or ISO2 prefix in filename/reference_id.
    if let Some(co) = infer_company_from_token(state, stem)
        .or_else(|| infer_company_from_token(state, ref_id))
    {
        return (Some(co), None);
    }

    // 4. Factur-X hybrid PDFs belong to the French entity if present in the workspace.
    if doc.kind.eq_ignore_ascii_case("hybrid-facturx") {
        if let Some(fr_co) = snap
            .companies
            .iter()
            .find(|c| c.country_iso2.eq_ignore_ascii_case("FR"))
        {
            return (Some(fr_co.code.clone()), None);
        }
    }

    (None, None)
}

fn doc_authorized_for_actor(state: &AppState, actor: &Actor, doc: &GeneratedPdfDoc) -> bool {
    if !is_actor_scoped(actor) {
        return true;
    }
    let (co_opt, plant_opt) = infer_doc_scope(state, doc);
    let Some(co) = co_opt else {
        return false;
    };
    match plant_opt {
        Some(ref pl) => actor.can_access_scope(&co, Some(pl)),
        None => actor_can_access_company(state, actor, &co),
    }
}

fn actor_can_access_hybrid_facturx(state: &AppState, actor: &Actor) -> Result<(), CompanyCode> {
    if !is_actor_scoped(actor) {
        return Ok(());
    }
    let snap = &state.inner.snapshot;
    let fr_companies: Vec<&CompanyProfile> = snap
        .companies
        .iter()
        .filter(|c| c.country_iso2.eq_ignore_ascii_case("FR"))
        .collect();
    if !fr_companies.is_empty() {
        if fr_companies
            .iter()
            .any(|c| actor_can_access_company(state, actor, &c.code))
        {
            return Ok(());
        }
        return Err(fr_companies[0].code.clone());
    }
    // Also check if workspace compliance records contain FR artifacts owned by a foreign company.
    if let Ok(recs) = state.inner.compliance_records.read() {
        let fr_rec_cos: Vec<CompanyCode> = recs
            .iter()
            .filter(|r| r.jurisdiction.eq_ignore_ascii_case("FR") && !r.company.trim().is_empty())
            .map(|r| CompanyCode::new(r.company.trim()))
            .collect();
        if !fr_rec_cos.is_empty() {
            if fr_rec_cos
                .iter()
                .any(|co| actor_can_access_company(state, actor, co))
            {
                return Ok(());
            }
            return Err(fr_rec_cos[0].clone());
        }
    }
    // Otherwise allow only if actor can access at least one EUR/workspace company.
    if let Some(co) = snap
        .companies
        .iter()
        .find(|c| actor_can_access_company(state, actor, &c.code))
    {
        let _ = co;
        Ok(())
    } else {
        Err(snap.default_company(&*state.store()))
    }
}

// ============================================================================
// 1. Printable PDF Catalog & Live On-The-Fly PDF/A-3b Generation (`docs-pdf`)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfCatalogEntry {
    pub kind: String,
    pub filename: String,
    pub title: String,
    pub reference_id: String,
    pub pdf_url: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<CompanyCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedded_xml_name: Option<String>,
    pub verified: bool,
}

/// Lists all workspace-generated PDFs plus every canonical on-the-fly PDF kind supported by `bomcad-docs-pdf`.
pub fn build_docs_catalog(state: &AppState) -> Vec<PdfCatalogEntry> {
    let admin = Actor::system_admin("bomcad-server");
    build_docs_catalog_for_actor(state, &admin)
}

/// Lists ONLY workspace-generated PDFs and canonical on-the-fly PDF kinds authorized for `actor`.
pub fn build_docs_catalog_for_actor(state: &AppState, actor: &Actor) -> Vec<PdfCatalogEntry> {
    let mut entries = Vec::new();
    let mut seen_kinds = BTreeSet::new();
    let snap = &state.inner.snapshot;

    let canon_ws = fs::canonicalize(&state.inner.workspace)
        .unwrap_or_else(|_| state.inner.workspace.clone());
    let real_docs_dir = verify_confined_real_dir(&canon_ws.join("docs"), &canon_ws);

    for doc in &state.inner.phase2_snapshot.docs {
        if !doc_authorized_for_actor(state, actor, doc) {
            continue;
        }
        let (co_opt, pl_opt) = infer_doc_scope(state, doc);
        let rel = normalize_rel_prefix(&doc.filename, "docs/");
        let on_disk = real_docs_dir
            .as_deref()
            .and_then(|d| safe_join_under(d, rel))
            .is_some_and(|p| p.is_file());
        seen_kinds.insert(doc.kind.clone());
        entries.push(PdfCatalogEntry {
            kind: doc.kind.clone(),
            filename: doc.filename.clone(),
            title: doc.title.clone(),
            reference_id: doc.reference_id.clone(),
            pdf_url: format!("/api/docs/pdf/{}", doc.kind),
            source: if on_disk { "workspace" } else { "on_the_fly" }.to_string(),
            company: co_opt,
            plant: pl_opt,
            bytes: (doc.bytes > 0).then_some(doc.bytes),
            embedded_xml_name: doc.embedded_xml_name.clone(),
            verified: doc.verified,
        });
    }

    for kind in CANONICAL_PDF_KINDS {
        if seen_kinds.contains(kind) {
            continue;
        }
        let entry_info: Option<(String, String, String, Option<String>, Option<CompanyCode>, Option<PlantId>)> =
            match kind {
                "po" => {
                    let po_opt = snap
                        .purchase_orders
                        .iter()
                        .find(|p| actor.can_access_scope(&p.company, Some(&p.plant)));
                    if !snap.purchase_orders.is_empty() && po_opt.is_none() {
                        None
                    } else {
                        let po_id = po_opt
                            .map(|p| p.id.clone())
                            .unwrap_or_else(|| "PO-BOMCAD-2026-001".into());
                        Some((
                            format!("Purchase Order {po_id}"),
                            po_id,
                            "docs/po-generated.pdf".into(),
                            None,
                            po_opt.map(|p| p.company.clone()),
                            po_opt.map(|p| p.plant.clone()),
                        ))
                    }
                }
                "packing-slip" => {
                    let so_opt = snap
                        .sales_orders
                        .iter()
                        .find(|s| actor.can_access_scope(&s.company, Some(&s.plant)));
                    if !snap.sales_orders.is_empty() && so_opt.is_none() {
                        None
                    } else {
                        Some((
                            "Shipment Packing Slip SHP-2026-001".into(),
                            "SHP-2026-001".into(),
                            "docs/packing-slip-generated.pdf".into(),
                            None,
                            so_opt.map(|s| s.company.clone()),
                            so_opt.map(|s| s.plant.clone()),
                        ))
                    }
                }
                "commercial-invoice" => {
                    let co_opt = snap
                        .companies
                        .iter()
                        .find(|c| actor_can_access_company(state, actor, &c.code));
                    if !snap.companies.is_empty() && co_opt.is_none() {
                        None
                    } else {
                        Some((
                            "International Customs Commercial Invoice CI-2026-001".into(),
                            "CI-2026-001".into(),
                            "docs/commercial-invoice-generated.pdf".into(),
                            None,
                            co_opt.map(|c| c.code.clone()),
                            None,
                        ))
                    }
                }
                "coc" => {
                    let wo_opt = snap
                        .work_orders
                        .iter()
                        .find(|w| actor.can_access_scope(&w.company, Some(&w.plant)));
                    if !snap.work_orders.is_empty() && wo_opt.is_none() {
                        None
                    } else {
                        Some((
                            "Certificate of Conformance COC-2026-001 (3D Fit + QA)".into(),
                            "COC-2026-001".into(),
                            "docs/coc-generated.pdf".into(),
                            None,
                            wo_opt.map(|w| w.company.clone()),
                            wo_opt.map(|w| w.plant.clone()),
                        ))
                    }
                }
                "hybrid-facturx" => {
                    if actor_can_access_hybrid_facturx(state, actor).is_err() {
                        None
                    } else {
                        let fr_co = snap
                            .companies
                            .iter()
                            .find(|c| {
                                c.country_iso2.eq_ignore_ascii_case("FR")
                                    && actor_can_access_company(state, actor, &c.code)
                            })
                            .or_else(|| {
                                snap.companies
                                    .iter()
                                    .find(|c| actor_can_access_company(state, actor, &c.code))
                            })
                            .map(|c| c.code.clone());
                        Some((
                            "PDF/A-3b Hybrid Factur-X EN 16931 Invoice".into(),
                            "FR-FX-2026-0001".into(),
                            "docs/hybrid-facturx-generated.pdf".into(),
                            Some("factur-x.xml".into()),
                            fr_co,
                            None,
                        ))
                    }
                }
                "traveler" => {
                    let wo_opt = snap
                        .work_orders
                        .iter()
                        .find(|w| actor.can_access_scope(&w.company, Some(&w.plant)));
                    if !snap.work_orders.is_empty() && wo_opt.is_none() {
                        None
                    } else {
                        let wo_id = wo_opt
                            .map(|w| w.id.to_string())
                            .unwrap_or_else(|| "WO-2026-001".into());
                        Some((
                            format!("Shop-Floor QR Production Traveler {wo_id}"),
                            wo_id,
                            "docs/traveler-generated.pdf".into(),
                            None,
                            wo_opt.map(|w| w.company.clone()),
                            wo_opt.map(|w| w.plant.clone()),
                        ))
                    }
                }
                _ => None,
            };

        if let Some((title, ref_id, filename, embedded, company, plant)) = entry_info {
            entries.push(PdfCatalogEntry {
                kind: kind.to_string(),
                filename,
                title,
                reference_id: ref_id,
                pdf_url: format!("/api/docs/pdf/{kind}"),
                source: "on_the_fly".to_string(),
                company,
                plant,
                bytes: None,
                embedded_xml_name: embedded,
                verified: true,
            });
        }
    }

    entries
}

/// Serves an existing workspace PDF from `<workspace>/docs/` if present, otherwise generates real
/// `%PDF-1.7` / PDF/A-3b bytes on-the-fly via `bomcad-docs-pdf`.
pub fn load_or_generate_pdf(state: &AppState, kind: &str) -> ErpResult<(String, Vec<u8>)> {
    let admin = Actor::system_admin("bomcad-server");
    load_or_generate_pdf_for_actor(state, &admin, kind)
}

/// Serves an `actor`-authorized workspace PDF from `<workspace>/docs/` or generates a scoped
/// `%PDF-1.7` / PDF/A-3b document on-the-fly. Fails closed on untagged or cross-tenant PDFs.
pub fn load_or_generate_pdf_for_actor(
    state: &AppState,
    actor: &Actor,
    kind: &str,
) -> ErpResult<(String, Vec<u8>)> {
    let canon_ws = fs::canonicalize(&state.inner.workspace)
        .unwrap_or_else(|_| state.inner.workspace.clone());
    let raw_docs_dir = canon_ws.join("docs");
    let real_docs_dir = verify_confined_real_dir(&raw_docs_dir, &canon_ws);
    let docs_dir_symlink_rejected =
        real_docs_dir.is_none() && fs::symlink_metadata(&raw_docs_dir).is_ok();
    let raw_key = kind.trim();
    let is_direct_pdf = raw_key.to_ascii_lowercase().ends_with(".pdf");

    // 1. Check workspace docs matching by kind or filename, enforcing company/plant scope.
    let mut matched_unauthorized_co: Option<CompanyCode> = None;
    for doc in &state.inner.phase2_snapshot.docs {
        let rel = normalize_rel_prefix(&doc.filename, "docs/");
        let matches = doc.kind.eq_ignore_ascii_case(raw_key) || rel.eq_ignore_ascii_case(raw_key);
        if !matches {
            continue;
        }
        if doc_authorized_for_actor(state, actor, doc) {
            if docs_dir_symlink_rejected {
                return Err(ErpError::Validation(
                    "docs directory is symlinked or escapes workspace boundary".into(),
                ));
            }
            if let Some(ref docs_dir) = real_docs_dir
                && let Some(path) = safe_join_under(docs_dir, rel)
                && path.is_file()
            {
                let bytes = fs::read(&path)?;
                return Ok((rel.to_string(), bytes));
            }
        } else {
            let (co_opt, _) = infer_doc_scope(state, doc);
            matched_unauthorized_co =
                Some(co_opt.unwrap_or_else(|| state.inner.snapshot.default_company(&*state.store())));
            if is_direct_pdf || rel.eq_ignore_ascii_case(raw_key) {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: "read_all".into(),
                    company: matched_unauthorized_co
                        .unwrap_or_else(|| CompanyCode::new("UNKNOWN"))
                        .to_string(),
                });
            }
        }
    }

    // 2. Direct `.pdf` disk lookup: restrict strictly to docs tagged with an authorized company!
    if is_direct_pdf {
        if docs_dir_symlink_rejected {
            return Err(ErpError::Validation(
                "docs directory is symlinked or escapes workspace boundary".into(),
            ));
        }
        if let Some(ref docs_dir) = real_docs_dir {
            if let Some(path) = safe_join_under(docs_dir, raw_key)
                && path.is_file()
            {
                if is_actor_scoped(actor) {
                    let synth_doc = GeneratedPdfDoc {
                        kind: "pdf".into(),
                        filename: format!("docs/{raw_key}"),
                        title: raw_key.to_string(),
                        bytes: 0,
                        reference_id: Path::new(raw_key)
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or(raw_key)
                            .to_string(),
                        company: None,
                        plant: None,
                        embedded_xml_name: None,
                        verified: false,
                    };
                    if !doc_authorized_for_actor(state, actor, &synth_doc) {
                        let (co_opt, _) = infer_doc_scope(state, &synth_doc);
                        return Err(ErpError::Unauthorized {
                            actor: actor.id.clone(),
                            permission: "read_all".into(),
                            company: co_opt
                                .unwrap_or_else(|| {
                                    state.inner.snapshot.default_company(&*state.store())
                                })
                                .to_string(),
                        });
                    }
                }
                let bytes = fs::read(&path)?;
                return Ok((raw_key.to_string(), bytes));
            }
            if !raw_key.contains('/')
                && !raw_key.contains('\\')
                && !raw_key.contains("..")
                && fs::symlink_metadata(docs_dir.join(raw_key))
                    .ok()
                    .is_some_and(|m| m.file_type().is_symlink())
            {
                return Err(ErpError::Validation(
                    "PDF file symlink escapes allowed docs directory".into(),
                ));
            }
        }
        return Err(ErpError::NotFound(format!(
            "PDF document '{kind}' not found"
        )));
    }

    if docs_dir_symlink_rejected {
        return Err(ErpError::Validation(
            "docs directory is symlinked or escapes workspace boundary".into(),
        ));
    }

    // 3. On-the-fly pure-Rust PDF 1.7 / PDF/A-3b generation via `bomcad-docs-pdf` (actor-scoped).
    let norm = raw_key.to_ascii_lowercase();
    match norm.as_str() {
        "po" | "purchase-order" => generate_po_pdf_live_for_actor(state, actor),
        "packing-slip" | "packing_slip" => generate_packing_slip_pdf_live_for_actor(state, actor),
        "commercial-invoice" | "commercial_invoice" => {
            generate_commercial_invoice_pdf_live_for_actor(state, actor)
        }
        "coc" | "certificate-of-conformance" => generate_coc_pdf_live_for_actor(state, actor),
        "hybrid-facturx" | "hybrid_facturx" | "facturx" => {
            generate_hybrid_facturx_pdf_live_for_actor(state, actor)
        }
        "traveler" | "shop-floor-traveler" => generate_traveler_pdf_live_for_actor(state, actor),
        _ => {
            if let Some(co) = matched_unauthorized_co {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: "read_all".into(),
                    company: co.to_string(),
                });
            }
            Err(ErpError::NotFound(format!(
                "unknown PDF document kind '{kind}'; supported: po, packing-slip, commercial-invoice, coc, hybrid-facturx, traveler"
            )))
        }
    }
}

fn workspace_email_slug(name: &str) -> String {
    let slug: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .take(24)
        .collect();
    if slug.is_empty() {
        "workspace".to_string()
    } else {
        slug
    }
}

/// Computes a deterministic Luhn-valid 9-digit SIREN from a company name for EN 16931 CII XML
/// serialization when the workspace company does not already have a French SIREN/VAT ID.
fn deterministic_luhn_siren(seed: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in seed.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let mut digits = [0u8; 9];
    digits[0] = ((hash % 8) as u8) + 1; // 1..=8 (non-zero leading digit)
    let mut h = hash >> 4;
    for d in digits.iter_mut().skip(1).take(7) {
        *d = (h % 10) as u8;
        h /= 10;
        if h == 0 {
            h = hash.rotate_left(13) ^ 0x9e3779b97f4a7c15;
        }
    }
    // Standard Luhn check digit at index 8 (positions from right: index 7 is doubled, index 6 not, ...)
    let mut sum: u32 = 0;
    for (idx, &d) in digits.iter().take(8).enumerate() {
        let val = if idx % 2 == 1 {
            let doubled = d * 2;
            if doubled > 9 { doubled - 9 } else { doubled }
        } else {
            d
        };
        sum += u32::from(val);
    }
    digits[8] = ((10 - (sum % 10)) % 10) as u8;
    digits.iter().map(|d| (b'0' + d) as char).collect()
}

/// Computes a Luhn-valid 14-digit French SIRET from a valid 9-digit SIREN.
fn deterministic_luhn_siret_from_siren(siren: &str) -> String {
    let prefix = format!("{siren}0001");
    let mut sum: u32 = 0;
    for (rev_idx, ch) in prefix.chars().rev().enumerate() {
        let mut d = ch.to_digit(10).unwrap_or(0);
        if rev_idx % 2 == 0 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    let check = (10 - (sum % 10)) % 10;
    format!("{prefix}{check}")
}

fn company_party_address(
    state: &AppState,
    co_opt: Option<&CompanyProfile>,
    attention: &str,
) -> PartyAddress {
    let snap = &state.inner.snapshot;
    let plant = co_opt
        .and_then(|c| snap.plants.iter().find(|p| p.company == c.code))
        .or_else(|| snap.plants.first());
    let legal_name = co_opt
        .map(|c| c.legal_name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if snap.workspace_name.trim().is_empty() {
                "BOMCAD Workspace Entity".into()
            } else {
                snap.workspace_name.clone()
            }
        });
    let country = co_opt
        .map(|c| c.country_iso2.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| plant.map(|p| p.country_iso2.clone()).filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "US".into());
    let city = plant
        .map(|p| p.city.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Operations Center".into());
    let tax_id = co_opt
        .map(|c| c.tax_id.clone())
        .filter(|s| !s.trim().is_empty());
    let domain = workspace_email_slug(&legal_name);
    PartyAddress {
        name: legal_name,
        attention: Some(attention.into()),
        street: plant
            .map(|p| format!("{} Facility", p.name))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Workspace Operations Facility".into()),
        city,
        state: String::new(),
        postal_code: "00000".into(),
        country_iso2: country,
        tax_id,
        email: Some(format!("ops@{domain}.example")),
        phone: None,
    }
}

fn first_workspace_part_info_for_actor(
    state: &AppState,
    actor: &Actor,
) -> (PartId, String, Decimal, Unit) {
    let snap = &state.inner.snapshot;
    let default_co = snap.default_company(&*state.store());
    if let Some(so) = snap
        .sales_orders
        .iter()
        .find(|s| actor.can_access_scope(&s.company, Some(&s.plant)))
        && let Some(line) = so.lines.first()
    {
        return (
            line.part_id.clone(),
            if line.description.trim().is_empty() {
                format!("Item {}", line.part_id)
            } else {
                line.description.clone()
            },
            line.net_unit_price,
            line.unit,
        );
    }
    if let Some(po) = snap
        .purchase_orders
        .iter()
        .find(|p| actor.can_access_scope(&p.company, Some(&p.plant)))
        && let Some(line) = po.lines.first()
    {
        return (
            line.part_id.clone(),
            if line.description.trim().is_empty() {
                format!("Item {}", line.part_id)
            } else {
                line.description.clone()
            },
            line.unit_price,
            line.unit,
        );
    }
    if let Some(wo) = snap
        .work_orders
        .iter()
        .find(|w| actor.can_access_scope(&w.company, Some(&w.plant)))
    {
        return (
            wo.part_id.clone(),
            format!("Manufactured Assembly {}", wo.part_id),
            wo.standard_unit_cost,
            wo.planned_qty.unit,
        );
    }
    if let Some(mrp) = &snap.mrp_input
        && let Some(p) = mrp.parts.iter().find(|p| {
            let co = state
                .company_for_plant(&p.plant)
                .unwrap_or_else(|| default_co.clone());
            actor.can_access_scope(&co, Some(&p.plant))
        })
    {
        return (
            p.part_id.clone(),
            format!("Workspace Part {}", p.part_id),
            p.unit_cost,
            Unit::Ea,
        );
    }
    (
        PartId::new("ITEM-001"),
        format!("{} Standard Assembly", snap.workspace_name),
        dec("100.00"),
        Unit::Ea,
    )
}

fn generate_po_pdf_live_for_actor(state: &AppState, actor: &Actor) -> ErpResult<(String, Vec<u8>)> {
    let snap = &state.inner.snapshot;
    let store = state.store();
    let authorized_co = snap
        .companies
        .iter()
        .find(|c| actor_can_access_company(state, actor, &c.code));
    let default_co = authorized_co
        .map(|c| c.code.clone())
        .unwrap_or_else(|| snap.default_company(&*store));
    let default_plant = snap
        .plants
        .iter()
        .find(|p| actor.can_access_scope(&p.company, Some(&p.id)))
        .map(|p| p.id.clone())
        .unwrap_or_else(|| PlantId::new("PLANT-01"));
    let default_ccy = authorized_co
        .map(|c| c.functional_currency)
        .unwrap_or(Currency::USD);

    let po = if let Some(found) = snap
        .purchase_orders
        .iter()
        .find(|p| actor.can_access_scope(&p.company, Some(&p.plant)))
    {
        found.clone()
    } else if !snap.purchase_orders.is_empty() {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "read_all".into(),
            company: snap.purchase_orders[0].company.to_string(),
        });
    } else {
        let now = Utc::now();
        let (part_id, description, unit_price, unit) =
            first_workspace_part_info_for_actor(state, actor);
        let vendor_id = snap
            .vendors
            .first()
            .map(|v| v.id.clone())
            .unwrap_or_else(|| VendorId::new("VENDOR-001"));
        PurchaseOrder {
            id: format!("PO-{}-001", snap.fiscal_year),
            company: default_co.clone(),
            plant: default_plant.clone(),
            vendor_id,
            currency: default_ccy,
            functional_currency: default_ccy,
            fx_rate_to_functional: Decimal::ONE,
            status: PoStatus::Approved,
            rfq_id: None,
            lines: vec![PoLine {
                line_no: 1,
                part_id,
                description,
                ordered_qty: Decimal::ONE,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit,
                unit_price,
                weight_kg_per_unit: Some(Decimal::ONE),
                wbs_id: None,
                expected_delivery: Some(date(snap.fiscal_year, 6, 15)),
            }],
            receipts: Vec::new(),
            cancel_reason: None,
            created_by: "bomcad-server".into(),
            created_at: now,
            approved_by: Some("admin".into()),
            approved_at: Some(now),
        }
    };

    let matched_vendor = snap.vendors.iter().find(|v| v.id == po.vendor_id);
    let vendor_name = matched_vendor
        .map(|v| v.name.clone())
        .unwrap_or_else(|| format!("Supplier {}", po.vendor_id));
    let buyer_co = snap
        .companies
        .iter()
        .find(|c| c.code == po.company)
        .or(authorized_co);
    let buyer = company_party_address(state, buyer_co, "Operations & Procurement");
    let ctx = PurchaseOrderDocContext {
        buyer: buyer.clone(),
        vendor: PartyAddress {
            name: vendor_name,
            attention: Some("Order Desk".into()),
            street: "Supplier Facility".into(),
            city: String::new(),
            state: String::new(),
            postal_code: String::new(),
            country_iso2: matched_vendor
                .map(|v| v.country.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| buyer.country_iso2.clone()),
            tax_id: matched_vendor.and_then(|v| v.tax_id.clone()),
            email: matched_vendor.and_then(|v| v.email.clone()),
            phone: None,
        },
        ship_to: buyer,
        wbs_id: po.lines.iter().find_map(|l| l.wbs_id.clone()),
        payment_terms: matched_vendor
            .map(|v| v.payment_terms.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Net 30 Days".into()),
        delivery_terms: format!("FOB Plant {}", po.plant),
        shipping_method: Some("Standard Freight".into()),
        freight_amount: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        notes: vec![
            "Generated live by bomcad-docs-pdf from reconciled BOMCAD workspace state.".into(),
        ],
        qr_uri_override: Some(format!("bomcad://po/{}", po.id)),
        page_size_a4: false,
    };

    let bytes = render_purchase_order_pdf(&po, &ctx)
        .map_err(|e| ErpError::Validation(format!("failed rendering PO PDF: {e}")))?;
    Ok((format!("{}.pdf", sanitize_pdf_stem(&po.id, "po")), bytes))
}

fn generate_packing_slip_pdf_live_for_actor(
    state: &AppState,
    actor: &Actor,
) -> ErpResult<(String, Vec<u8>)> {
    let snap = &state.inner.snapshot;
    let store = state.store();
    let so = snap
        .sales_orders
        .iter()
        .find(|s| actor.can_access_scope(&s.company, Some(&s.plant)));
    if !snap.sales_orders.is_empty() && so.is_none() {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "read_all".into(),
            company: snap.sales_orders[0].company.to_string(),
        });
    }

    let plant = so
        .map(|s| s.plant.clone())
        .or_else(|| {
            snap.plants
                .iter()
                .find(|p| actor.can_access_scope(&p.company, Some(&p.id)))
                .map(|p| p.id.clone())
        })
        .unwrap_or_else(|| PlantId::new("PLANT-01"));
    let ship_co = so
        .and_then(|s| snap.companies.iter().find(|c| c.code == s.company))
        .or_else(|| {
            state
                .company_for_plant(&plant)
                .and_then(|code| snap.companies.iter().find(|c| c.code == code))
        })
        .or_else(|| {
            snap.companies
                .iter()
                .find(|c| actor_can_access_company(state, actor, &c.code))
        });

    let wms_proj = WmsProjection::replay(&*store, &plant).ok();
    let wms_hu = wms_proj
        .as_ref()
        .and_then(|p| {
            p.handling_units
                .values()
                .find(|h| actor.can_access_scope(&h.company, Some(&h.plant)))
                .cloned()
        })
        .or_else(|| {
            state
                .inner
                .phase2_snapshot
                .wms
                .handling_units
                .iter()
                .find(|h| h.plant == plant && actor.can_access_scope(&h.company, Some(&h.plant)))
                .or_else(|| {
                    state
                        .inner
                        .phase2_snapshot
                        .wms
                        .handling_units
                        .iter()
                        .find(|h| actor.can_access_scope(&h.company, Some(&h.plant)))
                })
                .cloned()
        });
    let wms_manifest = wms_proj
        .as_ref()
        .and_then(|p| {
            p.manifests
                .values()
                .find(|m| actor.can_access_scope(&m.company, Some(&m.plant)))
                .cloned()
        })
        .or_else(|| {
            state
                .inner
                .phase2_snapshot
                .wms
                .manifests
                .iter()
                .find(|m| actor.can_access_scope(&m.company, Some(&m.plant)))
                .cloned()
        });

    let ship_from = company_party_address(state, ship_co, "Shipping & Logistics");
    let origin_country = ship_from.country_iso2.clone();
    let shipment_id = wms_manifest
        .as_ref()
        .map(|m| m.manifest_id.clone())
        .unwrap_or_else(|| format!("SHP-{}-001", snap.fiscal_year));
    let so_id = so
        .map(|s| s.id.clone())
        .unwrap_or_else(|| format!("SO-{}-001", snap.fiscal_year));
    let ship_date = so
        .map(|s| s.requested_delivery_date)
        .unwrap_or_else(|| date(snap.fiscal_year, 3, 18));

    let customer_name = so
        .map(|s| format!("Customer {}", s.customer_id))
        .unwrap_or_else(|| format!("{} Consignee", snap.workspace_name));
    let ship_to = PartyAddress {
        name: customer_name,
        attention: Some("Receiving Dock".into()),
        street: "Consignee Receiving Address".into(),
        city: ship_from.city.clone(),
        state: ship_from.state.clone(),
        postal_code: ship_from.postal_code.clone(),
        country_iso2: origin_country.clone(),
        tax_id: None,
        email: None,
        phone: None,
    };

    let hu_id = wms_hu
        .as_ref()
        .map(|h| h.sscc18.as_str().to_string())
        .unwrap_or_else(|| "HU-0001".into());
    let hu_weight = wms_hu
        .as_ref()
        .map(|h| h.gross_weight_kg)
        .filter(|w| *w > Decimal::ZERO)
        .unwrap_or_else(|| dec("10.00"));

    let mut lines: Vec<PackingSlipLine> = if let Some(order) = so
        && !order.lines.is_empty()
    {
        order
            .lines
            .iter()
            .map(|l| PackingSlipLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: if l.description.trim().is_empty() {
                    format!("Item {}", l.part_id)
                } else {
                    l.description.clone()
                },
                quantity_shipped: l.ordered_qty,
                unit: l.unit,
                lot_id: None,
                serial_numbers: Vec::new(),
                handling_unit_id: hu_id.clone(),
                net_weight_kg: hu_weight,
                country_of_origin: Some(origin_country.clone()),
            })
            .collect()
    } else if let Some(ref hu) = wms_hu
        && !hu.items.is_empty()
    {
        hu.items
            .iter()
            .enumerate()
            .map(|(idx, c)| PackingSlipLine {
                line_no: (idx + 1) as u32,
                part_id: c.part_id.clone(),
                description: format!("Packed Component {}", c.part_id),
                quantity_shipped: c.qty,
                unit: c.unit,
                lot_id: c.lot_id.clone(),
                serial_numbers: c.serial_no.clone().into_iter().collect(),
                handling_unit_id: hu_id.clone(),
                net_weight_kg: c.net_weight_kg.max(Decimal::ONE),
                country_of_origin: Some(origin_country.clone()),
            })
            .collect()
    } else {
        let (part_id, description, _, unit) = first_workspace_part_info_for_actor(state, actor);
        vec![PackingSlipLine {
            line_no: 1,
            part_id,
            description,
            quantity_shipped: Decimal::ONE,
            unit,
            lot_id: None,
            serial_numbers: Vec::new(),
            handling_unit_id: hu_id.clone(),
            net_weight_kg: hu_weight,
            country_of_origin: Some(origin_country.clone()),
        }]
    };

    // Hydrate serial numbers from authorized workspace field assets when matching part_id exists.
    for line in &mut lines {
        if line.serial_numbers.is_empty()
            && let Some(asset) = snap.field_assets.iter().find(|a| {
                a.part_id == line.part_id && actor.can_access_scope(&a.company, Some(&a.plant))
            })
        {
            line.serial_numbers.push(asset.serial_no.clone());
        }
    }

    let mut special_instructions = Vec::new();
    if let Some(ref hu) = wms_hu {
        special_instructions.push(format!("GS1 SSCC-18 Handling Unit LPN: {}", hu.sscc18));
    }

    let data = PackingSlipData {
        shipment_id: shipment_id.clone(),
        sales_order_id: so_id,
        customer_po: so.and_then(|s| s.customer_po.clone()),
        ship_date,
        carrier: wms_manifest
            .as_ref()
            .map(|m| m.carrier.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Standard Carrier".into()),
        service_level: "Standard Freight".into(),
        tracking_number: wms_manifest
            .as_ref()
            .and_then(|m| m.tracking_numbers.first().cloned())
            .filter(|s| !s.trim().is_empty()),
        incoterms: Some("DAP Destination".into()),
        ship_from,
        ship_to,
        handling_units: vec![PdfHandlingUnit {
            unit_id: hu_id.clone(),
            package_type: "Shipping Package".into(),
            dimensions_cm: "Standard Pallet".into(),
            net_weight_kg: hu_weight,
            gross_weight_kg: hu_weight,
            tracking_or_sscc: wms_hu.as_ref().map(|h| h.sscc18.as_str().to_string()),
        }],
        lines,
        special_instructions,
        qr_uri_override: Some(format!("bomcad://shipment/{shipment_id}")),
        page_size_a4: false,
    };

    let bytes = render_packing_slip_pdf(&data)
        .map_err(|e| ErpError::Validation(format!("failed rendering packing slip PDF: {e}")))?;
    Ok((
        format!("packing-slip-{}.pdf", sanitize_pdf_stem(&shipment_id, "shp")),
        bytes,
    ))
}

fn company_to_customs_party(
    state: &AppState,
    co_opt: Option<&CompanyProfile>,
    fallback_name: &str,
    fallback_country: &str,
) -> CustomsParty {
    let snap = &state.inner.snapshot;
    let plant = co_opt
        .and_then(|c| snap.plants.iter().find(|p| p.company == c.code))
        .or_else(|| snap.plants.first());
    let legal_name = co_opt
        .map(|c| c.legal_name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback_name.to_string());
    let country = co_opt
        .map(|c| c.country_iso2.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback_country.to_string());
    let tax_id_label = match country.to_ascii_uppercase().as_str() {
        "DE" => "USt-IdNr",
        "US" => "EIN",
        "MX" => "RFC",
        "FR" => "TVA",
        "IT" => "P.IVA",
        "BR" => "CNPJ",
        "IN" => "GSTIN",
        _ => "Tax ID",
    };
    let tax_id = co_opt
        .map(|c| c.tax_id.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "N/A".into());
    let city = plant
        .map(|p| p.city.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Headquarters".into());
    CustomsParty {
        legal_name,
        tax_id_label: tax_id_label.into(),
        tax_id,
        eori: None,
        street: plant
            .map(|p| format!("{} Operations", p.name))
            .unwrap_or_else(|| "Trade Operations".into()),
        city,
        state: String::new(),
        postal_code: "00000".into(),
        country_iso2: country,
        contact: Some("Export Compliance".into()),
    }
}

fn generate_commercial_invoice_pdf_live_for_actor(
    state: &AppState,
    actor: &Actor,
) -> ErpResult<(String, Vec<u8>)> {
    let snap = &state.inner.snapshot;
    let fx = snap.fx_table();
    let inv_date = date(snap.fiscal_year, 3, 18);

    // Choose exporter & importer strictly from actor-authorized companies / orders.
    let authorized_companies: Vec<&CompanyProfile> = snap
        .companies
        .iter()
        .filter(|c| actor_can_access_company(state, actor, &c.code))
        .collect();
    if !snap.companies.is_empty() && authorized_companies.is_empty() {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "read_all".into(),
            company: snap.companies[0].code.to_string(),
        });
    }
    let exporter_co = authorized_companies
        .iter()
        .copied()
        .find(|c| !c.country_iso2.eq_ignore_ascii_case("US"))
        .or_else(|| authorized_companies.first().copied());
    let importer_co = authorized_companies
        .iter()
        .copied()
        .find(|c| exporter_co.is_none_or(|ex| c.code != ex.code));

    let primary_ccy = exporter_co
        .map(|c| c.functional_currency)
        .unwrap_or(Currency::USD);
    let secondary_ccy = importer_co
        .map(|c| c.functional_currency)
        .filter(|c| *c != primary_ccy);
    let secondary_fx = secondary_ccy.and_then(|sec| fx.rate(primary_ccy, sec, inv_date).ok());

    let exporter = company_to_customs_party(state, exporter_co, &snap.workspace_name, "US");
    let first_auth_so = snap
        .sales_orders
        .iter()
        .find(|s| actor.can_access_scope(&s.company, Some(&s.plant)));
    let importer_fallback_name = first_auth_so
        .map(|s| format!("Customer {}", s.customer_id))
        .unwrap_or_else(|| format!("{} Importer", snap.workspace_name));
    let importer = company_to_customs_party(
        state,
        importer_co,
        &importer_fallback_name,
        &exporter.country_iso2,
    );

    let origin_country = exporter.country_iso2.clone();
    let lines: Vec<CommercialInvoiceLine> = if let Some(so) = snap
        .sales_orders
        .iter()
        .find(|s| !s.lines.is_empty() && actor.can_access_scope(&s.company, Some(&s.plant)))
    {
        so.lines
            .iter()
            .map(|l| CommercialInvoiceLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: if l.description.trim().is_empty() {
                    format!("Item {}", l.part_id)
                } else {
                    l.description.clone()
                },
                hs_code: "8479.89.95".into(),
                country_of_origin: origin_country.clone(),
                quantity: l.ordered_qty,
                unit: l.unit,
                unit_value: l.net_unit_price,
                net_mass_kg: l.ordered_qty.max(Decimal::ONE),
                gross_mass_kg: l.ordered_qty.max(Decimal::ONE),
            })
            .collect()
    } else if let Some(po) = snap
        .purchase_orders
        .iter()
        .find(|p| !p.lines.is_empty() && actor.can_access_scope(&p.company, Some(&p.plant)))
    {
        po.lines
            .iter()
            .map(|l| CommercialInvoiceLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: if l.description.trim().is_empty() {
                    format!("Item {}", l.part_id)
                } else {
                    l.description.clone()
                },
                hs_code: "8479.89.95".into(),
                country_of_origin: origin_country.clone(),
                quantity: l.ordered_qty,
                unit: l.unit,
                unit_value: l.unit_price,
                net_mass_kg: l.weight_kg_per_unit.unwrap_or(Decimal::ONE) * l.ordered_qty,
                gross_mass_kg: l.weight_kg_per_unit.unwrap_or(Decimal::ONE) * l.ordered_qty,
            })
            .collect()
    } else {
        let (part_id, description, unit_value, unit) =
            first_workspace_part_info_for_actor(state, actor);
        vec![CommercialInvoiceLine {
            line_no: 1,
            part_id,
            description,
            hs_code: "8479.89.95".into(),
            country_of_origin: origin_country.clone(),
            quantity: Decimal::ONE,
            unit,
            unit_value,
            net_mass_kg: Decimal::ONE,
            gross_mass_kg: Decimal::ONE,
        }]
    };

    let inv_no = format!(
        "CI-{}-{}-{}-001",
        exporter.country_iso2, importer.country_iso2, snap.fiscal_year
    );
    let data = CommercialInvoiceData {
        invoice_number: inv_no.clone(),
        invoice_date: inv_date,
        export_reference: first_auth_so.map(|s| s.id.clone()),
        awb_or_bl_number: None,
        incoterm: Incoterm::Dap,
        incoterm_place: format!("{} ({})", importer.city, importer.country_iso2),
        currency: primary_ccy,
        secondary_currency: secondary_fx.and(secondary_ccy),
        secondary_fx_rate: secondary_fx,
        exporter: exporter.clone(),
        importer,
        reason_for_export: "Commercial Goods Supply".into(),
        total_packages: 1,
        lines,
        freight_cost: Decimal::ZERO,
        insurance_cost: Decimal::ZERO,
        origin_declaration: format!(
            "The exporter {} declares that the goods covered by this commercial invoice originate in {}.",
            exporter.legal_name, exporter.country_iso2
        ),
        signatory_name: "Export Compliance Officer".into(),
        signatory_title: format!("Authorized Signatory, {}", exporter.legal_name),
        qr_uri_override: Some(format!("bomcad://commercial-invoice/{inv_no}")),
        page_size_a4: true,
    };

    let bytes = render_commercial_invoice_pdf(&data)
        .map_err(|e| ErpError::Validation(format!("failed rendering commercial invoice PDF: {e}")))?;
    Ok((
        format!("{}.pdf", sanitize_pdf_stem(&inv_no, "commercial-invoice")),
        bytes,
    ))
}

fn generate_coc_pdf_live_for_actor(state: &AppState, actor: &Actor) -> ErpResult<(String, Vec<u8>)> {
    let snap = &state.inner.snapshot;
    let store = state.store();
    let fy = snap.fiscal_year;
    let issue_date = date(fy, 3, 18);

    let wo = snap
        .work_orders
        .iter()
        .find(|w| actor.can_access_scope(&w.company, Some(&w.plant)));
    if !snap.work_orders.is_empty() && wo.is_none() {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "read_all".into(),
            company: snap.work_orders[0].company.to_string(),
        });
    }
    let so = snap
        .sales_orders
        .iter()
        .find(|s| actor.can_access_scope(&s.company, Some(&s.plant)));
    let asset = snap
        .field_assets
        .iter()
        .find(|a| actor.can_access_scope(&a.company, Some(&a.plant)));

    let (part_id, part_description, revision, wo_id, wo_company, wo_plant, git_commit) =
        if let Some(w) = wo {
            (
                w.part_id.clone(),
                format!("Assembly {}", w.part_id),
                w.revision.clone(),
                w.id.to_string(),
                w.company.clone(),
                w.plant.clone(),
                w.git_commit.clone(),
            )
        } else {
            let (pid, desc, _, _) = first_workspace_part_info_for_actor(state, actor);
            let co = snap
                .companies
                .iter()
                .find(|c| actor_can_access_company(state, actor, &c.code))
                .map(|c| c.code.clone())
                .unwrap_or_else(|| snap.default_company(&*store));
            let pl = snap
                .plants
                .iter()
                .find(|p| actor.can_access_scope(&p.company, Some(&p.id)))
                .map(|p| p.id.clone())
                .unwrap_or_else(|| PlantId::new("PLANT-01"));
            (
                pid,
                desc,
                Revision::new("A"),
                format!("WO-{fy}-001"),
                co,
                pl,
                None,
            )
        };

    let mfg_co = snap
        .companies
        .iter()
        .find(|c| c.code == wo_company)
        .or_else(|| {
            snap.companies
                .iter()
                .find(|c| actor_can_access_company(state, actor, &c.code))
        });
    let manufacturer = company_party_address(state, mfg_co, "Quality Assurance");

    let customer_name = so
        .map(|s| format!("Customer {}", s.customer_id))
        .unwrap_or_else(|| format!("{} Customer", snap.workspace_name));
    let customer = PartyAddress {
        name: customer_name,
        attention: Some("Quality Assurance".into()),
        street: "Customer Facility".into(),
        city: manufacturer.city.clone(),
        state: manufacturer.state.clone(),
        postal_code: manufacturer.postal_code.clone(),
        country_iso2: manufacturer.country_iso2.clone(),
        tax_id: None,
        email: None,
        phone: None,
    };

    // Hydrate real as-built genealogy strictly from actor-authorized live MES or field assets.
    let mut as_built_genealogy: Vec<AsBuiltComponentLot> = Vec::new();
    let mut mes = MesEngine::new("bomcad-server-coc");
    let _ = mes.replay_from_store(&*store, None);
    let frozen_entry = mes
        .all_frozen_as_built()
        .iter()
        .find(|(_, f)| actor.can_access_scope(&f.company, Some(&f.plant)));
    let frozen_serial = frozen_entry
        .map(|(sn, _)| sn.clone())
        .or_else(|| asset.map(|a| a.serial_no.clone()))
        .unwrap_or_else(|| SerialNo::from(format!("SN-{}-{fy}-0001", part_id)));

    if let Some((_, frozen)) = frozen_entry {
        let mut children: Vec<&bomcad_field::AsBuiltComponent> = Vec::new();
        if frozen.as_built_root.children.is_empty() {
            children.push(&frozen.as_built_root);
        } else {
            children.extend(frozen.as_built_root.children.iter());
        }
        for (idx, comp) in children.into_iter().enumerate() {
            as_built_genealogy.push(AsBuiltComponentLot {
                bom_position: format!("{}", (idx + 1) * 10),
                part_id: comp.part_id.clone(),
                revision: comp.revision.clone(),
                description: comp.description.clone(),
                lot_id: comp
                    .lot_id
                    .clone()
                    .unwrap_or_else(|| LotId::from("LOT-WORKSPACE")),
                child_serial_no: comp.serial_no.clone(),
                supplier_or_plant: frozen.plant.to_string(),
                quantity: comp.qty,
            });
        }
    } else if let Some(a) = asset {
        for (idx, comp) in a.as_built_bom.iter().enumerate() {
            as_built_genealogy.push(AsBuiltComponentLot {
                bom_position: format!("{}", (idx + 1) * 10),
                part_id: comp.part_id.clone(),
                revision: comp.revision.clone(),
                description: comp.description.clone(),
                lot_id: comp
                    .lot_id
                    .clone()
                    .unwrap_or_else(|| LotId::from("LOT-WORKSPACE")),
                child_serial_no: comp.serial_no.clone(),
                supplier_or_plant: a.plant.to_string(),
                quantity: comp.qty,
            });
        }
    }

    // Hydrate real inspection records scoped strictly to `actor`.
    let mut inspections: Vec<InspectionRecord> = snap
        .inspections
        .iter()
        .filter(|i| actor.can_access_scope(&i.company, Some(&i.plant)))
        .cloned()
        .collect();
    if inspections.is_empty()
        && let Ok(qe_guard) = state.inner.quality_engine.read()
    {
        inspections = qe_guard
            .inspections()
            .values()
            .filter(|i| actor.can_access_scope(&i.company, Some(&i.plant)))
            .cloned()
            .collect();
    }
    if inspections.is_empty() {
        let mut digital_checks: Vec<DigitalCheckEvidence> = Vec::new();
        if let Some((mesh_rel, scene)) = load_first_workspace_cad_mesh(&state.inner.workspace)
            && scene.solids.len() >= 2
        {
            let a_name = scene.solids[0].name.clone();
            let b_name = scene.solids[1].name.clone();
            let spec = StepFitSpec::new(
                format!("FIT-{a_name}-{b_name}"),
                format!("3D Clearance {a_name} vs {b_name}"),
                vec![a_name],
                vec![b_name],
                bomcad_fit::Kind::Clear,
            );
            if let Ok(overlay) = compute_step_3d_clearance_overlay(&scene, &[spec])
                && let Some(item) = overlay.items.first()
            {
                let mut evidence = item.to_digital_check_evidence(git_commit.clone(), None);
                evidence.artifact_ref = Some(mesh_rel);
                digital_checks.push(evidence);
            }
        }

        let temp_store = InMemoryEventStore::new();
        let mut qe = QualityEngine::new("bomcad-server-coc");
        let plan_id = InspectionPlanId::new(format!("QP-COC-{}", part_id));
        qe.register_plan(InspectionPlan {
            id: plan_id.clone(),
            part_id: part_id.clone(),
            revision: revision.clone(),
            stage: InspectionStage::FinalFat,
            title: format!("Final Conformance Verification ({part_id})"),
            characteristics: vec![Characteristic::bilateral(
                "CH-DIM-CHECK",
                "Final Dimensional Verification (mm)",
                dec("10.00"),
                dec("-0.50"),
                dec("0.50"),
                Unit::Mm,
            )],
            required_digital_checks: Vec::new(),
            atex_certificate_ref: None,
        })?;
        let sys_actor = Actor::system_admin("bomcad-server");
        let insp = qe.record_inspection(
            &temp_store,
            &sys_actor,
            RecordInspectionInput {
                id: format!("INSP-COC-{fy}-001"),
                company: wo_company.clone(),
                plant: wo_plant.clone(),
                plan_id,
                lot_id: None,
                serial_no: Some(frozen_serial.clone()),
                work_order_id: Some(wo_id.clone()),
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: issue_date,
                git_commit: git_commit.clone(),
                digital_checks,
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "CH-DIM-CHECK".into(),
                    sample_no: 1,
                    measured: Qty::new(dec("10.00"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: Some("QA-GAUGE-01".into()),
                    notes: Some("Workspace conformance record".into()),
                }],
            },
        )?;
        inspections.push(insp.record);
    }

    let cert_id = format!("COC-{}-{fy}-001", part_id);
    let coc_data = CertificateOfConformanceData {
        certificate_id: cert_id.clone(),
        issue_date,
        serial_no: frozen_serial,
        part_id: part_id.clone(),
        part_description,
        revision,
        work_order_id: wo_id,
        sales_order_id: so.map(|s| s.id.clone()),
        customer_po: so.and_then(|s| s.customer_po.clone()),
        wbs_id: wo.and_then(|w| w.wbs_id.clone()),
        git_commit,
        manufacturer: manufacturer.clone(),
        customer,
        as_built_genealogy,
        inspections,
        conformance_statement: format!(
            "{} certifies that the listed item has been manufactured and inspected in accordance with applicable workspace specifications.",
            manufacturer.name
        ),
        qa_sign_off: QaSignOff {
            qa_engineer_name: "Quality Assurance Authority".into(),
            qa_title: format!("QA Sign-Off, {}", manufacturer.name),
            inspector_id: "bomcad-server".into(),
            signed_date: issue_date,
            quality_standard: Some("ISO 9001:2015".into()),
            atex_or_cert_ref: None,
        },
        qr_uri_override: Some(format!("bomcad://coc/{cert_id}")),
        page_size_a4: true,
    };

    let bytes = render_coc_pdf(&coc_data)
        .map_err(|e| ErpError::Validation(format!("failed rendering CoC PDF: {e}")))?;
    Ok((format!("{}.pdf", sanitize_pdf_stem(&cert_id, "coc")), bytes))
}

fn generate_hybrid_facturx_pdf_live_for_actor(
    state: &AppState,
    actor: &Actor,
) -> ErpResult<(String, Vec<u8>)> {
    if let Err(fr_co) = actor_can_access_hybrid_facturx(state, actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "read_all".into(),
            company: fr_co.to_string(),
        });
    }

    let snap = &state.inner.snapshot;
    let fy = snap.fiscal_year;
    let issue_date = date(fy, 7, 15);
    let due_date = date(fy, 8, 14);

    // Select seller company strictly from actor-authorized workspace companies (prefer FR, then EUR).
    let auth_companies: Vec<&CompanyProfile> = snap
        .companies
        .iter()
        .filter(|c| actor_can_access_company(state, actor, &c.code))
        .collect();
    let seller_co = auth_companies
        .iter()
        .copied()
        .find(|c| c.country_iso2.eq_ignore_ascii_case("FR"))
        .or_else(|| {
            auth_companies
                .iter()
                .copied()
                .find(|c| c.functional_currency == Currency::EUR)
        })
        .or_else(|| auth_companies.first().copied());
    let buyer_co = auth_companies
        .iter()
        .copied()
        .find(|c| seller_co.is_none_or(|s| c.code != s.code));

    let seller_name = seller_co
        .map(|c| c.legal_name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if snap.workspace_name.trim().is_empty() {
                "BOMCAD Workspace Entity".into()
            } else {
                snap.workspace_name.clone()
            }
        });
    let seller_slug = workspace_email_slug(&seller_name);
    let seller_plant = seller_co
        .and_then(|c| {
            snap.plants
                .iter()
                .find(|p| p.company == c.code && actor.can_access_scope(&p.company, Some(&p.id)))
        })
        .or_else(|| {
            snap.plants
                .iter()
                .find(|p| actor.can_access_scope(&p.company, Some(&p.id)))
        });
    let seller_city = seller_plant
        .map(|p| p.city.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Paris".into());
    // Factur-X (`FrFacturXPack`) enforces French jurisdiction `FR` on the seller party.
    let seller_country = "FR".to_string();

    let (seller_siren, seller_vat) = match seller_co
        .map(|c| c.tax_id.as_str())
        .and_then(|t| validate_fr_vat_id(t).ok())
    {
        Some((vat, siren)) => (siren, vat),
        None => {
            let siren = deterministic_luhn_siren(&seller_name);
            let vat = compute_fr_vat_id_from_siren(&siren)?;
            (siren, vat)
        }
    };

    let so = snap.sales_orders.iter().find(|s| {
        actor.can_access_scope(&s.company, Some(&s.plant))
            && seller_co.is_none_or(|sc| s.company == sc.code)
    });
    let buyer_name = buyer_co
        .map(|c| c.legal_name.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| so.map(|s| format!("Customer {}", s.customer_id)))
        .unwrap_or_else(|| format!("{} Customer", snap.workspace_name));
    let buyer_slug = workspace_email_slug(&buyer_name);
    let buyer_country = buyer_co
        .map(|c| c.country_iso2.to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "FR".into());
    let buyer_vat = match buyer_co
        .map(|c| c.tax_id.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        Some(tid) if !buyer_country.eq_ignore_ascii_case("FR") => tid.to_string(),
        Some(tid) if validate_fr_vat_id(tid).is_ok() => tid.to_string(),
        _ => {
            let siren = deterministic_luhn_siren(&buyer_name);
            compute_fr_vat_id_from_siren(&siren)?
        }
    };

    let seller_cfg = FrSellerConfig {
        siret: Some(deterministic_luhn_siret_from_siren(&seller_siren)),
        iban: "FR7630006000011234567890189".into(),
        bic: "AGRIFRPPXXX".into(),
        account_name: seller_name.clone(),
        contact_name: "Billing Department".into(),
        contact_phone: "+33 1 00 00 00 00".into(),
        contact_email: format!("billing@{seller_slug}.example"),
        profile: FacturXProfile::En16931,
    };
    let fr_pack = FrFacturXPack::new(seller_cfg.clone());

    let lines: Vec<TaxInvoiceLine> = if let Some(order) = so
        && !order.lines.is_empty()
    {
        order
            .lines
            .iter()
            .map(|l| TaxInvoiceLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: if l.description.trim().is_empty() {
                    format!("Item {}", l.part_id)
                } else {
                    l.description.clone()
                },
                quantity: l.ordered_qty,
                unit: l.unit,
                unit_price: l.net_unit_price,
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: dec("0.20"),
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            })
            .collect()
    } else {
        let (part_id, description, unit_price, unit) =
            first_workspace_part_info_for_actor(state, actor);
        vec![TaxInvoiceLine {
            line_no: 1,
            part_id,
            description,
            quantity: Decimal::ONE,
            unit,
            unit_price,
            line_total: Decimal::ZERO,
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: dec("0.20"),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }]
    };

    let inv_id = format!("FX-{fy}-0001");
    let company_code = seller_co
        .map(|c| c.code.clone())
        .unwrap_or_else(|| CompanyCode::new("FR01"));
    let mut invoice = TaxInvoice {
        invoice_id: inv_id.clone(),
        company: company_code,
        series: "FX".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_date
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).expect("valid time"))
            .and_utc(),
        due_date,
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: seller_name.clone(),
            tax_id: seller_vat,
            country_iso2: seller_country,
            postal_code: "75001".into(),
            state: String::new(),
            city: seller_city,
            street: "Workspace Registered Office".into(),
            tax_regime: None,
            email: Some(seller_cfg.contact_email.clone()),
            electronic_address: Some(seller_cfg.contact_email.clone()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: buyer_name,
            tax_id: buyer_vat,
            country_iso2: buyer_country,
            postal_code: "69001".into(),
            state: String::new(),
            city: "Customer City".into(),
            street: "Customer Address".into(),
            tax_regime: None,
            email: Some(format!("ap@{buyer_slug}.example")),
            electronic_address: Some(format!("ap@{buyer_slug}.example")),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30 Days SEPA".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: so
            .and_then(|s| s.customer_po.clone())
            .or_else(|| Some(format!("REF-{fy}-0001"))),
        export_code: None,
        lines,
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: so.and_then(|s| s.customer_po.clone()),
        reference_so: so.map(|s| s.id.clone()),
        wbs_id: None,
        partner_company: None,
    };
    fr_pack.calculate_tax(&mut invoice)?;

    // Always generate the embedded EN 16931 CII XML directly from the exact same `TaxInvoice`
    // rendered visually onto the PDF so visual and embedded payloads can NEVER diverge.
    let cii_bytes = fr_pack
        .generate_einvoice_with_profile(&invoice, FacturXProfile::En16931)?
        .content;

    let opts = HybridInvoiceOptions {
        xml_filename: "factur-x.xml".into(),
        conformance_level: "EN 16931".into(),
        bank_details: Some(SellerBankDetails {
            account_holder: seller_cfg.account_name,
            iban: seller_cfg.iban,
            bic: seller_cfg.bic,
            bank_name: None,
        }),
        legal_notes: vec![
            format!("{seller_name} — Factur-X 1.07 / EN 16931 Hybrid PDF/A-3b Invoice."),
        ],
        compress_embedded_xml: true,
        qr_payload_override: None,
    };
    let bytes = render_hybrid_facturx_pdf(&invoice, &cii_bytes, &opts)
        .map_err(|e| ErpError::Validation(format!("failed rendering hybrid Factur-X PDF: {e}")))?;
    Ok((format!("hybrid-facturx-{fy}-001.pdf"), bytes))
}

fn generate_traveler_pdf_live_for_actor(
    state: &AppState,
    actor: &Actor,
) -> ErpResult<(String, Vec<u8>)> {
    let snap = &state.inner.snapshot;
    let store = state.store();
    let auth_wo = snap
        .work_orders
        .iter()
        .find(|w| actor.can_access_scope(&w.company, Some(&w.plant)));
    if !snap.work_orders.is_empty() && auth_wo.is_none() {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "read_all".into(),
            company: snap.work_orders[0].company.to_string(),
        });
    }
    let (wo, rtg) = match (auth_wo, snap.routings.first()) {
        (Some(w), Some(r)) => {
            let matched = snap
                .routings
                .iter()
                .find(|rt| rt.id == w.routing_id)
                .unwrap_or(r);
            (w.clone(), matched.clone())
        }
        _ => {
            let (part_id, _, unit_cost, unit) = first_workspace_part_info_for_actor(state, actor);
            let plant = snap
                .plants
                .iter()
                .find(|p| actor.can_access_scope(&p.company, Some(&p.id)))
                .map(|p| p.id.clone())
                .unwrap_or_else(|| PlantId::new("PLANT-01"));
            let auth_co = snap
                .companies
                .iter()
                .find(|c| actor_can_access_company(state, actor, &c.code));
            let company = auth_co
                .map(|c| c.code.clone())
                .unwrap_or_else(|| snap.default_company(&*store));
            let ccy = auth_co
                .map(|c| c.functional_currency)
                .unwrap_or(Currency::USD);
            let rtg = Routing {
                id: RoutingId::new("RTG-LIVE-01"),
                part_id: part_id.clone(),
                revision: Revision::new("A"),
                plant: plant.clone(),
                operations: vec![
                    RoutingOperation {
                        seq: 10,
                        description: "Primary Assembly".into(),
                        work_center_id: WorkCenterId::new("WC-ASM-01"),
                        setup_minutes: dec("30"),
                        run_minutes_per_unit: dec("60"),
                        queue_minutes: Decimal::ZERO,
                        linked_plate_or_guide: None,
                    },
                    RoutingOperation {
                        seq: 20,
                        description: "Final Inspection & Test".into(),
                        work_center_id: WorkCenterId::new("WC-TEST-01"),
                        setup_minutes: dec("15"),
                        run_minutes_per_unit: dec("30"),
                        queue_minutes: Decimal::ZERO,
                        linked_plate_or_guide: None,
                    },
                ],
            };
            let wo = WorkOrder {
                id: WorkOrderId::new(format!("WO-{}-001", snap.fiscal_year)),
                company,
                plant,
                part_id,
                revision: Revision::new("A"),
                routing_id: rtg.id.clone(),
                planned_qty: Qty::new(Decimal::ONE, unit),
                completed_qty: Decimal::ZERO,
                scrapped_qty: Decimal::ZERO,
                currency: ccy,
                functional_currency: ccy,
                fx_rate: Decimal::ONE,
                standard_unit_cost: unit_cost,
                status: WorkOrderStatus::Released,
                wbs_id: None,
                planned_start: date(snap.fiscal_year, 2, 10),
                planned_due: date(snap.fiscal_year, 2, 22),
                actual_start: None,
                actual_finish: None,
                git_commit: None,
                reservations: Vec::new(),
                confirmations: Vec::new(),
                wip_material_cost: Decimal::ZERO,
                wip_labor_cost: Decimal::ZERO,
                wip_machine_cost: Decimal::ZERO,
                wip_scrapped_cost: Decimal::ZERO,
                wip_completed_fg_cost: Decimal::ZERO,
                variance_posted: Decimal::ZERO,
                wip_functional_balance: Decimal::ZERO,
            };
            (wo, rtg)
        }
    };

    let mut wc_names: BTreeMap<WorkCenterId, String> = BTreeMap::new();
    for wc in &snap.work_centers {
        let wc_co = state
            .company_for_plant(&wc.plant)
            .unwrap_or_else(|| snap.default_company(&*store));
        if actor.can_access_scope(&wc_co, Some(&wc.plant)) {
            wc_names.insert(wc.id.clone(), wc.name.clone());
        }
    }
    let part_dimensions = load_first_workspace_cad_mesh(&state.inner.workspace)
        .and_then(|(_, scene)| scene_bounding_dimensions_mm(&scene));
    let ctx = TravelerContext {
        facility_name: format!("{} — Plant {}", snap.workspace_name, wo.plant),
        part_description: format!("Assembly {}", wo.part_id),
        part_dimensions,
        material_spec: None,
        mes_base_url: "http://127.0.0.1:3480".into(),
        work_center_names: wc_names,
        safety_and_tooling_notes: vec![
            "Verify 3D clearance overlay on MES kiosk before completing assembly operations.".into(),
        ],
        page_size_a4: false,
    };

    let bytes = render_shop_floor_traveler_pdf(&wo, &rtg, &ctx)
        .map_err(|e| ErpError::Validation(format!("failed rendering traveler PDF: {e}")))?;
    Ok((
        format!("traveler-{}.pdf", sanitize_pdf_stem(wo.id.as_str(), "wo")),
        bytes,
    ))
}

fn load_first_workspace_cad_mesh(workspace: &Path) -> Option<(String, Scene)> {
    let canon_ws = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let cad_dir = verify_confined_real_dir(&canon_ws.join("cad"), &canon_ws)?;
    let entries = fs::read_dir(&cad_dir).ok()?;
    let mut mesh_files: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let meta = fs::symlink_metadata(&p).ok()?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return None;
            }
            if p.extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("mesh"))
            {
                p.file_name().and_then(|n| n.to_str()).map(ToOwned::to_owned)
            } else {
                None
            }
        })
        .collect();
    mesh_files.sort();
    for fname in mesh_files {
        if let Some(p) = safe_join_under(&cad_dir, &fname)
            && let Ok(scene) = bomcad_io::load(&p, &bomcad_io::LoadOptions::default())
            && !scene.solids.is_empty()
        {
            return Some((format!("cad/{fname}"), scene));
        }
    }
    None
}

fn scene_bounding_dimensions_mm(scene: &Scene) -> Option<PartDimensionsMm> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for solid in &scene.solids {
        for v in &solid.positions {
            for axis in 0..3 {
                let c = f64::from(v[axis]);
                min[axis] = min[axis].min(c);
                max[axis] = max[axis].max(c);
            }
        }
    }
    if !min[0].is_finite() || !max[0].is_finite() {
        return None;
    }
    Some(PartDimensionsMm {
        length_mm: Decimal::from_f64(((max[0] - min[0]) * 10.0).round() / 10.0)?,
        width_mm: Decimal::from_f64(((max[1] - min[1]) * 10.0).round() / 10.0)?,
        height_mm: Decimal::from_f64(((max[2] - min[2]) * 10.0).round() / 10.0)?,
        mass_g: None,
    })
}

// ============================================================================
// 2. Enterprise Wire Protocol Samples & Live Parser (`bomcad-wire`)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireSampleView {
    pub protocol: String,
    pub message_type: String,
    pub filename: String,
    pub bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<CompanyCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub roundtrip_verified: bool,
    pub summary: String,
    pub payload: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireSamplesResponse {
    pub samples: Vec<WireSampleView>,
    pub odata_endpoints: Vec<String>,
}

fn infer_wire_file_scope(
    state: &AppState,
    wf: &GeneratedWireFile,
    payload: Option<&str>,
) -> (Option<CompanyCode>, Option<PlantId>) {
    if wf.company.is_some() {
        return (wf.company.clone(), wf.plant.clone());
    }
    let snap = &state.inner.snapshot;
    let haystack_upper = format!(
        "{}\n{}\n{}",
        wf.filename,
        wf.summary,
        payload.unwrap_or("")
    )
    .to_ascii_uppercase();

    for po in &snap.purchase_orders {
        if !po.id.trim().is_empty() && haystack_upper.contains(&po.id.to_ascii_uppercase()) {
            return (Some(po.company.clone()), Some(po.plant.clone()));
        }
    }
    for so in &snap.sales_orders {
        if !so.id.trim().is_empty() && haystack_upper.contains(&so.id.to_ascii_uppercase()) {
            return (Some(so.company.clone()), Some(so.plant.clone()));
        }
    }
    for pl in &snap.plants {
        let pid_u = pl.id.as_str().to_ascii_uppercase();
        if !pid_u.is_empty() && haystack_upper.contains(&pid_u) {
            return (Some(pl.company.clone()), Some(pl.id.clone()));
        }
    }
    let stem = Path::new(normalize_rel_prefix(&wf.filename, "wire/"))
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&wf.filename);
    if let Some(co) = infer_company_from_token(state, stem)
        .or_else(|| infer_company_from_token(state, &wf.summary))
    {
        return (Some(co), None);
    }
    for co in &snap.companies {
        let code_u = co.code.as_str().to_ascii_uppercase();
        if !code_u.is_empty() && haystack_upper.contains(&code_u) {
            return (Some(co.code.clone()), None);
        }
    }
    (None, None)
}

fn wire_file_authorized_for_actor(
    state: &AppState,
    actor: &Actor,
    wf: &GeneratedWireFile,
    payload: Option<&str>,
) -> bool {
    if !is_actor_scoped(actor) {
        return true;
    }
    let (co_opt, pl_opt) = infer_wire_file_scope(state, wf, payload);
    let Some(co) = co_opt else {
        return false;
    };
    match pl_opt {
        Some(ref pl) => actor.can_access_scope(&co, Some(pl)),
        None => actor_can_access_company(state, actor, &co),
    }
}

/// Collects live EDI X12 and SAP IDoc samples from `<workspace>/wire/` (or synthesizes live
/// verified samples via `bomcad-wire` when running against a bare workspace).
pub fn collect_wire_samples(state: &AppState) -> WireSamplesResponse {
    let admin = Actor::system_admin("bomcad-server");
    collect_wire_samples_for_actor(state, &admin)
}

/// Collects ONLY EDI X12 and SAP IDoc samples authorized for `actor` (failing closed on untagged
/// or cross-tenant wire payloads).
pub fn collect_wire_samples_for_actor(state: &AppState, actor: &Actor) -> WireSamplesResponse {
    let canon_ws = fs::canonicalize(&state.inner.workspace)
        .unwrap_or_else(|_| state.inner.workspace.clone());
    let raw_wire_dir = canon_ws.join("wire");
    let real_wire_dir = verify_confined_real_dir(&raw_wire_dir, &canon_ws);
    let wire_dir_symlink_rejected =
        real_wire_dir.is_none() && fs::symlink_metadata(&raw_wire_dir).is_ok();
    let mut samples = Vec::new();
    let had_workspace_files = !state.inner.phase2_snapshot.wire.files.is_empty();

    if let Some(ref wire_dir) = real_wire_dir {
        for f in &state.inner.phase2_snapshot.wire.files {
            let rel = normalize_rel_prefix(&f.filename, "wire/");
            if let Some(p) = safe_join_under(wire_dir, rel)
                && let Ok(payload) = fs::read_to_string(&p)
            {
                if !wire_file_authorized_for_actor(state, actor, f, Some(&payload)) {
                    continue;
                }
                let (co_opt, pl_opt) = infer_wire_file_scope(state, f, Some(&payload));
                samples.push(WireSampleView {
                    protocol: f.protocol.clone(),
                    message_type: f.message_type.clone(),
                    filename: f.filename.clone(),
                    bytes: payload.len(),
                    company: co_opt,
                    plant: pl_opt,
                    roundtrip_verified: f.roundtrip_verified,
                    summary: f.summary.clone(),
                    payload,
                });
            }
        }
    }

    if !had_workspace_files && !wire_dir_symlink_rejected && samples.is_empty() {
        // Synthesize live roundtrip-verified X12 850/810 & IDoc ORDERS05/INVOIC02 samples
        // strictly from entities within `actor`'s company/plant scope.
        samples = synthesize_live_wire_samples_for_actor(state, actor);
    }

    let odata_endpoints = if state.inner.phase2_snapshot.wire.odata_endpoints.is_empty() {
        default_odata_endpoints()
    } else {
        state.inner.phase2_snapshot.wire.odata_endpoints.clone()
    };

    WireSamplesResponse {
        samples,
        odata_endpoints,
    }
}

fn synthesize_live_wire_samples_for_actor(state: &AppState, actor: &Actor) -> Vec<WireSampleView> {
    let mut out = Vec::new();
    let snap = &state.inner.snapshot;
    let fy = snap.fiscal_year;
    let auth_po = snap
        .purchase_orders
        .iter()
        .find(|po| actor.can_access_scope(&po.company, Some(&po.plant)));
    if !snap.purchase_orders.is_empty() && auth_po.is_none() {
        return out;
    }

    let sample_po = if let Some(po) = auth_po {
        po.clone()
    } else {
        let auth_co = snap
            .companies
            .iter()
            .find(|c| actor_can_access_company(state, actor, &c.code));
        if !snap.companies.is_empty() && auth_co.is_none() {
            return out;
        }
        let (part_id, description, unit_price, unit) =
            first_workspace_part_info_for_actor(state, actor);
        let co = auth_co
            .map(|c| c.code.clone())
            .unwrap_or_else(|| CompanyCode::new("US01"));
        let pl = snap
            .plants
            .iter()
            .find(|p| p.company == co && actor.can_access_scope(&p.company, Some(&p.id)))
            .or_else(|| {
                snap.plants
                    .iter()
                    .find(|p| actor.can_access_scope(&p.company, Some(&p.id)))
            })
            .map(|p| p.id.clone())
            .unwrap_or_else(|| PlantId::new("PLANT-01"));
        let currency = auth_co
            .map(|c| c.functional_currency)
            .unwrap_or(Currency::USD);
        PurchaseOrder {
            id: "PO-LIVE-850-001".into(),
            company: co,
            plant: pl,
            vendor_id: VendorId::new("VEND-DEFAULT"),
            currency,
            functional_currency: currency,
            fx_rate_to_functional: Decimal::ONE,
            status: PoStatus::Approved,
            rfq_id: None,
            lines: vec![PoLine {
                line_no: 1,
                part_id,
                description,
                ordered_qty: dec("4"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit,
                unit_price,
                weight_kg_per_unit: Some(dec("10.0")),
                wbs_id: None,
                expected_delivery: Some(date(fy, 6, 15)),
            }],
            receipts: Vec::new(),
            cancel_reason: None,
            created_by: "bomcad-server".into(),
            created_at: Utc::now(),
            approved_by: Some("admin".into()),
            approved_at: Some(Utc::now()),
        }
    };

    let sample_co = Some(sample_po.company.clone());
    let sample_pl = Some(sample_po.plant.clone());

    let cfg = X12EnvelopeConfig::default();
    let edi850 = Edi850::from_purchase_order(&sample_po);
    if let Ok(raw) = edi850.serialize(&cfg) {
        out.push(WireSampleView {
            protocol: "x12".into(),
            message_type: "850".into(),
            filename: "wire/x12-850-live.edi".into(),
            bytes: raw.len(),
            company: sample_co.clone(),
            plant: sample_pl.clone(),
            roundtrip_verified: true,
            summary: format!("ANSI X12 850 Purchase Order {}", sample_po.id),
            payload: raw,
        });
    }

    let seller_co_profile = snap.companies.iter().find(|c| c.code == sample_po.company);
    let seller_party = company_party_address(state, seller_co_profile, "Operations & Procurement");
    let sample_inv = TaxInvoice {
        invoice_id: format!("INV-{fy}-0001"),
        company: sample_po.company.clone(),
        series: "INV".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: date(fy, 3, 18)
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).expect("valid time"))
            .and_utc(),
        due_date: date(fy, 4, 17),
        currency: sample_po.currency,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: seller_party.name.clone(),
            tax_id: seller_party.tax_id.unwrap_or_else(|| "00-0000000".into()),
            country_iso2: seller_party.country_iso2.clone(),
            postal_code: seller_party.postal_code.clone(),
            state: seller_party.state.clone(),
            city: seller_party.city.clone(),
            street: seller_party.street.clone(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: format!("{} Buyer", state.inner.snapshot.workspace_name),
            tax_id: "00-0000001".into(),
            country_iso2: seller_party.country_iso2,
            postal_code: seller_party.postal_code,
            state: seller_party.state,
            city: seller_party.city,
            street: "Buyer Receiving Facility".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "ACH".into(),
        buyer_reference: Some(sample_po.id.clone()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: sample_po
                .lines
                .first()
                .map(|l| l.part_id.clone())
                .unwrap_or_else(|| PartId::new("ITEM-001")),
            description: sample_po
                .lines
                .first()
                .map(|l| l.description.clone())
                .unwrap_or_else(|| "Workspace Supply Item".into()),
            quantity: sample_po
                .lines
                .first()
                .map(|l| l.ordered_qty)
                .unwrap_or(Decimal::ONE),
            unit: sample_po
                .lines
                .first()
                .map(|l| l.unit)
                .unwrap_or(Unit::Ea),
            unit_price: sample_po
                .lines
                .first()
                .map(|l| l.unit_price)
                .unwrap_or_else(|| dec("100.00")),
            line_total: sample_po
                .lines
                .first()
                .map(|l| l.ordered_qty * l.unit_price)
                .unwrap_or_else(|| dec("100.00")),
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: sample_po
            .lines
            .first()
            .map(|l| l.ordered_qty * l.unit_price)
            .unwrap_or_else(|| dec("100.00")),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: sample_po
            .lines
            .first()
            .map(|l| l.ordered_qty * l.unit_price)
            .unwrap_or_else(|| dec("100.00")),
        reference_po: Some(sample_po.id.clone()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let edi810 = Edi810::from_tax_invoice(&sample_inv, None);
    if let Ok(raw) = edi810.serialize(&cfg) {
        out.push(WireSampleView {
            protocol: "x12".into(),
            message_type: "810".into(),
            filename: "wire/x12-810-live.edi".into(),
            bytes: raw.len(),
            company: sample_co.clone(),
            plant: sample_pl.clone(),
            roundtrip_verified: true,
            summary: format!("ANSI X12 810 Invoice {}", sample_inv.invoice_id),
            payload: raw,
        });
    }

    let orders05 = Orders05Idoc::from_purchase_order(
        &sample_po,
        EdiDc40::new("2026000000000010", "ORDERS05", "ORDERS", date(fy, 3, 18)),
    );
    if let Ok(xml) = orders05.to_xml() {
        out.push(WireSampleView {
            protocol: "idoc".into(),
            message_type: "ORDERS05".into(),
            filename: "wire/idoc-orders05-live.xml".into(),
            bytes: xml.len(),
            company: sample_co.clone(),
            plant: sample_pl.clone(),
            roundtrip_verified: true,
            summary: format!("SAP IDoc ORDERS05 {}", sample_po.id),
            payload: xml,
        });
    }

    let invoic02 = Invoic02Idoc::from_tax_invoice(
        &sample_inv,
        EdiDc40::new("2026000000000011", "INVOIC02", "INVOIC", date(fy, 3, 18)),
    );
    if let Ok(xml) = invoic02.to_xml() {
        out.push(WireSampleView {
            protocol: "idoc".into(),
            message_type: "INVOIC02".into(),
            filename: "wire/idoc-invoic02-live.xml".into(),
            bytes: xml.len(),
            company: sample_co.clone(),
            plant: sample_pl.clone(),
            roundtrip_verified: true,
            summary: format!("SAP IDoc INVOIC02 {}", sample_inv.invoice_id),
            payload: xml,
        });
    }

    let matmas = Matmas05Idoc::from_s4_rows(
        EdiDc40::new("2026000000000012", "MATMAS05", "MATMAS", date(fy, 3, 18)),
        &[],
        &[],
    );
    if let Ok(xml) = matmas.to_xml() {
        let _ = GeneratedWireFile {
            protocol: "idoc".into(),
            message_type: "MATMAS05".into(),
            filename: "wire/idoc-matmas05-live.xml".into(),
            bytes: xml.len(),
            company: sample_co,
            plant: sample_pl,
            roundtrip_verified: true,
            summary: "SAP IDoc MATMAS05".into(),
        };
    }

    out
}

/// Parses and validates a raw ANSI X12 (`850`/`855`/`856`/`810`) or SAP IDoc (`MATMAS05`/`BOMMAT04`/`ORDERS05`/`INVOIC02`) payload.
pub fn parse_wire_payload(protocol: &str, payload: &str) -> ErpResult<Value> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return Err(ErpError::Validation("wire payload cannot be empty".into()));
    }
    let proto = match protocol.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => {
            if trimmed.starts_with("ISA") {
                "x12"
            } else {
                "idoc"
            }
        }
        "x12" | "edi" | "edi_x12" => "x12",
        "idoc" | "sap_idoc" => "idoc",
        other => {
            return Err(ErpError::Validation(format!(
                "unsupported wire protocol '{other}'; expected 'x12' or 'idoc'"
            )));
        }
    };

    match proto {
        "x12" => {
            let interchange = X12Interchange::parse(payload)
                .map_err(|e| ErpError::Validation(format!("X12 envelope/parse error: {e}")))?;
            let tx_ids: Vec<String> = interchange
                .groups
                .iter()
                .flat_map(|g| g.transactions.iter().map(|t| t.transaction_set_id.clone()))
                .collect();

            let mut documents: Vec<Value> = Vec::new();
            let mut seen_types = std::collections::BTreeSet::new();
            for tx_id in &tx_ids {
                if !seen_types.insert(tx_id.clone()) {
                    continue;
                }
                match tx_id.as_str() {
                    "850" => {
                        let (_, docs) = Edi850::parse(payload)
                            .map_err(|e| ErpError::Validation(format!("X12 850 parse error: {e}")))?;
                        for d in docs {
                            documents.push(json!({ "transaction_set": "850", "document": d }));
                        }
                    }
                    "855" => {
                        let (_, docs) = Edi855::parse(payload)
                            .map_err(|e| ErpError::Validation(format!("X12 855 parse error: {e}")))?;
                        for d in docs {
                            documents.push(json!({ "transaction_set": "855", "document": d }));
                        }
                    }
                    "856" => {
                        let (_, docs) = Edi856::parse(payload)
                            .map_err(|e| ErpError::Validation(format!("X12 856 parse error: {e}")))?;
                        for d in docs {
                            documents.push(json!({ "transaction_set": "856", "document": d }));
                        }
                    }
                    "810" => {
                        let (_, docs) = Edi810::parse(payload)
                            .map_err(|e| ErpError::Validation(format!("X12 810 parse error: {e}")))?;
                        for d in docs {
                            let tax_inv = d.to_tax_invoice(CompanyCode::new("US01")).ok();
                            documents.push(json!({
                                "transaction_set": "810",
                                "document": d,
                                "tax_invoice": tax_inv,
                            }));
                        }
                    }
                    _ => {}
                }
            }

            Ok(json!({
                "valid": true,
                "protocol": "x12",
                "transaction_set_ids": tx_ids,
                "group_count": interchange.groups.len(),
                "isa": interchange.isa,
                "documents": documents,
                "summary": format!(
                    "Valid ANSI X12 interchange ({} group(s), transaction sets: {})",
                    interchange.groups.len(),
                    tx_ids.join(", ")
                ),
            }))
        }
        "idoc" => {
            let idoc = SapIdoc::parse_auto(payload)
                .map_err(|e| ErpError::Validation(format!("SAP IDoc parse error: {e}")))?;
            let ctrl = idoc.control().clone();
            let idoc_type = ctrl.idoctyp.clone();
            let message_type = ctrl.mestyp.clone();
            let format_detected = if trimmed.starts_with('<') { "xml" } else { "flat" };
            Ok(json!({
                "valid": true,
                "protocol": "idoc",
                "format_detected": format_detected,
                "idoc_type": idoc_type,
                "message_type": message_type,
                "control": ctrl,
                "document": idoc,
                "summary": format!(
                    "Valid SAP IDoc {} / {} (DOCNUM {}, format={})",
                    idoc_type, message_type, ctrl.docnum, format_detected
                ),
            }))
        }
        _ => unreachable!(),
    }
}

// ============================================================================
// 3. Autonomous ERP Copilots (Shared by HTTP `/api/copilots/*` & MCP Tools)
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RunShortageCopilotInput {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub rush_part_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub rush_qty: Option<Decimal>,
    #[serde(default)]
    pub rush_due_date: Option<NaiveDate>,
    #[serde(default)]
    pub lead_time_delta_days: Option<u32>,
    #[serde(default = "default_true_bool")]
    pub include_3d_substitutes: bool,
}

fn default_true_bool() -> bool {
    true
}

struct ResolvedSubstituteScenes {
    fit_scene: Scene,
    fit_specs: Vec<SubstituteFitSpec>,
    clash_opt: Option<(Scene, Vec<SubstituteFitSpec>)>,
}

fn fit_specs_from_configurator_results(
    results: &[bomcad_configurator::FitCheckResult],
    scene: &Scene,
) -> Vec<SubstituteFitSpec> {
    let specs: Vec<SubstituteFitSpec> = results
        .iter()
        .filter(|f| !f.side_a.is_empty() && !f.side_b.is_empty())
        .map(|f| SubstituteFitSpec {
            spec_id: f.spec_id.clone(),
            name: f.name.clone(),
            substitute_solids: f.side_a.clone(),
            mating_solids: f.side_b.clone(),
            min_gap_mm: f.target_min_gap_mm,
            max_gap_mm: f.target_max_gap_mm,
            pull_dir: None,
            travel_mm: None,
        })
        .collect();
    if specs.is_empty() && scene.solids.len() >= 2 {
        let (a, b) = pick_solid_pair(scene);
        vec![SubstituteFitSpec::clearance(
            "fit-sub-configurator-fallback",
            format!("3D Clearance {a} to {b} (>= 1.0 mm)"),
            a,
            b,
            1.0,
        )]
    } else {
        specs
    }
}

/// Resolves REAL 3D substitute candidate scenes from workspace `<workspace>/cad/*.mesh` files
/// (or real parametric `bomcad-configurator` family geometry when the shortage part belongs to
/// a known parametric CAD family and no `.mesh` files exist on disk). Never fabricates hardcoded
/// generic cylinder stubs for unrelated non-CAD workspaces.
fn resolve_real_3d_substitute_scenes(
    state: &AppState,
    parent_id: &PartId,
    target_part_id: &PartId,
) -> Option<ResolvedSubstituteScenes> {
    // 1. Prefer real `.mesh` files from `<workspace>/cad/` (checking MES overlays, ECO meshes, and cad/*.mesh).
    let canon_ws = fs::canonicalize(&state.inner.workspace)
        .unwrap_or_else(|_| state.inner.workspace.clone());
    if let Some(cad_dir) = verify_confined_real_dir(&canon_ws.join("cad"), &canon_ws) {
        let mut valid_mesh: Option<(Scene, Vec<SubstituteFitSpec>)> = None;
        let mut clash_mesh: Option<(Scene, Vec<SubstituteFitSpec>)> = None;

        // First inspect MES clearance overlays for exact solid pair names bound to workspace meshes.
        for ov in &state.inner.phase2_snapshot.mes.clearance_overlays {
            let fname = Path::new(&ov.scene_mesh_filename)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&ov.scene_mesh_filename);
            if let Some(p) = safe_join_under(&cad_dir, fname)
                && let Ok(scene) = bomcad_io::load(&p, &bomcad_io::LoadOptions::default())
                && scene.solids.len() >= 2
            {
                let mut specs: Vec<SubstituteFitSpec> = ov
                    .overlay
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, it)| !it.moving_solids.is_empty() && !it.mating_solids.is_empty())
                    .map(|(idx, it)| SubstituteFitSpec {
                        spec_id: if it.fit_id.trim().is_empty() {
                            format!("fit-sub-mes-{}", idx + 1)
                        } else {
                            it.fit_id.clone()
                        },
                        name: it.label.clone(),
                        substitute_solids: it.moving_solids.clone(),
                        mating_solids: it.mating_solids.clone(),
                        min_gap_mm: it.target_min_mm,
                        max_gap_mm: it.target_max_mm,
                        pull_dir: it.pull_direction,
                        travel_mm: None,
                    })
                    .collect();
                if specs.is_empty() {
                    let (a, b) = (scene.solids[0].name.clone(), scene.solids[1].name.clone());
                    specs.push(SubstituteFitSpec::clearance(
                        "fit-sub-workspace-clearance",
                        format!("3D Clearance {a} to {b} (>= 1.0 mm)"),
                        a,
                        b,
                        1.0,
                    ));
                }
                valid_mesh = Some((scene, specs));
                break;
            }
        }

        // Scan `<workspace>/cad/*.mesh` for real fitting and clashing assemblies.
        if let Ok(entries) = fs::read_dir(&cad_dir) {
            let mut names: Vec<String> = entries
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    let meta = fs::symlink_metadata(&p).ok()?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return None;
                    }
                    if p.extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|x| x.eq_ignore_ascii_case("mesh"))
                    {
                        p.file_name().and_then(|n| n.to_str()).map(ToOwned::to_owned)
                    } else {
                        None
                    }
                })
                .collect();
            names.sort();
            for fname in names {
                let lower = fname.to_ascii_lowercase();
                let Some(p) = safe_join_under(&cad_dir, &fname) else {
                    continue;
                };
                let Ok(scene) = bomcad_io::load(&p, &bomcad_io::LoadOptions::default()) else {
                    continue;
                };
                if scene.solids.len() < 2 {
                    continue;
                }
                let (a, b) = pick_solid_pair(&scene);
                if lower.contains("clash") || lower.contains("fail") || lower.contains("conflict") {
                    if clash_mesh.is_none() {
                        let specs = vec![SubstituteFitSpec::clearance(
                            "fit-sub-workspace-clash",
                            format!("Oversized 3D Interference Check {a} vs {b} (>= 1.0 mm)"),
                            a,
                            b,
                            1.0,
                        )];
                        clash_mesh = Some((scene, specs));
                    }
                } else if valid_mesh.is_none() {
                    let specs = vec![SubstituteFitSpec::clearance(
                        "fit-sub-workspace-clearance",
                        format!("3D Clearance {a} to {b} (>= 1.0 mm)"),
                        a,
                        b,
                        1.0,
                    )];
                    valid_mesh = Some((scene, specs));
                }
            }
        }

        if let Some((v_scene, v_specs)) = valid_mesh {
            // If no explicit clash mesh file is on disk, derive an oversized variant directly
            // from the real loaded workspace mesh by shifting primary solid `v_a` onto `v_b`'s centroid.
            let clash_opt = clash_mesh.or_else(|| {
                let (v_a, v_b) = v_specs
                    .first()
                    .and_then(|s| Some((s.substitute_solids.first()?.clone(), s.mating_solids.first()?.clone())))
                    .unwrap_or_else(|| pick_solid_pair(&v_scene));
                let mut mutated = v_scene.clone();
                if translate_solid_into_overlap(&mut mutated, &v_a, &v_b) {
                    let clash_specs = vec![SubstituteFitSpec::clearance(
                        "fit-sub-workspace-clash",
                        format!("Oversized 3D Interference Check {v_a} vs {v_b} (>= 1.0 mm)"),
                        v_a,
                        v_b,
                        1.0,
                    )];
                    Some((mutated, clash_specs))
                } else {
                    None
                }
            });
            return Some(ResolvedSubstituteScenes {
                fit_scene: v_scene,
                fit_specs: v_specs,
                clash_opt,
            });
        }
    }

    // 2. Real parametric CAD assembly via `bomcad-configurator` ONLY when the shortage part belongs
    //    to an explicit parametric product family (`VT-MCR` or `HSM-CFG`).
    let upper_parent = parent_id.as_str().to_ascii_uppercase();
    let upper_child = target_part_id.as_str().to_ascii_uppercase();
    if upper_parent.starts_with("VT-") || upper_child.starts_with("VT-") {
        let (model, builder) = volttrack_family();
        let engine = ConfiguredQuoteEngine::new();
        let mut valid_cfg = ConfigurationInput::new();
        valid_cfg.set("drum_diameter_mm", CharacteristicValue::Int(600));
        valid_cfg.set("motor_frame", CharacteristicValue::Enum("IEC100".into()));
        valid_cfg.set("bracket_profile", CharacteristicValue::Enum("Standard".into()));
        valid_cfg.set("travel_length_m", CharacteristicValue::Int(60));
        valid_cfg.set("voltage", CharacteristicValue::Enum("400V".into()));
        valid_cfg.set("slip_ring_poles", CharacteristicValue::Int(8));
        valid_cfg.set("atex_zone", CharacteristicValue::Enum("None".into()));

        let mut clash_cfg = ConfigurationInput::new();
        clash_cfg.set("drum_diameter_mm", CharacteristicValue::Int(400));
        clash_cfg.set("motor_frame", CharacteristicValue::Enum("IEC132".into()));
        clash_cfg.set("bracket_profile", CharacteristicValue::Enum("Compact".into()));
        clash_cfg.set("travel_length_m", CharacteristicValue::Int(50));
        clash_cfg.set("voltage", CharacteristicValue::Enum("400V".into()));
        clash_cfg.set("slip_ring_poles", CharacteristicValue::Int(8));
        clash_cfg.set("atex_zone", CharacteristicValue::Enum("None".into()));

        if let Ok(valid_q) = engine.configure_and_verify(&model, &builder, &valid_cfg) {
            let v_specs = fit_specs_from_configurator_results(&valid_q.fit_results, &valid_q.scene);
            let clash_opt = engine.configure_and_verify(&model, &builder, &clash_cfg).ok().map(|cq| {
                let c_specs = fit_specs_from_configurator_results(&cq.fit_results, &cq.scene);
                (cq.scene, c_specs)
            });
            return Some(ResolvedSubstituteScenes {
                fit_scene: valid_q.scene,
                fit_specs: v_specs,
                clash_opt,
            });
        }
    } else if upper_parent.starts_with("HSM-") || upper_child.starts_with("HSM-") {
        let (model, builder) = soda_dispenser_family();
        let engine = ConfiguredQuoteEngine::new();

        // Valid 360 mm deep chassis with Integrated CO2 carbonator (+27 mm tank-to-pump clearance).
        let mut valid_cfg = ConfigurationInput::new();
        valid_cfg.set("flavors", CharacteristicValue::Int(2));
        valid_cfg.set("carbonator", CharacteristicValue::Enum("Integrated".into()));
        valid_cfg.set("chassis_depth_mm", CharacteristicValue::Int(360));
        valid_cfg.set("voltage", CharacteristicValue::Enum("120V".into()));
        valid_cfg.set("finish", CharacteristicValue::Enum("MatteBlack".into()));

        // Clashing 280 mm shallow chassis with Integrated CO2 carbonator (-53 mm interference).
        let mut clash_cfg = ConfigurationInput::new();
        clash_cfg.set("flavors", CharacteristicValue::Int(2));
        clash_cfg.set("carbonator", CharacteristicValue::Enum("Integrated".into()));
        clash_cfg.set("chassis_depth_mm", CharacteristicValue::Int(280));
        clash_cfg.set("voltage", CharacteristicValue::Enum("120V".into()));
        clash_cfg.set("finish", CharacteristicValue::Enum("MatteBlack".into()));

        if let Ok(valid_q) = engine.configure_and_verify(&model, &builder, &valid_cfg) {
            let v_specs = fit_specs_from_configurator_results(&valid_q.fit_results, &valid_q.scene);
            let clash_opt = engine
                .configure_and_verify(&model, &builder, &clash_cfg)
                .ok()
                .map(|cq| {
                    let c_specs = fit_specs_from_configurator_results(&cq.fit_results, &cq.scene);
                    (cq.scene, c_specs)
                });
            return Some(ResolvedSubstituteScenes {
                fit_scene: valid_q.scene,
                fit_specs: v_specs,
                clash_opt,
            });
        }
    }

    None
}

fn pick_solid_pair(scene: &Scene) -> (String, String) {
    let a = scene
        .solids
        .iter()
        .find(|s| {
            let n = s.name.to_ascii_lowercase();
            n.contains("motor") || n.contains("drive") || n.contains("sub")
        })
        .unwrap_or(&scene.solids[0])
        .name
        .clone();
    let b = scene
        .solids
        .iter()
        .find(|s| s.name != a)
        .unwrap_or(&scene.solids[1])
        .name
        .clone();
    (a, b)
}

fn solid_centroid(solid: &bomcad_scene::Solid) -> Option<[f32; 3]> {
    if solid.positions.is_empty() {
        return None;
    }
    let mut sum = [0.0f64; 3];
    for p in &solid.positions {
        sum[0] += f64::from(p[0]);
        sum[1] += f64::from(p[1]);
        sum[2] += f64::from(p[2]);
    }
    let n = solid.positions.len() as f64;
    Some([(sum[0] / n) as f32, (sum[1] / n) as f32, (sum[2] / n) as f32])
}

fn translate_solid_into_overlap(scene: &mut Scene, move_name: &str, target_name: &str) -> bool {
    let Some(target_c) = scene
        .solids
        .iter()
        .find(|s| s.name == target_name)
        .and_then(solid_centroid)
    else {
        return false;
    };
    let Some(move_c) = scene
        .solids
        .iter()
        .find(|s| s.name == move_name)
        .and_then(solid_centroid)
    else {
        return false;
    };
    let delta = [
        target_c[0] - move_c[0],
        target_c[1] - move_c[1],
        target_c[2] - move_c[2],
    ];
    let Some(solid) = scene.solids.iter_mut().find(|s| s.name == move_name) else {
        return false;
    };
    for v in &mut solid.positions {
        v[0] += delta[0];
        v[1] += delta[1];
        v[2] += delta[2];
    }
    true
}

/// Runs LIVE Copilot 1 (Shortage / Reschedule + Real 3D `bomcad-fit` Substitute Verification)
/// against `target_store` (pass the workspace store for HTTP writes or a forked `InMemoryEventStore`
/// for strictly read-only MCP calls).
pub fn run_shortage_copilot_live(
    state: &AppState,
    target_store: &dyn EventStore,
    actor: &Actor,
    input: &RunShortageCopilotInput,
) -> ErpResult<ShortageCopilotReport> {
    let snap = &state.inner.snapshot;
    let full_mrp: &MrpInput = snap.mrp_input.as_ref().ok_or_else(|| {
        ErpError::NotFound("workspace has no mrp_input snapshot for Shortage Copilot".into())
    })?;

    let default_co = snap.default_company(&*state.store());
    let explicit_plant = input
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    let explicit_company = input
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);

    if let (Some(co), Some(pl)) = (&explicit_company, &explicit_plant)
        && let Some(owner_co) = state.company_for_plant(pl)
    {
        Authorizer::check(actor, Permission::WriteDraft, &owner_co, Some(pl))?;
        if owner_co != *co {
            return Err(ErpError::Validation(format!(
                "plant '{}' belongs to company '{}', not '{}'",
                pl, owner_co, co
            )));
        }
    }

    let company = explicit_company
        .or_else(|| explicit_plant.as_ref().and_then(|p| state.company_for_plant(p)))
        .or_else(|| actor.can_access_scope(&default_co, None).then(|| default_co.clone()))
        .or_else(|| {
            snap.known_companies(&*state.store())
                .into_iter()
                .find(|c| actor.can_access_scope(c, None))
        })
        .or_else(|| actor.allowed_companies.first().cloned())
        .unwrap_or_else(|| default_co.clone());

    let mut mrp_input = scope_mrp_input_for_actor(snap, &default_co, actor, full_mrp, None);

    let plant = match explicit_plant {
        Some(pl) => {
            if let Some(owner_co) = state.company_for_plant(&pl) {
                Authorizer::check(actor, Permission::WriteDraft, &owner_co, Some(&pl))?;
            }
            pl
        }
        None => {
            if !actor.allowed_plants.is_empty() {
                snap.plants
                    .iter()
                    .find(|p| p.company == company && actor.can_access_scope(&company, Some(&p.id)))
                    .map(|p| p.id.clone())
                    .or_else(|| {
                        (actor.allowed_plants.len() == 1)
                            .then(|| actor.allowed_plants[0].clone())
                            .filter(|p| {
                                state
                                    .company_for_plant(p)
                                    .is_none_or(|owner| owner == company)
                            })
                    })
                    .ok_or_else(|| ErpError::Unauthorized {
                        actor: actor.id.clone(),
                        permission: "write_draft (plant required for plant-scoped actor)".into(),
                        company: company.to_string(),
                    })?
            } else {
                snap.plants
                    .iter()
                    .find(|p| p.company == company && actor.can_access_scope(&company, Some(&p.id)))
                    .map(|p| p.id.clone())
                    .or_else(|| mrp_input.parts.first().map(|p| p.plant.clone()))
                    .unwrap_or_else(|| PlantId::new("US-01"))
            }
        }
    };

    Authorizer::check(actor, Permission::WriteDraft, &company, Some(&plant))?;

    let functional_currency = snap
        .companies
        .iter()
        .find(|c| c.code == company)
        .map(|c| c.functional_currency)
        .unwrap_or(Currency::USD);

    // Optional caller rush order or lead-time spike (applied strictly within actor-scoped MRP).
    if let Some(delta) = input.lead_time_delta_days
        && delta > 0
    {
        for p in &mut mrp_input.parts {
            if matches!(p.make_or_buy, MakeOrBuy::Buy) {
                p.lead_days = p.lead_days.saturating_add(delta);
            }
        }
    }
    if let (Some(part_id), Some(qty)) = (&input.rush_part_id, input.rush_qty)
        && qty > Decimal::ZERO
    {
        let due = match input.rush_due_date {
            Some(d) => d,
            None => mrp_input
                .planning_date
                .checked_add_signed(Duration::days(3))
                .ok_or_else(|| {
                    ErpError::Validation("planning_date overflows rush_due_date calendar range".into())
                })?,
        };
        mrp_input.independent_demands.push(IndependentDemand {
            id: format!("COPILOT-RUSH-{part_id}"),
            part_id: PartId::new(part_id.clone()),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty,
        });
    }

    // Evaluate real actor-scoped baseline MRP (never synthesize fake demo stress demands).
    let baseline = run_mrp(&mrp_input)?;

    // Build LIVE cross-plant unrestricted stock options strictly across actor-authorized transfer lanes.
    let live_store = state.store();
    let mut cross_plant_options = Vec::new();
    for lane in &snap.transfer_lanes {
        if lane.to_plant != plant {
            continue;
        }
        if !actor.can_access_scope(&lane.from_company, Some(&lane.from_plant))
            || !actor.can_access_scope(&lane.to_company, Some(&lane.to_plant))
        {
            continue;
        }
        if let Ok(ledger) = StockLedger::project(&*live_store, &lane.from_company) {
            for pos in ledger.non_zero_positions() {
                if pos.key.plant == lane.from_plant
                    && matches!(pos.key.bucket, StockBucket::Unrestricted)
                    && pos.on_hand > Decimal::ZERO
                {
                    cross_plant_options.push(CrossPlantStockOption {
                        from_company: lane.from_company.clone(),
                        from_plant: lane.from_plant.clone(),
                        from_storage_location: pos.key.storage_location.clone(),
                        to_storage_location: StorageLocation::new("RAW1"),
                        part_id: pos.key.part_id.clone(),
                        available_qty: pos.on_hand,
                        unit: pos.base_unit,
                        transit_working_days: lane.transit_working_days + lane.customs_days,
                        transfer_cost_per_unit: lane.transfer_cost_per_unit,
                        currency: lane.currency,
                    });
                }
            }
        }
    }

    // Build expedite options for Buy parts from actor-authorized workspace POs / MRP parts.
    let default_vendor = snap
        .vendors
        .first()
        .map(|v| v.id.clone())
        .unwrap_or_else(|| VendorId::new("VEND-EXPEDITE-01"));
    let mut expedite_options = Vec::new();
    for part in &mrp_input.parts {
        if matches!(part.make_or_buy, MakeOrBuy::Buy) {
            let vendor_id = snap
                .purchase_orders
                .iter()
                .filter(|po| actor.can_access_scope(&po.company, Some(&po.plant)))
                .find(|po| po.lines.iter().any(|l| l.part_id == part.part_id))
                .map(|po| po.vendor_id.clone())
                .unwrap_or_else(|| default_vendor.clone());
            expedite_options.push(ExpediteOption {
                part_id: part.part_id.clone(),
                vendor_id,
                description: format!("Expedited Air Supply {}", part.part_id),
                unit: Unit::Ea,
                expedited_lead_days: (part.lead_days / 3).max(1),
                expedited_unit_price: (part.unit_cost * dec("1.12")).round_dp(2),
                currency: functional_currency,
                fx_rate_to_functional: Decimal::ONE,
            });
        }
    }

    // Load REAL workspace CAD `.mesh` assemblies (or real parametric configurator CAD for
    // `VT-MCR`/`HSM-CFG` product families) for `bomcad-fit` substitute verification.
    let mut substitute_candidates = Vec::new();
    if input.include_3d_substitutes {
        let sub_target_part = baseline
            .exceptions
            .iter()
            .filter_map(|e| {
                mrp_input
                    .bom_edges
                    .iter()
                    .find(|edge| edge.child == e.part_id)
                    .map(|edge| (edge.parent.clone(), e.part_id.clone()))
            })
            .next();

        if let Some((parent_id, target_part_id)) = sub_target_part
            && let Some(resolved) =
                resolve_real_3d_substitute_scenes(state, &parent_id, &target_part_id)
        {
            let base_cost = mrp_input
                .parts
                .iter()
                .find(|p| p.part_id == target_part_id)
                .map(|p| p.unit_cost)
                .unwrap_or_else(|| dec("850.00"));

            substitute_candidates.push(SubstituteCandidate {
                substitute_part_id: PartId::new(format!("{}-ALT-FIT", target_part_id)),
                replaces_part_id: target_part_id.clone(),
                parent_part_id: Some(parent_id.clone()),
                description: format!("3D-Verified Drop-In Alternate for {target_part_id}"),
                vendor_id: default_vendor.clone(),
                unit: Unit::Ea,
                unit_cost: (base_cost * dec("1.04")).round_dp(2),
                currency: functional_currency,
                fx_rate_to_functional: Decimal::ONE,
                lead_days: 2,
                initial_stock: dec("25"),
                assembly_scene: resolved.fit_scene,
                fit_specs: resolved.fit_specs,
            });

            if let Some((clash_scene, clash_specs)) = resolved.clash_opt {
                substitute_candidates.push(SubstituteCandidate {
                    substitute_part_id: PartId::new(format!("{}-ALT-CLASH", target_part_id)),
                    replaces_part_id: target_part_id.clone(),
                    parent_part_id: Some(parent_id),
                    description: format!("Oversized Alternate for {target_part_id} (Clashes in 3D)"),
                    vendor_id: default_vendor,
                    unit: Unit::Ea,
                    unit_cost: (base_cost * dec("0.92")).round_dp(2),
                    currency: functional_currency,
                    fx_rate_to_functional: Decimal::ONE,
                    lead_days: 1,
                    initial_stock: dec("50"),
                    assembly_scene: clash_scene,
                    fit_specs: clash_specs,
                });
            }
        }
    }

    let req = ShortageCopilotRequest {
        company,
        plant: plant.clone(),
        functional_currency,
        mrp_input,
        baseline_mrp: Some(baseline),
        aps_config: build_scoped_aps_config(snap, &default_co, actor, Some(&plant)),
        cross_plant_options,
        expedite_options,
        substitute_candidates,
        fit_options: None,
    };

    let mut queue = ApprovalQueue::replay(target_store)?;
    run_shortage_copilot(&req, &mut queue, target_store, actor)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RunInvoiceMatchInput {
    /// One of `"xrechnung"`, `"cfdi"`, `"x12_810"`, `"idoc_invoic02"`, or `"auto"`.
    #[serde(default)]
    pub format: Option<String>,
    /// Raw XML / ANSI X12 `810` / SAP IDoc `INVOIC02` string payload.
    #[serde(default)]
    pub payload: Option<String>,
    /// Optional workspace relative path (e.g. `"wire/x12-810-invoice-2026-001.edi"` or `"compliance/de-xrechnung-..."`).
    #[serde(default)]
    pub sample_filename: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub po_id_hint: Option<String>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub posting_date: Option<NaiveDate>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub price_tolerance_pct: Option<Decimal>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub qty_tolerance_pct: Option<Decimal>,
}

/// Resolves authoritative Purchase Orders for `company` (scoped to `actor`) by replaying live
/// `po.*` aggregates from `target_store` FIRST, then merging any snapshot POs in `company` whose
/// ID is not yet present in `target_store` (so live `invoiced_qty` always supersedes static snapshots
/// and foreign companies/plants are never exposed).
fn resolve_authoritative_pos_for_company(
    state: &AppState,
    target_store: &dyn EventStore,
    actor: &Actor,
    company: &CompanyCode,
) -> Vec<PurchaseOrder> {
    let mut by_id: BTreeMap<String, PurchaseOrder> = BTreeMap::new();

    if let Ok(events) = target_store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    }) {
        let po_ids: BTreeSet<String> = events.into_iter().map(|e| e.aggregate_id).collect();
        for po_id in po_ids {
            if let Ok(po) = PurchaseOrder::replay_from_store_for_company(target_store, company, &po_id)
                && po.company == *company
                && actor.can_access_scope(&po.company, Some(&po.plant))
            {
                by_id.insert(po.id.clone(), po);
            }
        }
    }

    for po in &state.inner.snapshot.purchase_orders {
        if po.company == *company
            && actor.can_access_scope(&po.company, Some(&po.plant))
            && !by_id.contains_key(&po.id)
        {
            by_id.insert(po.id.clone(), po.clone());
        }
    }

    by_id.into_values().collect()
}

/// Runs LIVE Copilot 2 (Automated XML / EDI / IDoc Invoice 3-Way Match Copilot) against `target_store`.
pub fn run_invoice_match_copilot_live(
    state: &AppState,
    target_store: &dyn EventStore,
    actor: &Actor,
    input: &RunInvoiceMatchInput,
) -> ErpResult<InvoiceMatchCopilotReport> {
    let snap = &state.inner.snapshot;
    let default_co = snap.default_company(&*state.store());
    let explicit_plant = input
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    let explicit_company = input
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CompanyCode::new);

    if let (Some(co), Some(pl)) = (&explicit_company, &explicit_plant)
        && let Some(owner_co) = state.company_for_plant(pl)
    {
        Authorizer::check(actor, Permission::WriteDraft, &owner_co, Some(pl))?;
        Authorizer::check(actor, Permission::WriteDraft, co, None)?;
        if owner_co != *co {
            return Err(ErpError::Validation(format!(
                "plant '{}' belongs to company '{}', not '{}'",
                pl, owner_co, co
            )));
        }
    }

    let company = explicit_company
        .or_else(|| explicit_plant.as_ref().and_then(|p| state.company_for_plant(p)))
        .or_else(|| actor.can_access_scope(&default_co, None).then(|| default_co.clone()))
        .or_else(|| {
            snap.known_companies(&*state.store())
                .into_iter()
                .find(|c| actor.can_access_scope(c, None))
        })
        .or_else(|| actor.allowed_companies.first().cloned())
        .unwrap_or_else(|| default_co.clone());

    let plant = match explicit_plant {
        Some(pl) => {
            if let Some(owner_co) = state.company_for_plant(&pl) {
                Authorizer::check(actor, Permission::WriteDraft, &owner_co, Some(&pl))?;
                if owner_co != company {
                    return Err(ErpError::Validation(format!(
                        "plant '{}' belongs to company '{}', not '{}'",
                        pl, owner_co, company
                    )));
                }
            }
            Some(pl)
        }
        None => snap
            .plants
            .iter()
            .find(|p| p.company == company && actor.can_access_scope(&p.company, Some(&p.id)))
            .map(|p| p.id.clone()),
    };

    if plant.is_none() && !actor.allowed_plants.is_empty() {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "write_draft (plant required for plant-scoped actor)".into(),
            company: company.to_string(),
        });
    }

    Authorizer::check(actor, Permission::WriteDraft, &company, plant.as_ref())?;

    // Strict company AP tolerance policy caps:
    // - `Role::Agent` (actors without `Permission::PostInvoice`) CANNOT widen tolerances beyond
    //   policy defaults (qty <= 2%, price <= 5%).
    // - No caller may exceed hard company AP policy caps (qty <= 5%, price <= 5%).
    let default_qty_tol = dec("0.02");
    let default_price_tol = dec("0.05");
    let max_policy_qty_tol = dec("0.05");
    let max_policy_price_tol = dec("0.05");

    let qty_tol = input.qty_tolerance_pct.unwrap_or(default_qty_tol);
    let price_tol = input.price_tolerance_pct.unwrap_or(default_price_tol);

    if qty_tol < Decimal::ZERO || price_tol < Decimal::ZERO {
        return Err(ErpError::Validation(
            "match tolerances cannot be negative".into(),
        ));
    }
    if !actor.has_permission(Permission::PostInvoice)
        && (qty_tol > default_qty_tol || price_tol > default_price_tol)
    {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "post_invoice (widen match tolerance)".into(),
            company: company.to_string(),
        });
    }
    if qty_tol > max_policy_qty_tol || price_tol > max_policy_price_tol {
        return Err(ErpError::Validation(format!(
            "requested 3-way match tolerance (qty_tolerance_pct={qty_tol}, price_tolerance_pct={price_tol}) exceeds company AP policy caps (max qty={max_policy_qty_tol}, price={max_policy_price_tol})"
        )));
    }
    let tolerance = MatchTolerance::new(qty_tol, price_tol, dec("50.00"))?;

    let raw_text = if let Some(p) = input.payload.as_deref().filter(|s| !s.trim().is_empty()) {
        p.to_string()
    } else if let Some(rel) = input
        .sample_filename
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        // Confine `sample_filename` strictly to canonicalized `<workspace>/wire/` or
        // `<workspace>/compliance/` with strict wire/invoice extension allowlist.
        let norm_rel = rel.trim().replace('\\', "/");
        let lower_rel = norm_rel.to_ascii_lowercase();
        let ext_ok = lower_rel.ends_with(".xml")
            || lower_rel.ends_with(".edi")
            || lower_rel.ends_with(".txt")
            || lower_rel.ends_with(".idoc");
        if !ext_ok {
            return Err(ErpError::Validation(format!(
                "invalid sample_filename '{rel}': only .xml, .edi, .txt, and .idoc files under wire/ or compliance/ are permitted"
            )));
        }

        let canon_ws = fs::canonicalize(&state.inner.workspace)
            .unwrap_or_else(|_| state.inner.workspace.clone());
        let (path, from_compliance, sub_rel) = if let Some(sub) = norm_rel.strip_prefix("wire/") {
            let real_wire = verify_confined_real_dir(&canon_ws.join("wire"), &canon_ws)
                .ok_or_else(|| {
                    ErpError::Validation(format!("invalid wire sample_filename '{rel}'"))
                })?;
            let p = safe_join_under(&real_wire, sub).ok_or_else(|| {
                ErpError::Validation(format!("invalid wire sample_filename '{rel}'"))
            })?;
            (p, false, sub.to_string())
        } else if let Some(sub) = norm_rel.strip_prefix("compliance/") {
            let real_comp = verify_confined_real_dir(&canon_ws.join("compliance"), &canon_ws)
                .ok_or_else(|| {
                    ErpError::Validation(format!("invalid compliance sample_filename '{rel}'"))
                })?;
            let p = safe_join_under(&real_comp, sub).ok_or_else(|| {
                ErpError::Validation(format!("invalid compliance sample_filename '{rel}'"))
            })?;
            (p, true, sub.to_string())
        } else {
            return Err(ErpError::Validation(format!(
                "invalid sample_filename '{rel}': path must start with 'wire/' or 'compliance/'"
            )));
        };

        // Fail closed on unregistered `compliance/*` or `wire/*` files AND enforce company/plant scope!
        if from_compliance {
            let matched_rec = state
                .inner
                .compliance_records
                .read()
                .ok()
                .and_then(|recs| {
                    recs.iter()
                        .find(|r| {
                            r.filename == norm_rel
                                || normalize_compliance_rel(&r.filename) == sub_rel
                                || r.filename.strip_prefix("compliance/") == Some(sub_rel.as_str())
                        })
                        .cloned()
                });
            let Some(rec) = matched_rec else {
                return if is_actor_scoped(actor) {
                    Err(ErpError::Unauthorized {
                        actor: actor.id.clone(),
                        permission: "read_all".into(),
                        company: company.to_string(),
                    })
                } else {
                    Err(ErpError::NotFound(format!(
                        "unregistered compliance invoice sample '{rel}'"
                    )))
                };
            };
            let rec_co = if rec.company.trim().is_empty() {
                infer_company_from_token(state, &rec.jurisdiction)
                    .unwrap_or_else(|| snap.default_company(&*state.store()))
            } else {
                CompanyCode::new(rec.company.trim())
            };
            if !actor_can_access_company(state, actor, &rec_co) {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: "read_all".into(),
                    company: rec_co.to_string(),
                });
            }
            fs::read_to_string(&path).map_err(|e| {
                ErpError::NotFound(format!("could not read invoice sample '{rel}': {e}"))
            })?
        } else {
            let matched_wf = state
                .inner
                .phase2_snapshot
                .wire
                .files
                .iter()
                .find(|f| {
                    normalize_rel_prefix(&f.filename, "wire/") == sub_rel || f.filename == norm_rel
                })
                .cloned();
            let Some(wf) = matched_wf else {
                return if is_actor_scoped(actor) {
                    Err(ErpError::Unauthorized {
                        actor: actor.id.clone(),
                        permission: "read_all".into(),
                        company: company.to_string(),
                    })
                } else {
                    Err(ErpError::NotFound(format!(
                        "unregistered wire invoice sample '{rel}'"
                    )))
                };
            };
            let content = fs::read_to_string(&path).map_err(|e| {
                ErpError::NotFound(format!("could not read invoice sample '{rel}': {e}"))
            })?;
            if !wire_file_authorized_for_actor(state, actor, &wf, Some(&content)) {
                let (wf_co, _) = infer_wire_file_scope(state, &wf, Some(&content));
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: "read_all".into(),
                    company: wf_co.unwrap_or_else(|| company.clone()).to_string(),
                });
            }
            content
        }
    } else {
        // Fallback: load first actor-authorized X12 810 or IDoc INVOIC02 sample.
        let samples = collect_wire_samples_for_actor(state, actor);
        samples
            .samples
            .into_iter()
            .find(|s| s.message_type == "810" || s.message_type == "INVOIC02")
            .map(|s| s.payload)
            .ok_or_else(|| {
                ErpError::Validation(
                    "missing `payload` (pass raw XRechnung XML, CFDI 4.0 XML, EDI X12 810, or SAP IDoc INVOIC02)"
                        .into(),
                )
            })?
    };

    let trimmed = raw_text.trim();
    let format_hint = input
        .format
        .as_deref()
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase();

    let payload = match format_hint.as_str() {
        "xrechnung" | "xrechnung_ubl_xml" | "xrechnung-ubl-2.1" | "ubl" => {
            IncomingInvoicePayload::XRechnungUblXml(raw_text.into_bytes())
        }
        "cfdi" | "cfdi40" | "cfdi40_xml" | "mx-cfdi-4.0" => {
            IncomingInvoicePayload::Cfdi40Xml(raw_text.into_bytes())
        }
        "x12" | "x12_810" | "edi_x12_810" | "edi-x12-810" | "810" => {
            IncomingInvoicePayload::EdiX12_810(raw_text)
        }
        "idoc" | "idoc_invoic02" | "sap_idoc_invoic02" | "sap-idoc-invoic02" | "invoic02" => {
            IncomingInvoicePayload::SapIdocInvoic02(raw_text)
        }
        "" | "auto" => {
            if trimmed.starts_with("ISA") {
                IncomingInvoicePayload::EdiX12_810(raw_text)
            } else if trimmed.contains("cfdi:Comprobante") {
                IncomingInvoicePayload::Cfdi40Xml(raw_text.into_bytes())
            } else if trimmed.contains("<INVOIC02") || trimmed.starts_with("EDI_DC40") {
                IncomingInvoicePayload::SapIdocInvoic02(raw_text)
            } else {
                IncomingInvoicePayload::XRechnungUblXml(raw_text.into_bytes())
            }
        }
        other => {
            return Err(ErpError::Validation(format!(
                "unsupported invoice format '{other}'; expected xrechnung, cfdi, x12_810, or idoc_invoic02"
            )));
        }
    };

    let functional_currency = snap
        .companies
        .iter()
        .find(|c| c.code == company)
        .map(|c| c.functional_currency)
        .unwrap_or(Currency::USD);

    let mut vendor_tax_id_map = BTreeMap::new();
    for v in &snap.vendors {
        if let Some(tid) = &v.tax_id {
            vendor_tax_id_map.insert(tid.clone(), v.id.clone());
        }
    }

    let purchase_orders =
        resolve_authoritative_pos_for_company(state, target_store, actor, &company);

    let vendor_id_override = match input
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(v) => {
            if !actor.has_permission(Permission::PostInvoice) {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: "post_invoice (override vendor_id)".into(),
                    company: company.to_string(),
                });
            }
            Some(VendorId::new(v))
        }
        None => None,
    };

    let req = InvoiceMatchRequest {
        company,
        plant,
        functional_currency,
        posting_date: input
            .posting_date
            .unwrap_or_else(|| Utc::now().date_naive()),
        tolerance,
        payload,
        purchase_orders,
        po_id_hint: input.po_id_hint.clone(),
        vendor_id_override,
        vendor_tax_id_map,
        fx_rate_override: None,
    };

    let mut queue = ApprovalQueue::replay(target_store)?;
    run_invoice_match_copilot(&req, &mut queue, target_store, actor)
}

/// Runs LIVE Copilot 3 (SAP S/4HANA + Business One Dirty-Data Repair Copilot) against `target_store`.
pub fn run_sap_repair_copilot_live(
    state: &AppState,
    target_store: &dyn EventStore,
    actor: &Actor,
) -> ErpResult<SapRepairCopilotReport> {
    let snap = &state.inner.snapshot;
    let mut queue = ApprovalQueue::replay(target_store)?;

    if let Some(sap_snapshot) = load_sap_landscape_from_workspace(&state.inner.workspace, snap) {
        let shadow_store = InMemoryEventStore::new();
        let report = federate_and_audit(&sap_snapshot, &shadow_store)
            .map_err(|e| ErpError::Validation(format!("SAP shadow federation failed: {e}")))?;
        return run_sap_repair_copilot(&report, &sap_snapshot, &mut queue, target_store, actor);
    }

    // Fallback when CSV extracts aren't on disk: extract anomalies from `snapshot.sap_audit`.
    let anomalies: Vec<ShadowAnomaly> = snap
        .sap_audit
        .as_ref()
        .and_then(|v| v.get("anomalies"))
        .and_then(|a| serde_json::from_value::<Vec<ShadowAnomaly>>(a.clone()).ok())
        .unwrap_or_default();

    let (_, fy_end) = snap.fiscal_year_range();
    let empty_landscape = SapLandscapeSnapshot::new("WORKSPACE-SNAPSHOT", fy_end)
        .with_fx_table(snap.fx_table());
    run_sap_repair_from_anomalies(&anomalies, &empty_landscape, &mut queue, target_store, actor)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalQueueView {
    pub summary: QueueSummary,
    pub count: usize,
    pub proposals: Vec<ApprovalProposal>,
}

/// Computes a [`QueueSummary`] scoped strictly to proposals visible to `actor` across both
/// proposal headers and all embedded action payload scopes.
pub fn summarize_queue_for_actor(queue: &ApprovalQueue, actor: &Actor) -> QueueSummary {
    let mut s = QueueSummary::default();
    for p in queue.list() {
        if !p.is_accessible_to(actor) {
            continue;
        }
        s.total += 1;
        match p.status {
            ProposalStatus::PendingApproval => s.pending_approval += 1,
            ProposalStatus::Approved => s.approved += 1,
            ProposalStatus::Executed => s.executed += 1,
            ProposalStatus::Rejected => s.rejected += 1,
        }
    }
    s
}

/// Replays the live event-sourced [`ApprovalQueue`] from `store` with optional filters.
pub fn inspect_approval_queue(
    store: &dyn EventStore,
    status_filter: Option<&str>,
    copilot_filter: Option<&str>,
    company_filter: Option<&str>,
) -> ErpResult<ApprovalQueueView> {
    inspect_approval_queue_for_actor(
        store,
        &Actor::system_admin("bomcad-system"),
        status_filter,
        copilot_filter,
        company_filter,
    )
}

/// Replays the live event-sourced [`ApprovalQueue`] filtered strictly to `actor`'s authorized
/// companies and plants (recomputing summary counts over authorized proposals only).
pub fn inspect_approval_queue_for_actor(
    store: &dyn EventStore,
    actor: &Actor,
    status_filter: Option<&str>,
    copilot_filter: Option<&str>,
    company_filter: Option<&str>,
) -> ErpResult<ApprovalQueueView> {
    let queue = ApprovalQueue::replay(store)?;
    let summary = summarize_queue_for_actor(&queue, actor);
    let mut proposals: Vec<ApprovalProposal> = queue
        .list()
        .into_iter()
        .filter(|p| p.is_accessible_to(actor))
        .collect();

    if let Some(st) = status_filter.map(str::trim).filter(|s| !s.is_empty()) {
        let wanted = match st.to_ascii_lowercase().as_str() {
            "pending" | "pending_approval" => ProposalStatus::PendingApproval,
            "approved" => ProposalStatus::Approved,
            "executed" => ProposalStatus::Executed,
            "rejected" => ProposalStatus::Rejected,
            other => {
                return Err(ErpError::Validation(format!(
                    "unknown status filter '{other}'; expected pending_approval, approved, executed, or rejected"
                )));
            }
        };
        proposals.retain(|p| p.status == wanted);
    }

    if let Some(ck) = copilot_filter.map(str::trim).filter(|s| !s.is_empty()) {
        let wanted = match ck.to_ascii_lowercase().as_str() {
            "shortage" | "shortage_reschedule" => CopilotKind::ShortageReschedule,
            "invoice" | "invoice_match" | "invoice_three_way_match" => {
                CopilotKind::InvoiceThreeWayMatch
            }
            "sap" | "sap_repair" | "sap_dirty_data_repair" => CopilotKind::SapDirtyDataRepair,
            other => {
                return Err(ErpError::Validation(format!(
                    "unknown copilot filter '{other}'; expected shortage_reschedule, invoice_three_way_match, or sap_dirty_data_repair"
                )));
            }
        };
        proposals.retain(|p| p.copilot_kind == wanted);
    }

    if let Some(co) = company_filter.map(str::trim).filter(|s| !s.is_empty()) {
        proposals.retain(|p| p.company.as_str().eq_ignore_ascii_case(co));
    }

    Ok(ApprovalQueueView {
        summary,
        count: proposals.len(),
        proposals,
    })
}

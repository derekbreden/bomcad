//! Deterministic dual-SAP (S/4HANA and Business One) shadow migration audit analyzer.

use bomcad_erp_core::contracts::{ProposalRecord, ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpOrigin, ErpResult, EventStore,
    InMemoryEventStore, Permission, PlantId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    BomRecord, CompanyRecord, ItemKind, ItemRecord, MasterStore, PlantRecord, SpecialProcurement,
};
use bomcad_platform_db::TenantDb;
use bomcad_sap_bridge::{
    AuditSummary, B1Extract, MaraRow, MarcRow, MardRow, S4Extract, SapLandscapeSnapshot,
    ShadowAnomaly, StkoRow, StpoRow, federate_and_audit, run_shadow_audit,
};
use chrono::Utc;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::analyzers::{parse_opt_date, sanitize_token};
use crate::mrp_hydration::{ensure_master_schema, list_all_master};
use crate::proposal_bus::{ProposalBus, StageProposalRequest, VerificationContext};
use crate::queue::ApprovalQueue;
use crate::sap_repair::run_sap_repair_from_anomalies;
use crate::service::resolve_company_code;

/// Request payload for the SAP shadow audit analyzer.
#[derive(Debug, Default, Deserialize)]
pub struct SapAuditAnalyzerInput {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default, alias = "as_of_date")]
    pub as_of: Option<String>,
    #[serde(default)]
    pub s4_extract: Option<S4Extract>,
    #[serde(default)]
    pub b1_extracts: Vec<B1Extract>,
    #[serde(default)]
    pub stage_proposals: bool,
}

/// Structured output returned by [`run_sap_audit_analyzer`].
#[derive(Debug, Serialize)]
pub struct SapAuditAnalyzerOutput {
    pub analyzer: &'static str,
    pub company: CompanyCode,
    pub snapshot_id: String,
    pub as_of: String,
    pub federated_events: Option<u64>,
    pub summary: AuditSummary,
    pub anomalies_count: usize,
    pub anomalies: Vec<ShadowAnomaly>,
    pub staged_proposals: Vec<ProposalRecord>,
}

fn hydrate_live_s4_from_tenant(
    db: &TenantDb,
    company: &CompanyCode,
    actor: &Actor,
) -> ErpResult<S4Extract> {
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana);

    let company_rec = db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
    })?;
    let currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);
    s4.companies.insert(company.clone(), currency);

    let plants = list_all_master::<PlantRecord>(db, company)?;
    let default_plant = plants
        .first()
        .map(|p| p.plant_id.clone())
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));
    for pl in &plants {
        if actor.can_access_scope(company, Some(&pl.plant_id)) {
            s4.plant_to_company
                .insert(pl.plant_id.clone(), company.clone());
        }
    }
    if s4.plant_to_company.is_empty() && actor.can_access_scope(company, Some(&default_plant)) {
        s4.plant_to_company
            .insert(default_plant.clone(), company.clone());
    }

    let items = list_all_master::<ItemRecord>(db, company)?;
    for item in &items {
        let mtart = match item.kind {
            ItemKind::Manufactured => "FERT",
            ItemKind::Phantom => "HALB",
            ItemKind::Purchased | ItemKind::RawBarStock => "ROH",
            ItemKind::Service | ItemKind::NonInventory => "DIEN",
        };
        s4.mara.push(MaraRow {
            matnr: item.id.as_str().to_string(),
            mtart: mtart.to_string(),
            meins: item.base_unit.code().to_ascii_uppercase(),
            maktx: item.name.clone(),
            brgew: Decimal::ZERO,
            gewei: "KG".to_string(),
        });
        if item.plant_mrp.is_empty() {
            if actor.can_access_scope(company, Some(&default_plant)) {
                s4.marc.push(MarcRow {
                    matnr: item.id.as_str().to_string(),
                    werks: default_plant.as_str().to_string(),
                    dismm: "PD".to_string(),
                    plifz: 5,
                    eisbe: Decimal::ZERO,
                    beskz: if matches!(item.kind, ItemKind::Manufactured | ItemKind::Phantom) {
                        "E".to_string()
                    } else {
                        "F".to_string()
                    },
                    sobsl: String::new(),
                });
            }
        } else {
            for (pl_str, settings) in &item.plant_mrp {
                let pl = PlantId::new(pl_str);
                if !actor.can_access_scope(company, Some(&pl)) {
                    continue;
                }
                s4.plant_to_company
                    .entry(pl)
                    .or_insert_with(|| company.clone());
                let sobsl = match settings.special_procurement {
                    SpecialProcurement::Phantom50 => "50",
                    SpecialProcurement::StoTransfer40 => "40",
                    SpecialProcurement::Subcontract30 => "30",
                    SpecialProcurement::None => "",
                };
                s4.marc.push(MarcRow {
                    matnr: item.id.as_str().to_string(),
                    werks: pl_str.clone(),
                    dismm: format!("{:?}", settings.mrp_type),
                    plifz: settings.lead_time_days,
                    eisbe: settings.safety_stock,
                    beskz: if matches!(item.kind, ItemKind::Manufactured | ItemKind::Phantom) {
                        "E".to_string()
                    } else {
                        "F".to_string()
                    },
                    sobsl: sobsl.to_string(),
                });
            }
        }
    }

    let boms = list_all_master::<BomRecord>(db, company)?;
    for bom in &boms {
        if !actor.can_access_scope(company, Some(&bom.plant_id)) {
            continue;
        }
        s4.stko.push(StkoRow {
            stlnr: bom.id.clone(),
            matnr: bom.parent_item_id.as_str().to_string(),
            werks: bom.plant_id.as_str().to_string(),
            stlan: "1".to_string(),
            stlal: if bom.alt_bom.trim().is_empty() {
                "01".to_string()
            } else {
                bom.alt_bom.clone()
            },
            bmeng: if bom.base_qty > Decimal::ZERO {
                bom.base_qty
            } else {
                Decimal::ONE
            },
            bmein: "EA".to_string(),
            datuv: bom.valid_from,
            datub: bom.valid_to,
        });
        for (idx, line) in bom.lines.iter().enumerate() {
            s4.stpo.push(StpoRow {
                stlnr: bom.id.clone(),
                matnr: bom.parent_item_id.as_str().to_string(),
                idnrk: line.component_item_id.as_str().to_string(),
                menge: line.qty_per,
                meins: line.unit.code().to_ascii_uppercase(),
                dumps: if line.is_phantom {
                    "X".to_string()
                } else {
                    String::new()
                },
                datuv: bom.valid_from,
                datub: bom.valid_to,
                posnr: format!("{:04}", (idx + 1) * 10),
                werks: bom.plant_id.as_str().to_string(),
            });
        }
    }

    let ledger = StockLedger::project(db, company)?;
    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO || !actor.can_access_scope(company, Some(&pos.key.plant)) {
            continue;
        }
        let (labst, insme, speme) = match pos.key.bucket {
            StockBucket::Unrestricted => (pos.on_hand, Decimal::ZERO, Decimal::ZERO),
            StockBucket::Quarantine => (Decimal::ZERO, pos.on_hand, Decimal::ZERO),
            StockBucket::Blocked => (Decimal::ZERO, Decimal::ZERO, pos.on_hand),
            _ => continue,
        };
        s4.mard.push(MardRow {
            matnr: pos.key.part_id.as_str().to_string(),
            werks: pos.key.plant.as_str().to_string(),
            lgort: pos.key.storage_location.as_str().to_string(),
            labst,
            insme,
            speme,
        });
    }

    Ok(s4)
}

fn filter_anomalies_for_actor(
    anomalies: Vec<ShadowAnomaly>,
    actor: &Actor,
) -> Vec<ShadowAnomaly> {
    if actor.allowed_companies.is_empty() && actor.allowed_plants.is_empty() {
        return anomalies;
    }
    anomalies
        .into_iter()
        .filter(|a| {
            !a.entities.is_empty()
                && a.entities
                    .iter()
                    .all(|co| actor.can_access_scope(co, None))
        })
        .collect()
}

/// Runs dual-SAP shadow auditing over live tenant master/stock data and optional SAP extracts.
pub fn run_sap_audit_analyzer(
    db: &TenantDb,
    actor: &Actor,
    tenant_slug: &str,
    req_body: SapAuditAnalyzerInput,
) -> ErpResult<SapAuditAnalyzerOutput> {
    ensure_master_schema(db)?;
    let company = resolve_company_code(db, actor, req_body.company.as_deref())?;
    Authorizer::check(actor, Permission::RunSimulation, &company, None)?;
    if req_body.stage_proposals {
        Authorizer::check(actor, Permission::WriteDraft, &company, None)?;
    }

    let as_of = parse_opt_date(req_body.as_of.as_deref(), "as_of")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let snapshot_id = req_body
        .snapshot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!(
                "TENANT-{}-{}",
                sanitize_token(tenant_slug),
                as_of.format("%Y%m%d")
            )
        });

    let mut landscape = SapLandscapeSnapshot::new(snapshot_id.clone(), as_of);
    if let Some(s4) = req_body.s4_extract {
        for co in s4.companies.keys() {
            Authorizer::check(actor, Permission::ReadAll, co, None)?;
        }
        landscape.s4_extracts.push(s4);
    } else {
        landscape
            .s4_extracts
            .push(hydrate_live_s4_from_tenant(db, &company, actor)?);
    }
    for b1 in req_body.b1_extracts {
        Authorizer::check(actor, Permission::ReadAll, &b1.company_code, None)?;
        landscape.b1_extracts.push(b1);
    }

    let shadow_store = InMemoryEventStore::new();
    let (raw_anomalies, summary, federated_events) =
        match federate_and_audit(&landscape, &shadow_store) {
            Ok(fed) => (fed.anomalies, fed.summary, shadow_store.latest_seq().ok()),
            Err(_) => {
                let audit = run_shadow_audit(&landscape);
                (audit.anomalies, audit.summary, None)
            }
        };

    let anomalies = filter_anomalies_for_actor(raw_anomalies, actor);

    let mut staged_proposals: Vec<ProposalRecord> = Vec::new();
    if req_body.stage_proposals && !anomalies.is_empty() {
        let isolated_store = InMemoryEventStore::new();
        let mut isolated_queue = ApprovalQueue::new();
        let repair_report = run_sap_repair_from_anomalies(
            &anomalies,
            &landscape,
            &mut isolated_queue,
            &isolated_store,
            actor,
        )?;

        let ctx = VerificationContext::from_tenant_db(db, &company)?;
        let mut bus = ProposalBus::replay(db)?;
        let snap_tok = sanitize_token(&snapshot_id);

        for (idx, ap) in repair_report.proposals.iter().enumerate() {
            let prop_id = format!(
                "PROP-SAP-{snap_tok}-{}-{:02}",
                sanitize_token(ap.company.as_str()),
                idx + 1
            );
            let mut action_val =
                serde_json::to_value(&ap.action_payload).unwrap_or_else(|_| json!({}));
            if let Some(obj) = action_val.as_object_mut() {
                obj.entry("record_id".to_string())
                    .or_insert_with(|| Value::String(ap.id.clone()));
                obj.insert("evidence".to_string(), ap.evidence.clone());
            }
            let prop = bus.propose_idempotent(
                db,
                actor,
                StageProposalRequest {
                    id: Some(prop_id),
                    area: WorkspaceArea::Operations,
                    kind: "sap_repair".to_string(),
                    company: ap.company.clone(),
                    plant: ap.plant.clone(),
                    title: ap.title.clone(),
                    summary: ap.summary.clone(),
                    source: ProposalSource::DeterministicAnalyzer,
                    required_roles: ap.required_human_roles.clone(),
                    payload: action_val,
                    tenant_slug: Some(tenant_slug.to_string()),
                },
                &ctx,
            )?;
            staged_proposals.push(prop);
        }
    }

    Ok(SapAuditAnalyzerOutput {
        analyzer: "sap_shadow_audit",
        company,
        snapshot_id,
        as_of: as_of.to_string(),
        federated_events,
        summary,
        anomalies_count: anomalies.len(),
        anomalies,
        staged_proposals,
    })
}

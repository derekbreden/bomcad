//! Tenant-scoped Engineer-to-Order (ETO) project listing, creation, WBS progress,
//! and progressive BOM freeze service operations.

use std::collections::BTreeSet;

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, CustomerId, ErpError, EventFilter, EventStore, PartId,
    Permission, PlantId, Qty, Revision, StorageLocation, Unit, WbsId,
};
use bomcad_ledger::inventory_service::{
    LedgerCaller, LedgerServiceError, company_currency, default_plant_for_company, enforce_read,
    enforce_write, resolve_company_code,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::{
    BomLineMaturity, CreateEtoProjectInput, EtoProject, ProgressiveBom, ProgressiveBomLine,
    WbsElement, WbsPhase, WbsStatus, empty_progressive_bom, freeze_progressive_bom,
};

pub const ETO_WRITER_ID: &str = "cad";

/// Verified tenant caller context for ETO project operations.
#[derive(Clone, Copy)]
pub struct EtoCaller<'a> {
    pub user_id: &'a str,
    pub actor: &'a Actor,
    pub is_agent: bool,
}

impl<'a> EtoCaller<'a> {
    fn as_ledger_caller(&self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }
}

/// Successful ETO service outcome paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct EtoOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

impl EtoOutcome {
    pub fn ok(data: Value) -> Self {
        Self {
            data,
            notify_event: None,
        }
    }

    pub fn with_event(data: Value, event: Value) -> Self {
        Self {
            data,
            notify_event: Some(event),
        }
    }
}

/// Domain errors returned by ETO project workflows.
#[derive(Debug, Error)]
pub enum EtoServiceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<LedgerServiceError> for EtoServiceError {
    fn from(err: LedgerServiceError) -> Self {
        match err {
            LedgerServiceError::Validation(m) => Self::Validation(m),
            LedgerServiceError::NotFound(m) => Self::NotFound(m),
            LedgerServiceError::Forbidden(m) => Self::Forbidden(m),
            LedgerServiceError::Conflict(m) => Self::Conflict(m),
            LedgerServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

pub type EtoServiceResult<T> = Result<T, EtoServiceError>;

#[derive(Debug, Default, Deserialize)]
pub struct ListEtoProjectsQuery {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateEtoWbsInput {
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    pub name: String,
    #[serde(default = "default_eng_phase_str")]
    pub phase: String,
    #[serde(default)]
    pub planned_start: Option<String>,
    #[serde(default)]
    pub planned_finish: Option<String>,
    #[serde(default)]
    pub planned_budget: Option<String>,
}

fn default_eng_phase_str() -> String {
    "engineering".to_string()
}

#[derive(Debug, Deserialize)]
pub struct CreateEtoBomLineInput {
    #[serde(default)]
    pub line_no: Option<u32>,
    pub part_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default)]
    pub qty: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub unit_estimated_cost: Option<String>,
    #[serde(default)]
    pub lead_days: Option<u32>,
    #[serde(default)]
    pub maturity: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateEtoProjectRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "id")]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_wbs: Option<String>,
    pub name: String,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub contract_value: Option<String>,
    #[serde(default)]
    pub planned_start: Option<String>,
    #[serde(default)]
    pub planned_finish: Option<String>,
    #[serde(default)]
    pub elements: Vec<CreateEtoWbsInput>,
    #[serde(default)]
    pub progressive_bom_lines: Vec<CreateEtoBomLineInput>,
    #[serde(default)]
    pub git_commit: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct EtoPhaseTransitionRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub percent_complete: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
    #[serde(default)]
    pub bom_action: Option<String>,
    #[serde(default)]
    pub git_commit: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub line_nos: Vec<u32>,
}

fn parse_opt_decimal(raw: Option<&str>, field: &str) -> EtoServiceResult<Option<Decimal>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => s
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| EtoServiceError::Validation(format!("invalid decimal '{s}' for '{field}'"))),
    }
}

fn parse_opt_naive_date(raw: Option<&str>, field: &str) -> EtoServiceResult<Option<NaiveDate>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map(Some).map_err(|_| {
            EtoServiceError::Validation(format!(
                "invalid date '{s}' for '{field}' (expected YYYY-MM-DD)"
            ))
        }),
    }
}

fn parse_wbs_phase(raw: &str) -> EtoServiceResult<WbsPhase> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "engineering" | "eng" => Ok(WbsPhase::Engineering),
        "long_lead_procurement" | "procurement" | "long_lead" => Ok(WbsPhase::LongLeadProcurement),
        "fabrication" | "manufacturing" | "fab" => Ok(WbsPhase::Fabrication),
        "factory_acceptance_test" | "fat" | "testing" => Ok(WbsPhase::FactoryAcceptanceTest),
        "commissioning" | "install" | "delivery" => Ok(WbsPhase::Commissioning),
        other => Err(EtoServiceError::Validation(format!(
            "invalid ETO WBS phase '{other}'; expected engineering, long_lead_procurement, fabrication, factory_acceptance_test, or commissioning"
        ))),
    }
}

fn parse_wbs_status(raw: &str) -> EtoServiceResult<WbsStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "planned" => Ok(WbsStatus::Planned),
        "released" => Ok(WbsStatus::Released),
        "in_progress" | "active" => Ok(WbsStatus::InProgress),
        "completed" | "complete" | "done" => Ok(WbsStatus::Completed),
        "closed" => Ok(WbsStatus::Closed),
        other => Err(EtoServiceError::Validation(format!(
            "invalid WBS status '{other}'; expected planned, released, in_progress, completed, or closed"
        ))),
    }
}

fn parse_bom_line_maturity(raw: Option<&str>) -> EtoServiceResult<BomLineMaturity> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(BomLineMaturity::DraftEngineering),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "draft_engineering" | "draft" => Ok(BomLineMaturity::DraftEngineering),
            "provisional_long_lead" | "provisional" | "long_lead" => {
                Ok(BomLineMaturity::ProvisionalLongLead)
            }
            "engineered_frozen" | "frozen" => Ok(BomLineMaturity::EngineeredFrozen),
            "superseded" => Ok(BomLineMaturity::Superseded),
            other => Err(EtoServiceError::Validation(format!(
                "invalid progressive BOM line maturity '{other}'"
            ))),
        },
    }
}

fn bump_revision_label(current: Option<&str>) -> String {
    let cur = current.unwrap_or("").trim();
    if cur.is_empty() {
        return "A".to_string();
    }
    if cur.len() == 1 {
        let ch = cur.chars().next().unwrap_or('A');
        if ch.is_ascii_alphabetic() {
            let up = ch.to_ascii_uppercase();
            if up < 'Z' {
                return (((up as u8) + 1) as char).to_string();
            }
            return "AA".to_string();
        }
    }
    if let Ok(n) = cur.parse::<u32>() {
        return format!("{:02}", n + 1);
    }
    if let Some(rest) = cur.strip_prefix("Rev ").or_else(|| cur.strip_prefix("REV ")) {
        return format!("Rev {}", bump_revision_label(Some(rest)));
    }
    format!("{cur}.1")
}

fn serialize_eto_project(project: &EtoProject, as_of: NaiveDate) -> Value {
    let ev = project.earned_value(as_of);
    let elements: Vec<&WbsElement> = project.elements.values().collect();
    let frozen_lines = project
        .progressive_bom
        .lines
        .iter()
        .filter(|l| l.maturity == BomLineMaturity::EngineeredFrozen)
        .count();
    let provisional_lines = project
        .progressive_bom
        .lines
        .iter()
        .filter(|l| l.maturity == BomLineMaturity::ProvisionalLongLead)
        .count();
    let draft_lines = project
        .progressive_bom
        .lines
        .iter()
        .filter(|l| l.maturity == BomLineMaturity::DraftEngineering)
        .count();
    json!({
        "id": project.id,
        "project_id": project.id,
        "root_wbs": project.root_wbs,
        "name": project.name,
        "company": project.company.as_str(),
        "plant": project.plant.as_str(),
        "customer_id": project.customer_id,
        "currency": project.currency,
        "contract_value": project.contract_value.to_string(),
        "status": project.status,
        "planned_start": project.planned_start.to_string(),
        "planned_finish": project.planned_finish.to_string(),
        "git_commit": project.git_commit,
        "elements": elements,
        "milestones": project.milestones,
        "progressive_bom": project.progressive_bom,
        "bom_maturity_summary": {
            "total_lines": project.progressive_bom.lines.len(),
            "draft_engineering": draft_lines,
            "provisional_long_lead": provisional_lines,
            "engineered_frozen": frozen_lines,
            "is_fully_frozen": project.progressive_bom.is_fully_frozen(),
        },
        "earned_value": ev,
    })
}

fn load_company_eto_projects(
    db: &TenantDb,
    company: &CompanyCode,
) -> EtoServiceResult<Vec<EtoProject>> {
    let created_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("wbs".to_string()),
        event_type: Some("wbs.created".to_string()),
        ..Default::default()
    })?;
    let mut seen = BTreeSet::new();
    let mut projects = Vec::new();
    for ev in created_events {
        if seen.insert(ev.aggregate_id.clone())
            && let Ok(proj) = EtoProject::replay_from_store_for_company(
                db,
                company,
                &WbsId::new(&ev.aggregate_id),
            )
        {
            projects.push(proj);
        }
    }
    Ok(projects)
}

/// Lists all replayed ETO projects and earned-value summaries for a company.
pub fn list_projects(
    db: &TenantDb,
    caller: EtoCaller<'_>,
    query: ListEtoProjectsQuery,
) -> EtoServiceResult<EtoOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let today = Utc::now().date_naive();
    let projects: Vec<Value> = load_company_eto_projects(db, &company)?
        .into_iter()
        .map(|p| serialize_eto_project(&p, today))
        .collect();

    Ok(EtoOutcome::ok(json!({
        "company": company.as_str(),
        "projects": projects,
    })))
}

/// Creates a new ETO project with WBS hierarchy and optional progressive BOM lines.
pub fn create_project(
    db: &TenantDb,
    caller: EtoCaller<'_>,
    req: CreateEtoProjectRequest,
) -> EtoServiceResult<EtoOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(db, &company)?,
    };
    enforce_write(lc, &company, Some(&plant), Permission::WriteDraft)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(EtoServiceError::Validation(
            "ETO project name must not be empty".into(),
        ));
    }

    let project_id = match req
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("ETO-{}", company.as_str()))?;
            format!("ETO-{}-{seq:04}", Utc::now().format("%Y"))
        }
    };
    let root_wbs_id = WbsId::new(
        req.root_wbs
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("WBS-{project_id}")),
    );
    let customer_id = CustomerId::new(
        req.customer_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("CUST-ETO"),
    );
    let base_currency = company_currency(db, &company)?;
    let currency = match req.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => Currency::new(c)?,
        None => base_currency,
    };
    let contract_value =
        parse_opt_decimal(req.contract_value.as_deref(), "contract_value")?.unwrap_or(Decimal::ZERO);
    let today = Utc::now().date_naive();
    let planned_start =
        parse_opt_naive_date(req.planned_start.as_deref(), "planned_start")?.unwrap_or(today);
    let planned_finish = parse_opt_naive_date(req.planned_finish.as_deref(), "planned_finish")?
        .unwrap_or_else(|| planned_start + Duration::days(90));

    let elements: Vec<WbsElement> = if req.elements.is_empty() {
        let phase_budget = if contract_value > Decimal::ZERO {
            (contract_value / Decimal::from(5)).round_dp(2)
        } else {
            Decimal::ZERO
        };
        vec![
            WbsElement::new(
                root_wbs_id.clone(),
                None,
                "1.0",
                name.to_string(),
                WbsPhase::Engineering,
                planned_start,
                planned_finish,
                Decimal::ZERO,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-ENG", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.1",
                "Engineering & CAD Design",
                WbsPhase::Engineering,
                planned_start,
                planned_finish,
                phase_budget,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-PROC", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.2",
                "Long-Lead Procurement",
                WbsPhase::LongLeadProcurement,
                planned_start,
                planned_finish,
                phase_budget,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-FAB", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.3",
                "Fabrication & Assembly",
                WbsPhase::Fabrication,
                planned_start,
                planned_finish,
                phase_budget,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-FAT", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.4",
                "Factory Acceptance Test (FAT)",
                WbsPhase::FactoryAcceptanceTest,
                planned_start,
                planned_finish,
                phase_budget,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-COMM", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.5",
                "Commissioning & Handover",
                WbsPhase::Commissioning,
                planned_start,
                planned_finish,
                phase_budget,
            ),
        ]
    } else {
        let mut parsed = Vec::with_capacity(req.elements.len());
        for (idx, el) in req.elements.into_iter().enumerate() {
            let phase = parse_wbs_phase(&el.phase)?;
            let ps = parse_opt_naive_date(el.planned_start.as_deref(), "element.planned_start")?
                .unwrap_or(planned_start);
            let pf = parse_opt_naive_date(el.planned_finish.as_deref(), "element.planned_finish")?
                .unwrap_or(planned_finish);
            let budget = parse_opt_decimal(el.planned_budget.as_deref(), "element.planned_budget")?
                .unwrap_or(Decimal::ZERO);
            parsed.push(WbsElement::new(
                WbsId::new(el.id.trim()),
                el.parent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(WbsId::new),
                el.code
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("1.{}", idx + 1)),
                el.name.trim().to_string(),
                phase,
                ps,
                pf,
                budget,
            ));
        }
        parsed
    };

    let mut progressive_bom = if req.progressive_bom_lines.is_empty() {
        empty_progressive_bom(&project_id)
    } else {
        ProgressiveBom::new(&project_id, Revision::new("01"))
    };
    let default_bom_wbs = elements
        .iter()
        .find(|e| e.phase == WbsPhase::LongLeadProcurement)
        .or_else(|| elements.first())
        .map(|e| e.id.clone())
        .unwrap_or_else(|| root_wbs_id.clone());

    for (idx, bl) in req.progressive_bom_lines.into_iter().enumerate() {
        let line_no = bl.line_no.unwrap_or((idx as u32) + 1);
        let qty_val = parse_opt_decimal(bl.qty.as_deref(), "progressive_bom_lines.qty")?
            .unwrap_or(Decimal::ONE);
        let unit = match bl.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Unit::parse(u)?,
            None => Unit::Ea,
        };
        let unit_cost = parse_opt_decimal(
            bl.unit_estimated_cost.as_deref(),
            "progressive_bom_lines.unit_estimated_cost",
        )?
        .unwrap_or(Decimal::ZERO);
        let maturity = parse_bom_line_maturity(bl.maturity.as_deref())?;
        let line_wbs = bl
            .wbs_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(WbsId::new)
            .unwrap_or_else(|| default_bom_wbs.clone());
        let mut line = ProgressiveBomLine::new(
            line_no,
            PartId::new(bl.part_id.trim()),
            bl.description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(bl.part_id.trim()),
            line_wbs,
            Qty::new(qty_val, unit),
            unit_cost,
            bl.lead_days.unwrap_or(14),
            maturity,
        );
        if let Some(sloc) = bl
            .storage_location
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            line = line.with_storage_location(StorageLocation::new(sloc));
        }
        progressive_bom.add_line(line)?;
    }

    let project = EtoProject::create(
        CreateEtoProjectInput {
            id: project_id,
            root_wbs: root_wbs_id,
            name: name.to_string(),
            company: company.clone(),
            plant,
            customer_id,
            currency,
            functional_currency: base_currency,
            fx_rate_to_functional: Decimal::ONE,
            contract_value,
            planned_start,
            planned_finish,
            elements,
            milestones: Vec::new(),
            progressive_bom,
            git_commit: req.git_commit,
        },
        caller.actor,
        db,
        ETO_WRITER_ID,
    )?;

    let event = json!({
        "kind": "eto.project_created",
        "company": company.as_str(),
        "project_id": project.id,
        "root_wbs": project.root_wbs,
        "actor": caller.user_id,
    });
    Ok(EtoOutcome::with_event(
        json!({ "project": serialize_eto_project(&project, today) }),
        event,
    ))
}

/// Updates WBS phase progress and/or freezes the progressive BOM on an ETO project.
pub fn update_project_phase(
    db: &TenantDb,
    caller: EtoCaller<'_>,
    project_or_wbs_id: &str,
    req: EtoPhaseTransitionRequest,
) -> EtoServiceResult<EtoOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::WriteDraft)?;

    let mut project = load_company_eto_projects(db, &company)?
        .into_iter()
        .find(|p| p.id == project_or_wbs_id || p.root_wbs.as_str() == project_or_wbs_id)
        .ok_or_else(|| {
            EtoServiceError::NotFound(format!("ETO project '{project_or_wbs_id}' not found"))
        })?;

    let today = Utc::now().date_naive();
    let as_of = parse_opt_naive_date(req.as_of.as_deref(), "as_of")?.unwrap_or(today);

    let mut bom_frozen = false;
    if req
        .bom_action
        .as_deref()
        .is_some_and(|a| a.trim().eq_ignore_ascii_case("freeze_bom"))
    {
        let commit = req
            .git_commit
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("freeze-manual");
        let rev = req
            .revision
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Revision::new)
            .unwrap_or_else(|| {
                Revision::new(bump_revision_label(Some(
                    project.progressive_bom.revision.as_str(),
                )))
            });
        let line_slice = if req.line_nos.is_empty() {
            None
        } else {
            Some(req.line_nos.as_slice())
        };
        let _ = freeze_progressive_bom(
            &mut project,
            rev,
            commit,
            line_slice,
            &[],
            caller.actor,
            db,
            ETO_WRITER_ID,
        )?;
        bom_frozen = true;
    }

    let mut updated_wbs_id: Option<String> = None;
    let target_wbs = if let Some(wid) = req
        .wbs_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(WbsId::new(wid))
    } else if let Some(phase_str) = req
        .phase
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let phase = parse_wbs_phase(phase_str)?;
        project
            .elements
            .values()
            .find(|e| e.phase == phase && e.parent_id.is_some())
            .or_else(|| project.elements.values().find(|e| e.phase == phase))
            .map(|e| e.id.clone())
    } else {
        None
    };

    if let Some(wbs_id) = target_wbs {
        let existing_el = project
            .elements
            .get(&wbs_id)
            .ok_or_else(|| EtoServiceError::NotFound(format!("WBS element '{wbs_id}' not found")))?;
        let new_status = match req.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => parse_wbs_status(s)?,
            None => WbsStatus::InProgress,
        };
        let pct = match parse_opt_decimal(req.percent_complete.as_deref(), "percent_complete")? {
            Some(p) => p,
            None => match new_status {
                WbsStatus::Completed | WbsStatus::Closed => Decimal::from(100),
                WbsStatus::Planned => Decimal::ZERO,
                _ => existing_el.percent_complete,
            },
        };
        let _ = project.update_wbs_progress(
            &wbs_id,
            pct,
            new_status,
            as_of,
            caller.actor,
            db,
            ETO_WRITER_ID,
        )?;
        updated_wbs_id = Some(wbs_id.as_str().to_string());
    } else if !bom_frozen {
        return Err(EtoServiceError::Validation(
            "supply 'wbs_id' or 'phase' (or 'bom_action': 'freeze_bom') to update an ETO project phase"
                .into(),
        ));
    }

    let event = json!({
        "kind": "eto.phase_updated",
        "company": company.as_str(),
        "project_id": project.id,
        "updated_wbs_id": updated_wbs_id,
        "bom_frozen": bom_frozen,
        "actor": caller.user_id,
    });
    Ok(EtoOutcome::with_event(
        json!({
            "project": serialize_eto_project(&project, as_of),
            "updated_wbs_id": updated_wbs_id,
            "bom_frozen": bom_frozen,
        }),
        event,
    ))
}

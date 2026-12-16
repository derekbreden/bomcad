use bomcad_erp_core::{Actor, CompanyCode, ErpError, ErpResult};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::fit::{FitReview, verified};
use crate::model::{
    CreateIssueRequest, Issue, IssueProject, IssueType, LinkTarget, LinkedEntityKind, Resolution,
    TransitionIssueRequest, UpdateIssueRequest, Workflow, WorkflowPreset,
};
use crate::schema::has_issues_schema;
use crate::store::{format_utc, load_issue};

mod plate;

const STUDY: &str = "change_study";
const LOG: &str = "review_log";
const FIT: &str = "fit_review";

fn invalid(message: &str) -> ErpError {
    ErpError::Validation(message.to_string())
}

pub(crate) fn check_workflow(conn: &Connection, key: &str, workflow: &Workflow) -> ErpResult<()> {
    if !workflow.follows(WorkflowPreset::EngineeringQuality)
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM issues_items WHERE project_key = ?1
                AND (json_type(custom_fields_json, '$.change_study') IS NOT NULL
                     OR json_type(custom_fields_json, '$.fit_review') IS NOT NULL))",
            [key],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err(invalid(
            "Keep the engineering review actions on this project.",
        ));
    }
    Ok(())
}

const ENGINEERING_FIELDS: &[&str] = &[
    "tenant",
    "company",
    "bomId",
    "plant",
    "effectiveDate",
    "partId",
    "unit",
    "fromRevision",
    "toRevision",
    "change",
    "quantity",
    "currentMaterialCost",
    "materialCost",
    "components",
    "evidence",
];

fn same_change(saved: &Value, study: &Value) -> bool {
    ENGINEERING_FIELDS
        .iter()
        .all(|&key| saved[key] == study[key])
}

fn matching_ticket(
    conn: &Connection,
    company: &CompanyCode,
    study: &Value,
) -> ErpResult<Option<Issue>> {
    if !has_issues_schema(conn)? || study["company"] != company.as_str() {
        return Ok(None);
    }
    if let Some(key) = study["ticketId"].as_str() {
        let issue = match load_issue(conn, key) {
            Ok(issue) => issue,
            Err(ErpError::NotFound(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let matched = issue.company == *company
            && issue
                .custom_fields
                .get(STUDY)
                .is_some_and(|s| same_change(s, study));
        return Ok(matched.then_some(issue));
    }

    let mut stmt = conn.prepare(
        "SELECT issue_key, custom_fields_json FROM issues_items
         WHERE company = ?1 AND issue_type = 'change_request'
         AND json_extract(custom_fields_json, '$.change_study.bomId') = ?2",
    )?;
    let mut rows = stmt.query(params![company.as_str(), study["bomId"].as_str()])?;
    while let Some(row) = rows.next()? {
        let fields: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if same_change(&fields[STUDY], study) {
            return load_issue(conn, &row.get::<_, String>(0)?).map(Some);
        }
    }
    Ok(None)
}

/// Check inside the order transaction so a reopened decision cannot authorize a sale.
pub fn require_study_approval(
    conn: &Connection,
    company: &CompanyCode,
    study: &Value,
) -> ErpResult<()> {
    let Some(ticket) = matching_ticket(conn, company, study)? else {
        return Err(invalid(
            "Send this exact change and batch to Tickets for engineering review.",
        ));
    };
    let last_action = ticket
        .custom_fields
        .get(LOG)
        .and_then(Value::as_array)
        .and_then(|entries| entries.last())
        .and_then(|last| last["action"].as_str());
    if ticket.status != "closed"
        || ticket.resolution != Some(Resolution::Approved)
        || last_action != Some("Approve revision")
        || !ticket.blocked_by.is_empty()
        || !fits_geometry(study)
    {
        return Err(ErpError::Validation(format!(
            "The project lead must approve this revision on {} before ordering.",
            ticket.key
        )));
    }
    Ok(())
}

fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn valid_component(item: &Value) -> bool {
    nonempty(&item["part_id"])
        && nonempty(&item["unit"])
        && item["qty_required"]
            .as_str()
            .and_then(|q| q.parse::<f64>().ok())
            .is_some_and(|qty| qty.is_finite() && qty > 0. && item.get("qty_fixed").is_none_or(|fixed| {
                fixed.as_str().and_then(|q| q.parse::<f64>().ok()).is_some_and(|n| n > 0. && n <= qty)
            }))
}

fn valid_evidence(e: &Value) -> bool {
    e.is_null()
        || ([
            "effectiveDate",
            "currentPart",
            "proposedPart",
            "currentQty",
            "proposedQty",
            "unit",
            "basis",
            "reason",
            "measurement",
            "shortages",
            "orderImpact",
        ]
        .iter()
        .all(|&key| e[key].is_string())
            && ["workOrders", "salesOrders"].iter().all(|&key| {
                e[key]
                    .as_array()
                    .is_some_and(|ids| ids.iter().all(nonempty))
            }))
}

pub(crate) fn check_submission(
    conn: &Connection,
    project: &IssueProject,
    request: &mut CreateIssueRequest,
) -> ErpResult<()> {
    if request.custom_fields.contains_key(LOG)
        || request.custom_fields.contains_key("fit_verification")
    {
        return Err(invalid("Only a review action can record a decision."));
    }
    if !request.custom_fields.contains_key(STUDY) && !request.custom_fields.contains_key(FIT) {
        return Ok(());
    }
    if request.issue_type != IssueType::ChangeRequest
        || !project.workflow.follows(WorkflowPreset::EngineeringQuality)
    {
        return Err(invalid(
            "Submit a change request to an engineering changes project.",
        ));
    }
    if let Some(fit) = request.custom_fields.get(FIT) {
        if request.custom_fields.contains_key(STUDY) || request.description.trim().is_empty() {
            return Err(invalid(
                "File a separate ticket describing the fit that failed.",
            ));
        }
        return FitReview::read(fit).map(|_| ());
    }
    let study = request.custom_fields.get_mut(STUDY).expect("change study");
    if ![
        "tenant",
        "bomId",
        "partId",
        "unit",
        "effectiveDate",
        "toRevision",
        "change",
    ]
    .iter()
    .all(|&key| nonempty(&study[key]))
        || study["company"] != project.company.as_str()
        || !study["ticketId"].is_null()
        || !study["fromRevision"].is_string()
        || study["fromRevision"] == study["toRevision"]
        || !study["quantity"]
            .as_u64()
            .is_some_and(|n| (1..=100_000).contains(&n))
        || !study["components"]
            .as_array()
            .is_some_and(|items| !items.is_empty() && items.iter().all(valid_component))
        || !valid_evidence(&study["evidence"])
        || request.description.trim().is_empty()
    {
        return Err(invalid(
            "Submit the full change study with its reason, components and proposed revision.",
        ));
    }
    if !plate::valid(study) {
        return Err(invalid("Check the plate stock quantity, edge distances and fit against the mating pins."));
    }
    if let Some(fields) = study.as_object_mut() {
        fields.retain(|key, _| {
            matches!(key.as_str(), "partName" | "materialBasis")
                || ENGINEERING_FIELDS.contains(&key.as_str())
        });
    }
    if let Some(ticket) = matching_ticket(conn, &project.company, study)? {
        return Err(ErpError::Validation(format!(
            "This change is already on {}. Open that ticket to review it.",
            ticket.key
        )));
    }
    Ok(())
}

pub(crate) fn check_edit(issue: &Issue, request: &UpdateIssueRequest) -> ErpResult<()> {
    let protected =
        issue.custom_fields.contains_key(STUDY) || issue.custom_fields.contains_key(FIT);
    if request.custom_fields.as_ref().is_some_and(|fields| {
        fields.contains_key("fit_verification")
            || [STUDY, FIT, LOG]
                .iter()
                .any(|&key| fields.get(key) != issue.custom_fields.get(key))
    }) || protected
        && (request.title.as_ref().is_some_and(|s| *s != issue.title)
            || request
                .description
                .as_ref()
                .is_some_and(|s| *s != issue.description)
            || request
                .issue_type
                .is_some_and(|kind| kind != issue.issue_type))
    {
        return Err(invalid(
            "The submitted evidence and signed decisions are read-only.",
        ));
    }
    Ok(())
}

fn order_ids(study: &Value) -> impl Iterator<Item = &str> {
    ["workOrders", "salesOrders"]
        .into_iter()
        .filter_map(|key| study["evidence"][key].as_array())
        .flatten()
        .filter_map(Value::as_str)
}

// The two-core fixture has fixed mounting holes. Other assemblies may have
// intentional interference fits and remain the reviewer's decision.
fn fits_geometry(study: &Value) -> bool {
    if !plate::valid(study) {
        return false;
    }
    let layout = &study["evidence"]["layout"];
    layout["pair"] != true
        || (layout["move"]["distance"].as_f64() == Some(0.0)
            && layout["gap"]["intersection_volume_mm3"].as_f64() == Some(0.0)
            && layout["gap"]["clearance_mm"]
                .as_f64()
                .is_some_and(|mm| mm > 0.0))
}

pub(crate) fn action_applies(issue: &Issue, action: &str) -> bool {
    if let Some(fit) = issue.custom_fields.get(FIT) {
        return match action {
            "Approve one order" | "Return for revision" => false,
            "Approve revision" => verified(fit, issue.custom_fields.get(LOG)),
            _ => true,
        };
    }
    let Some(study) = issue.custom_fields.get(STUDY) else {
        return true;
    };
    match action {
        "Approve one order" => fits_geometry(study) && order_ids(study).next().is_some(),
        "Record verification" | "Approve revision" => fits_geometry(study),
        _ => true,
    }
}

pub(crate) fn record_review(
    issue: &mut Issue,
    actor: &Actor,
    request: &TransitionIssueRequest,
    now: DateTime<Utc>,
) -> ErpResult<()> {
    let study = issue.custom_fields.get(STUDY);
    let fit = issue.custom_fields.get(FIT);
    let verifying = request.action == "Record verification";
    if request.fit_verification.is_some() && (fit.is_none() || !verifying) {
        return Err(invalid(
            "Record measured revisions on a fit review during verification.",
        ));
    }
    if study.is_none() && fit.is_none() {
        return Ok(());
    }
    let note = request.comment.as_deref().unwrap_or_default().trim();
    if request.action == "Approve one order"
        && !note.split_once('\n').is_some_and(|(order, reason)| {
            !reason.trim().is_empty() && study.is_some_and(|s| order_ids(s).any(|id| id == order))
        })
    {
        return Err(invalid(
            "Choose one affected order and explain the exception.",
        ));
    }
    let mut entry = json!({
        "action": request.action, "by": actor.display_name, "actorId": actor.id,
        "at": format_utc(now), "note": note,
    });
    if let Some(fit) = fit.filter(|_| verifying) {
        let evidence = request
            .fit_verification
            .as_ref()
            .ok_or_else(|| invalid("Measure the corrected revision in CAD before verification."))?;
        FitReview::read(fit)?.verify(evidence)?;
        entry["fit_verification"] = json!(evidence);
    }
    let log = issue
        .custom_fields
        .entry(LOG.into())
        .or_insert_with(|| json!([]));
    log.as_array_mut()
        .ok_or_else(|| invalid("The decision history cannot be read."))?
        .push(entry);
    Ok(())
}

pub(crate) fn assembly_link(request: &CreateIssueRequest) -> Option<LinkTarget> {
    let study = request.custom_fields.get(STUDY)?;
    let part = study["partId"].as_str()?;
    if request.initial_links.iter().any(|link| {
        matches!(link, LinkTarget::DomainEntity {
        entity_kind: LinkedEntityKind::Part, entity_id, ..
    } if entity_id.trim() == part)
    }) {
        return None;
    }
    Some(LinkTarget::DomainEntity {
        entity_kind: LinkedEntityKind::Part,
        entity_id: part.to_string(),
        label: study["partName"].as_str().map(str::to_string),
    })
}

pub(crate) fn protect_assembly_link(issue: &Issue, kind: &str, id: &str) -> ErpResult<()> {
    if kind == "part"
        && issue
            .custom_fields
            .get(STUDY)
            .is_some_and(|study| study["partId"] == id)
    {
        return Err(invalid("The assembly link belongs to this change study."));
    }
    Ok(())
}

//! Corrective and Preventive Action (CAPA) lifecycle, 8D discipline tracking, effectiveness
//! verification closure, and ECO spawning.

use std::collections::BTreeMap;

use bomcad_erp_core::{ErpError, EventEnvelope, EventStore, PartId, PlantId, Revision};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Capa, Capa8dDisciplines, CapaId, CorrectiveAction, EffectivenessVerification, NcrId,
    OpenCapaInput,
};

use super::ncr::{SpawnQualityEcoBody, spawn_eco_from_quality};
use super::{
    CapaMetaRecord, EVENT_CAPA_META, QUALITY_WRITER_ID, QualityCaller, QualityError, QualityMember,
    QualityOutcome, QualityResult, build_member_display_name_map, default_plant,
    enforce_capa_verify_close_role, enforce_quality_or_eng_write, enforce_quality_write_role,
    enforce_tenant_read, hydrate_quality_engine, load_capa_meta, parse_flexible_date,
    resolve_company_code, resolve_quality_actor_name, serialize_capa,
};

#[derive(Debug, Default, Deserialize)]
pub struct ListCapasQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub ncr_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CapaActionInput {
    #[serde(default)]
    pub action_id: Option<String>,
    pub description: String,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default, alias = "eco_id")]
    pub linked_eco_id: Option<String>,
    #[serde(default, alias = "type")]
    pub action_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum PreventiveActionInput {
    Text(String),
    Structured(CapaActionInput),
}

#[derive(Debug, Deserialize)]
pub struct CreateCapaBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "id")]
    pub capa_id: Option<String>,
    #[serde(default)]
    pub ncr_id: Option<String>,
    #[serde(default)]
    pub ncr_ids: Vec<String>,
    pub root_cause: String,
    #[serde(default)]
    pub corrective_action: Option<String>,
    #[serde(default)]
    pub corrective_actions: Vec<CapaActionInput>,
    #[serde(default)]
    pub containment_action: Option<String>,
    #[serde(default)]
    pub preventive_actions: Vec<PreventiveActionInput>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub opened_at: Option<String>,
    #[serde(default, alias = "eco_id")]
    pub linked_eco_id: Option<String>,
    #[serde(default)]
    pub disciplines_8d: Option<Capa8dDisciplines>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CompleteCapaActionBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub linked_eco_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateCapa8dBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "eco_id")]
    pub linked_eco_id: Option<String>,
    #[serde(default)]
    pub disciplines_8d: Option<Capa8dDisciplines>,
    #[serde(default)]
    pub d1_team: Option<String>,
    #[serde(default)]
    pub d2_problem_statement: Option<String>,
    #[serde(default)]
    pub d3_containment: Option<String>,
    #[serde(default)]
    pub d4_root_cause_method: Option<String>,
    #[serde(default)]
    pub d5_chosen_corrective_action: Option<String>,
    #[serde(default)]
    pub d6_implementation_notes: Option<String>,
    #[serde(default)]
    pub d7_preventive_measures: Option<String>,
    #[serde(default)]
    pub d8_team_recognition: Option<String>,
}

fn default_true_effective() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
pub struct VerifyCloseCapaBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub verified_by: Option<String>,
    #[serde(default)]
    pub verified_at: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default = "default_true_effective")]
    pub effective: bool,
    #[serde(default)]
    pub evidence_inspection_ids: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

fn normalize_capa_action_type(raw: Option<&str>, default_type: &'static str) -> String {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "preventive" | "pa" | "preventative" => "preventive".to_string(),
        "corrective" | "ca" => "corrective".to_string(),
        _ => default_type.to_string(),
    }
}

fn clean_opt_str(v: Option<String>) -> Option<String> {
    v.and_then(|s| {
        let t = s.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    })
}

fn sanitize_capa_8d(d: Capa8dDisciplines) -> Capa8dDisciplines {
    Capa8dDisciplines {
        d1_team: clean_opt_str(d.d1_team),
        d2_problem_statement: clean_opt_str(d.d2_problem_statement),
        d3_containment: clean_opt_str(d.d3_containment),
        d4_root_cause_method: clean_opt_str(d.d4_root_cause_method),
        d5_chosen_corrective_action: clean_opt_str(d.d5_chosen_corrective_action),
        d6_implementation_notes: clean_opt_str(d.d6_implementation_notes),
        d7_preventive_measures: clean_opt_str(d.d7_preventive_measures),
        d8_team_recognition: clean_opt_str(d.d8_team_recognition),
    }
}

fn capa_8d_has_any_field(d: &Capa8dDisciplines) -> bool {
    d.d1_team.is_some()
        || d.d2_problem_statement.is_some()
        || d.d3_containment.is_some()
        || d.d4_root_cause_method.is_some()
        || d.d5_chosen_corrective_action.is_some()
        || d.d6_implementation_notes.is_some()
        || d.d7_preventive_measures.is_some()
        || d.d8_team_recognition.is_some()
}

fn merge_opt_text_field(base: Option<String>, patch: Option<String>) -> Option<String> {
    match patch {
        None => base,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
    }
}

fn merge_capa_8d(base: Option<Capa8dDisciplines>, patch: Capa8dDisciplines) -> Capa8dDisciplines {
    let base = base.unwrap_or_default();
    Capa8dDisciplines {
        d1_team: merge_opt_text_field(base.d1_team, patch.d1_team),
        d2_problem_statement: merge_opt_text_field(
            base.d2_problem_statement,
            patch.d2_problem_statement,
        ),
        d3_containment: merge_opt_text_field(base.d3_containment, patch.d3_containment),
        d4_root_cause_method: merge_opt_text_field(
            base.d4_root_cause_method,
            patch.d4_root_cause_method,
        ),
        d5_chosen_corrective_action: merge_opt_text_field(
            base.d5_chosen_corrective_action,
            patch.d5_chosen_corrective_action,
        ),
        d6_implementation_notes: merge_opt_text_field(
            base.d6_implementation_notes,
            patch.d6_implementation_notes,
        ),
        d7_preventive_measures: merge_opt_text_field(
            base.d7_preventive_measures,
            patch.d7_preventive_measures,
        ),
        d8_team_recognition: merge_opt_text_field(
            base.d8_team_recognition,
            patch.d8_team_recognition,
        ),
    }
}

fn serialize_capa_with_names(
    capa: &Capa,
    meta: Option<&CapaMetaRecord>,
    member_names: &BTreeMap<String, String>,
) -> Value {
    let opened_by_name = resolve_quality_actor_name(member_names, &capa.opened_by);
    let mut val = serialize_capa(capa, meta, opened_by_name);
    if let Some(obj) = val.as_object_mut() {
        let top_owner_name = capa
            .corrective_actions
            .first()
            .and_then(|a| resolve_quality_actor_name(member_names, &a.owner));
        obj.insert(
            "owner_name".to_string(),
            top_owner_name.map(Value::String).unwrap_or(Value::Null),
        );
        if obj
            .get("linked_eco_id")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().is_empty())
        {
            obj.insert("linked_eco_id".to_string(), Value::Null);
        }
        for key in ["corrective_actions", "preventive_action_items"] {
            if let Some(items) = obj.get_mut(key).and_then(Value::as_array_mut) {
                for item in items {
                    if let Some(item_obj) = item.as_object_mut() {
                        let resolved = item_obj
                            .get("owner")
                            .and_then(Value::as_str)
                            .and_then(|o| resolve_quality_actor_name(member_names, o));
                        item_obj.insert(
                            "owner_name".to_string(),
                            resolved.map(Value::String).unwrap_or(Value::Null),
                        );
                    }
                }
            }
        }
    }
    val
}

pub fn list_capas(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    query: &ListCapasQuery,
) -> QualityResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let ncr_filter = query
        .ncr_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let capa_meta = load_capa_meta(db, &company)?;
    let mut list: Vec<&Capa> = qe
        .capas()
        .values()
        .filter(|c| caller.actor.can_access_scope(&c.company, Some(&c.plant)))
        .filter(|c| ncr_filter.is_none_or(|nid| c.ncr_ids.iter().any(|x| x.as_str() == nid)))
        .collect();
    list.sort_by(|a, b| b.opened_at.cmp(&a.opened_at).then(a.id.cmp(&b.id)));

    let member_names = build_member_display_name_map(members, caller);
    let capas: Vec<Value> = list
        .into_iter()
        .map(|c| serialize_capa_with_names(c, capa_meta.get(c.id.as_str()), &member_names))
        .collect();
    Ok(json!({
        "company": company.as_str(),
        "capas": capas,
    }))
}

pub fn open_capa(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    req: CreateCapaBody,
) -> QualityResult<QualityOutcome> {
    enforce_quality_write_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;

    let mut ncr_ids: Vec<NcrId> = req
        .ncr_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(NcrId::new)
        .collect();
    if let Some(single) = req
        .ncr_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let nid = NcrId::new(single);
        if !ncr_ids.contains(&nid) {
            ncr_ids.push(nid);
        }
    }

    let ncr_plant = ncr_ids
        .first()
        .and_then(|nid| qe.ncr(nid))
        .map(|n| n.plant.clone());
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => match ncr_plant {
            Some(p) => p,
            None => default_plant(db, &company, None)?,
        },
    };
    let qe_actor = enforce_quality_or_eng_write(caller, &company, Some(&plant))?;

    let opened_at = match req.opened_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "opened_at")?,
        _ => Utc::now().date_naive(),
    };
    let capa_id = match req
        .capa_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => CapaId::new(id),
        None => {
            let seq = db.next_sequence(&format!("CAPA-{}", company.as_str()))?;
            CapaId::new(format!("CAPA-{}-{seq:04}", opened_at.format("%Y")))
        }
    };

    let default_owner = req
        .owner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&caller.actor.id)
        .to_string();
    let default_due_date = match req.due_date.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "due_date")?,
        _ => opened_at + Duration::days(14),
    };

    let mut actions: Vec<CorrectiveAction> = Vec::new();
    let mut preventive_strings: Vec<String> = Vec::new();
    let mut action_types: BTreeMap<String, String> = BTreeMap::new();
    let mut ca_seq = 0usize;
    let mut pa_seq = 0usize;

    for raw in req.corrective_actions {
        let desc = raw.description.trim();
        if desc.is_empty() {
            continue;
        }
        let kind = normalize_capa_action_type(raw.action_type.as_deref(), "corrective");
        let action_id = match raw
            .action_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(id) => id.to_string(),
            None if kind == "preventive" => {
                pa_seq += 1;
                format!("PA-{pa_seq}")
            }
            None => {
                ca_seq += 1;
                format!("CA-{ca_seq}")
            }
        };
        let due_date = match raw.due_date.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => parse_flexible_date(s, "due_date")?,
            _ => default_due_date,
        };
        let completed_at = match raw.completed_at.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => Some(parse_flexible_date(s, "completed_at")?),
            _ => None,
        };
        let owner = raw
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| default_owner.clone());
        let linked_eco = raw
            .linked_eco_id
            .as_deref()
            .or(req.linked_eco_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if kind == "preventive" && !preventive_strings.iter().any(|s| s == desc) {
            preventive_strings.push(desc.to_string());
        }
        action_types.insert(action_id.clone(), kind);
        actions.push(CorrectiveAction {
            action_id,
            description: desc.to_string(),
            owner,
            due_date,
            completed_at,
            linked_eco_id: linked_eco,
        });
    }

    for pa in req.preventive_actions {
        match pa {
            PreventiveActionInput::Text(txt) => {
                let trimmed = txt.trim();
                if !trimmed.is_empty() && !preventive_strings.iter().any(|s| s == trimmed) {
                    preventive_strings.push(trimmed.to_string());
                }
            }
            PreventiveActionInput::Structured(raw) => {
                let desc = raw.description.trim();
                if desc.is_empty() {
                    continue;
                }
                let kind = normalize_capa_action_type(raw.action_type.as_deref(), "preventive");
                let action_id = match raw
                    .action_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(id) => id.to_string(),
                    None => {
                        pa_seq += 1;
                        format!("PA-{pa_seq}")
                    }
                };
                let due_date = match raw.due_date.as_deref().map(str::trim) {
                    Some(s) if !s.is_empty() => parse_flexible_date(s, "due_date")?,
                    _ => default_due_date,
                };
                let completed_at = match raw.completed_at.as_deref().map(str::trim) {
                    Some(s) if !s.is_empty() => Some(parse_flexible_date(s, "completed_at")?),
                    _ => None,
                };
                let owner = raw
                    .owner
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| default_owner.clone());
                let linked_eco = raw
                    .linked_eco_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if !preventive_strings.iter().any(|s| s == desc) {
                    preventive_strings.push(desc.to_string());
                }
                action_types.insert(action_id.clone(), kind);
                actions.push(CorrectiveAction {
                    action_id,
                    description: desc.to_string(),
                    owner,
                    due_date,
                    completed_at,
                    linked_eco_id: linked_eco,
                });
            }
        }
    }

    if actions.is_empty()
        && let Some(desc) = req
            .corrective_action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        action_types.insert("CA-1".to_string(), "corrective".to_string());
        actions.push(CorrectiveAction {
            action_id: "CA-1".to_string(),
            description: desc.to_string(),
            owner: default_owner.clone(),
            due_date: default_due_date,
            completed_at: None,
            linked_eco_id: req
                .linked_eco_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        });
    } else if actions.is_empty() && !preventive_strings.is_empty() {
        for desc in &preventive_strings {
            pa_seq += 1;
            let action_id = format!("PA-{pa_seq}");
            action_types.insert(action_id.clone(), "preventive".to_string());
            actions.push(CorrectiveAction {
                action_id,
                description: desc.clone(),
                owner: default_owner.clone(),
                due_date: default_due_date,
                completed_at: None,
                linked_eco_id: None,
            });
        }
    }

    let mut capa_record = qe
        .open_capa(
            db,
            &qe_actor,
            OpenCapaInput {
                id: capa_id,
                company: company.clone(),
                plant: plant.clone(),
                ncr_ids,
                root_cause: req.root_cause.trim().to_string(),
                containment_action: req.containment_action,
                corrective_actions: actions,
                preventive_actions: preventive_strings,
                opened_at,
            },
        )?
        .capa;

    if let Some(d8) = req.disciplines_8d {
        let sanitized = sanitize_capa_8d(d8);
        if capa_8d_has_any_field(&sanitized) {
            capa_record = qe
                .update_capa_8d(db, &qe_actor, &capa_record.id, sanitized)?
                .clone();
        }
    }

    let top_linked_eco = req
        .linked_eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            capa_record
                .corrective_actions
                .iter()
                .find_map(|a| a.linked_eco_id.clone())
        });
    let capa_meta = CapaMetaRecord {
        capa_id: capa_record.id.as_str().to_string(),
        linked_eco_id: top_linked_eco,
        action_types,
    };
    if !capa_meta.action_types.is_empty() || capa_meta.linked_eco_id.is_some() {
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(plant),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            capa_record.id.as_str(),
            EVENT_CAPA_META,
            serde_json::to_value(&capa_meta)
                .map_err(|e| QualityError::Internal(format!("serializing CAPA meta: {e}")))?,
        );
        db.append(&[meta_env])?;
    }

    let member_names = build_member_display_name_map(members, caller);
    Ok(QualityOutcome {
        data: json!({
            "capa": serialize_capa_with_names(&capa_record, Some(&capa_meta), &member_names),
        }),
        events: vec![json!({
            "kind": "capa.opened",
            "company": company.as_str(),
            "capa_id": capa_record.id.as_str(),
            "actor": caller.actor.id,
        })],
    })
}

pub fn complete_capa_action(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    id: &str,
    action_id: &str,
    req: CompleteCapaActionBody,
) -> QualityResult<QualityOutcome> {
    enforce_quality_write_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let capa_id = CapaId::new(id.trim());
    let existing = qe
        .capa(&capa_id)
        .cloned()
        .ok_or_else(|| QualityError::NotFound(format!("CAPA '{}' not found", capa_id.as_str())))?;
    let qe_actor = enforce_quality_or_eng_write(caller, &company, Some(&existing.plant))?;

    let completed_at = match req.completed_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "completed_at")?,
        _ => Utc::now().date_naive(),
    };
    let linked_eco_id = req
        .linked_eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let updated = qe
        .complete_corrective_action(
            db,
            &qe_actor,
            &capa_id,
            action_id.trim(),
            completed_at,
            linked_eco_id.clone(),
        )?
        .clone();

    if let Some(ref eco_id) = linked_eco_id {
        let prev_meta = load_capa_meta(db, &company)?.remove(capa_id.as_str());
        let meta = CapaMetaRecord {
            capa_id: capa_id.as_str().to_string(),
            linked_eco_id: Some(eco_id.clone()),
            action_types: prev_meta.map(|m| m.action_types).unwrap_or_default(),
        };
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(existing.plant),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            capa_id.as_str(),
            EVENT_CAPA_META,
            serde_json::to_value(&meta)
                .map_err(|e| QualityError::Internal(format!("serializing CAPA meta: {e}")))?,
        );
        db.append(&[meta_env])?;
    }

    let capa_meta = load_capa_meta(db, &company)?;
    let member_names = build_member_display_name_map(members, caller);
    Ok(QualityOutcome {
        data: json!({
            "capa": serialize_capa_with_names(&updated, capa_meta.get(updated.id.as_str()), &member_names),
        }),
        events: vec![json!({
            "kind": "capa.action_completed",
            "company": company.as_str(),
            "capa_id": updated.id.as_str(),
            "action_id": action_id.trim(),
            "linked_eco_id": linked_eco_id,
            "actor": caller.user_id,
        })],
    })
}

pub fn update_capa_8d(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    id: &str,
    req: UpdateCapa8dBody,
) -> QualityResult<QualityOutcome> {
    enforce_quality_write_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let capa_id = CapaId::new(id.trim());
    let existing = qe
        .capa(&capa_id)
        .cloned()
        .ok_or_else(|| QualityError::NotFound(format!("CAPA '{}' not found", capa_id.as_str())))?;
    let qe_actor = enforce_quality_or_eng_write(caller, &company, Some(&existing.plant))?;
    if existing.status != crate::CapaStatus::Open {
        return Err(QualityError::Validation(format!(
            "CAPA '{}' is already closed",
            capa_id.as_str()
        )));
    }

    let flat_patch = Capa8dDisciplines {
        d1_team: req.d1_team,
        d2_problem_statement: req.d2_problem_statement,
        d3_containment: req.d3_containment,
        d4_root_cause_method: req.d4_root_cause_method,
        d5_chosen_corrective_action: req.d5_chosen_corrective_action,
        d6_implementation_notes: req.d6_implementation_notes,
        d7_preventive_measures: req.d7_preventive_measures,
        d8_team_recognition: req.d8_team_recognition,
    };
    let has_any_8d_patch = req
        .disciplines_8d
        .as_ref()
        .is_some_and(capa_8d_has_any_field)
        || capa_8d_has_any_field(&flat_patch);
    let has_linked_eco_patch = req.linked_eco_id.is_some();
    if !has_any_8d_patch && !has_linked_eco_patch {
        return Err(QualityError::BadRequest(
            "Provide at least one 8D discipline field (d1_team..d8_team_recognition) or linked_eco_id"
                .into(),
        ));
    }

    let mut merged = existing.disciplines_8d.clone();
    if let Some(nested) = req.disciplines_8d {
        merged = Some(merge_capa_8d(merged, nested));
    }
    let final_8d = merge_capa_8d(merged, flat_patch);
    let updated = if has_any_8d_patch {
        qe.update_capa_8d(db, &qe_actor, &capa_id, final_8d)?.clone()
    } else {
        existing.clone()
    };

    if let Some(raw_eco_id) = req.linked_eco_id {
        let trimmed_eco = raw_eco_id.trim();
        let existing_meta = load_capa_meta(db, &company)?;
        let action_types = existing_meta
            .get(capa_id.as_str())
            .map(|m| m.action_types.clone())
            .unwrap_or_default();
        let meta = CapaMetaRecord {
            capa_id: capa_id.as_str().to_string(),
            linked_eco_id: Some(trimmed_eco.to_string()),
            action_types,
        };
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(existing.plant),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            capa_id.as_str(),
            EVENT_CAPA_META,
            serde_json::to_value(&meta)
                .map_err(|e| QualityError::Internal(format!("serializing CAPA meta: {e}")))?,
        );
        db.append(&[meta_env])?;
    }

    let capa_meta = load_capa_meta(db, &company)?;
    let member_names = build_member_display_name_map(members, caller);
    Ok(QualityOutcome {
        data: json!({
            "capa": serialize_capa_with_names(&updated, capa_meta.get(updated.id.as_str()), &member_names),
        }),
        events: vec![json!({
            "kind": "capa.8d_updated",
            "company": company.as_str(),
            "capa_id": updated.id.as_str(),
            "actor": caller.user_id,
        })],
    })
}

pub fn verify_close_capa(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    id: &str,
    req: VerifyCloseCapaBody,
) -> QualityResult<QualityOutcome> {
    enforce_capa_verify_close_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let capa_id = CapaId::new(id.trim());
    let existing = qe
        .capa(&capa_id)
        .cloned()
        .ok_or_else(|| QualityError::NotFound(format!("CAPA '{}' not found", capa_id.as_str())))?;
    let qe_actor = enforce_quality_or_eng_write(caller, &company, Some(&existing.plant))?;

    let method = req
        .method
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let notes = req.notes.unwrap_or_default().trim().to_string();
    let evidence_inspection_ids: Vec<String> = req
        .evidence_inspection_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if method.is_empty() || (notes.is_empty() && evidence_inspection_ids.is_empty()) {
        return Err(QualityError::Custom {
            status_code: 400,
            code: "CAPA_VERIFICATION_REQUIRED",
            message: format!(
                "Cannot close CAPA '{}': a non-empty verification method and either objective verification notes or evidence_inspection_ids are required",
                capa_id.as_str()
            ),
            details: json!({ "capa_id": capa_id.as_str() }),
        });
    }

    let capa_meta = load_capa_meta(db, &company)?;
    let is_eco_implemented = |eco_id: &str| -> bool {
        match db.get_eco(eco_id) {
            Ok(Some(row)) => {
                row.company == company && row.status.trim().eq_ignore_ascii_case("implemented")
            }
            _ => false,
        }
    };
    if let Some(meta_eco_id) = capa_meta
        .get(capa_id.as_str())
        .and_then(|m| m.linked_eco_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !is_eco_implemented(meta_eco_id)
    {
        let eco_status = db
            .get_eco(meta_eco_id)
            .ok()
            .flatten()
            .filter(|r| r.company == company)
            .map(|r| r.status)
            .unwrap_or_else(|| "not_found".to_string());
        return Err(QualityError::Custom {
            status_code: 409,
            code: "CAPA_LINKED_ECO_NOT_IMPLEMENTED",
            message: format!(
                "Cannot close CAPA '{}': linked ECO '{}' is currently '{}' and must be Implemented before CAPA closure",
                capa_id.as_str(),
                meta_eco_id,
                eco_status
            ),
            details: json!({
                "capa_id": capa_id.as_str(),
                "linked_eco_id": meta_eco_id,
                "eco_status": eco_status,
            }),
        });
    }

    let verified_at = match req.verified_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "verified_at")?,
        _ => Utc::now().date_naive(),
    };
    let _ = req.verified_by;
    let member_names = build_member_display_name_map(members, caller);
    let verified_by = resolve_quality_actor_name(&member_names, &caller.user_id)
        .or_else(|| {
            let actor_dn = caller.actor.display_name.trim();
            (!actor_dn.is_empty()).then(|| actor_dn.to_string())
        })
        .unwrap_or_else(|| caller.display_name.clone());
    let verification = EffectivenessVerification {
        verified_by,
        verified_at,
        method,
        effective: req.effective,
        evidence_inspection_ids,
        notes,
    };

    let out = qe
        .verify_and_close_capa_with_eco_gate(
            db,
            &qe_actor,
            &capa_id,
            verification,
            is_eco_implemented,
        )
        .map_err(|err| {
            if let ErpError::Validation(ref msg) = err
                && msg.contains("is not yet Implemented")
            {
                return QualityError::Custom {
                    status_code: 409,
                    code: "CAPA_LINKED_ECO_NOT_IMPLEMENTED",
                    message: msg.clone(),
                    details: json!({ "capa_id": capa_id.as_str() }),
                };
            }
            QualityError::from(err)
        })?;

    Ok(QualityOutcome {
        data: json!({
            "capa": serialize_capa_with_names(&out.capa, capa_meta.get(out.capa.id.as_str()), &member_names),
            "closed_ncrs": out.closed_ncrs,
        }),
        events: vec![json!({
            "kind": "capa.closed",
            "company": company.as_str(),
            "capa_id": out.capa.id.as_str(),
            "closed_ncrs": out.closed_ncrs,
            "actor": caller.user_id,
        })],
    })
}

pub fn spawn_eco_from_capa(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    id: &str,
    req: SpawnQualityEcoBody,
) -> QualityResult<QualityOutcome> {
    enforce_quality_write_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let capa_id = CapaId::new(id.trim());
    let capa = qe
        .capa(&capa_id)
        .cloned()
        .ok_or_else(|| QualityError::NotFound(format!("CAPA '{}' not found", capa_id.as_str())))?;
    let _ = enforce_quality_or_eng_write(caller, &company, Some(&capa.plant))?;

    let linked_ncr = capa.ncr_ids.iter().find_map(|nid| qe.ncr(nid)).cloned();
    let explicit_part = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new);
    let default_part = explicit_part
        .or_else(|| {
            linked_ncr
                .as_ref()
                .map(|n| n.part_id.clone())
                .filter(|p| !p.as_str().trim().is_empty())
        })
        .ok_or_else(|| {
            QualityError::Validation(format!(
                "CAPA '{}' has no linked NCR part; provide a non-empty part_id when spawning an ECO from a standalone CAPA",
                capa.id.as_str()
            ))
        })?;
    let default_rev = linked_ncr
        .as_ref()
        .map(|n| n.revision.clone())
        .unwrap_or_else(|| Revision::new("A"));
    let default_title = format!("CAPA Fix ({}): {}", capa.id.as_str(), capa.root_cause);
    let source_ncr_id = linked_ncr.as_ref().map(|n| n.id.as_str().to_string());
    let wbs_id = linked_ncr.and_then(|n| n.wbs_id);

    let (eco, workflow_version, event) = spawn_eco_from_quality(
        db,
        &company,
        &capa.plant,
        caller,
        req,
        default_part,
        default_rev,
        default_title,
        source_ncr_id,
        Some(capa.id.as_str().to_string()),
        wbs_id,
    )?;

    let capa_meta = load_capa_meta(db, &company)?;
    let member_names = build_member_display_name_map(members, caller);
    Ok(QualityOutcome {
        data: json!({
            "eco_id": eco.eco_id,
            "eco": eco,
            "workflow_version": workflow_version,
            "linked_eco_id": eco.eco_id,
            "capa": serialize_capa_with_names(&capa, capa_meta.get(capa.id.as_str()), &member_names),
        }),
        events: vec![event],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::CompanyCode;
    use chrono::NaiveDate;

    use crate::CapaStatus;

    #[test]
    fn serialize_capa_with_names_resolves_action_owners_and_omits_unknown_uuids() {
        let member_uuid = "01944b5e-2222-7000-8000-000000000001";
        let unknown_uuid = "01944b5e-9999-7000-8000-000000000009";
        let due = NaiveDate::from_ymd_opt(2026, 6, 15).expect("due date");

        let capa = Capa {
            id: CapaId::new("CAPA-2026-0001"),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US01-01"),
            ncr_ids: vec![NcrId::new("NCR-1")],
            root_cause: "Fixture dowel wear".to_string(),
            containment_action: None,
            corrective_actions: vec![
                CorrectiveAction {
                    action_id: "CA-1".to_string(),
                    description: "Replace worn dowel pin".to_string(),
                    owner: member_uuid.to_string(),
                    due_date: due,
                    completed_at: None,
                    linked_eco_id: None,
                },
                CorrectiveAction {
                    action_id: "CA-2".to_string(),
                    description: "Update setup sheet".to_string(),
                    owner: "Kelly Chen".to_string(),
                    due_date: due,
                    completed_at: None,
                    linked_eco_id: None,
                },
                CorrectiveAction {
                    action_id: "PA-1".to_string(),
                    description: "Schedule quarterly fixture gauge check".to_string(),
                    owner: unknown_uuid.to_string(),
                    due_date: due,
                    completed_at: None,
                    linked_eco_id: None,
                },
            ],
            preventive_actions: vec!["Schedule quarterly fixture gauge check".to_string()],
            status: CapaStatus::Open,
            opened_by: member_uuid.to_string(),
            opened_at: NaiveDate::from_ymd_opt(2026, 6, 1).expect("opened date"),
            verification: None,
            disciplines_8d: None,
        };
        let mut action_types = BTreeMap::new();
        action_types.insert("CA-1".to_string(), "corrective".to_string());
        action_types.insert("CA-2".to_string(), "corrective".to_string());
        action_types.insert("PA-1".to_string(), "preventive".to_string());
        let meta = CapaMetaRecord {
            capa_id: capa.id.as_str().to_string(),
            linked_eco_id: None,
            action_types,
        };

        let mut member_names = BTreeMap::new();
        member_names.insert(member_uuid.to_string(), "Quinn Quality".to_string());

        let json = serialize_capa_with_names(&capa, Some(&meta), &member_names);
        assert_eq!(json["opened_by_name"], "Quinn Quality");
        assert_eq!(json["owner_name"], "Quinn Quality");
        assert_eq!(json["corrective_actions"][0]["owner_name"], "Quinn Quality");
        assert_eq!(json["corrective_actions"][1]["owner_name"], "Kelly Chen");
        assert!(json["corrective_actions"][2]["owner_name"].is_null());
        assert!(json["preventive_action_items"][0]["owner_name"].is_null());
    }

    #[test]
    fn merge_capa_8d_clears_explicit_empty_strings_and_preserves_omitted_fields() {
        let base = Some(Capa8dDisciplines {
            d1_team: Some("Kelly, Quinn".to_string()),
            d2_problem_statement: Some("Spindle runout".to_string()),
            d3_containment: Some("Quarantine lot".to_string()),
            d4_root_cause_method: Some("5-Why".to_string()),
            ..Default::default()
        });
        let patch = Capa8dDisciplines {
            d1_team: Some(String::new()),
            d2_problem_statement: Some("   ".to_string()),
            d3_containment: None,
            d4_root_cause_method: Some("  Ishikawa  ".to_string()),
            ..Default::default()
        };
        let merged = merge_capa_8d(base, patch);
        assert_eq!(merged.d1_team, None);
        assert_eq!(merged.d2_problem_statement, None);
        assert_eq!(merged.d3_containment.as_deref(), Some("Quarantine lot"));
        assert_eq!(merged.d4_root_cause_method.as_deref(), Some("Ishikawa"));
    }

    #[test]
    fn update_capa_8d_clears_fields_and_linked_eco_id() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let caller = QualityCaller {
            actor: bomcad_erp_core::Actor::system_admin("qa-1"),
            user_id: "qa-1".to_string(),
            display_name: "Quinn Quality".to_string(),
            is_agent: false,
        };
        let open_out = open_capa(
            &db,
            &caller,
            &[],
            CreateCapaBody {
                company: Some("US01".to_string()),
                plant: Some("US01-01".to_string()),
                capa_id: Some("CAPA-CLEAR-1".to_string()),
                ncr_id: None,
                ncr_ids: Vec::new(),
                root_cause: "Bore chatter".to_string(),
                corrective_action: Some("Regrind collet".to_string()),
                corrective_actions: Vec::new(),
                containment_action: None,
                preventive_actions: Vec::new(),
                owner: Some("qa-1".to_string()),
                due_date: Some("2026-07-01".to_string()),
                opened_at: Some("2026-06-01".to_string()),
                linked_eco_id: Some("ECO-OLD-1".to_string()),
                disciplines_8d: Some(Capa8dDisciplines {
                    d1_team: Some("Kelly, Quinn".to_string()),
                    d2_problem_statement: Some("Chatter marks on bore".to_string()),
                    ..Default::default()
                }),
            },
        )
        .expect("open capa");
        assert_eq!(open_out.data["capa"]["linked_eco_id"], "ECO-OLD-1");
        assert_eq!(
            open_out.data["capa"]["disciplines_8d"]["d1_team"],
            "Kelly, Quinn"
        );

        let cleared_out = update_capa_8d(
            &db,
            &caller,
            &[],
            "CAPA-CLEAR-1",
            UpdateCapa8dBody {
                company: Some("US01".to_string()),
                linked_eco_id: Some(String::new()),
                d1_team: Some(String::new()),
                ..Default::default()
            },
        )
        .expect("clear 8d field and linked eco");
        assert!(cleared_out.data["capa"]["linked_eco_id"].is_null());
        assert!(cleared_out.data["capa"]["disciplines_8d"]["d1_team"].is_null());
        assert_eq!(
            cleared_out.data["capa"]["disciplines_8d"]["d2_problem_statement"],
            "Chatter marks on bore"
        );

        let listed = list_capas(
            &db,
            &caller,
            &[],
            &ListCapasQuery {
                company: Some("US01".to_string()),
                ncr_id: None,
            },
        )
        .expect("list capas");
        let item = listed["capas"]
            .as_array()
            .expect("capas array")
            .iter()
            .find(|c| c["capa_id"] == "CAPA-CLEAR-1")
            .expect("capa present");
        assert!(item["linked_eco_id"].is_null());
        assert!(item["disciplines_8d"]["d1_team"].is_null());
        assert_eq!(
            item["disciplines_8d"]["d2_problem_statement"],
            "Chatter marks on bore"
        );

        let empty_err = update_capa_8d(
            &db,
            &caller,
            &[],
            "CAPA-CLEAR-1",
            UpdateCapa8dBody {
                company: Some("US01".to_string()),
                ..Default::default()
            },
        )
        .expect_err("empty patch rejected");
        assert!(matches!(empty_err, QualityError::BadRequest(_)));
    }

    #[test]
    fn spawn_eco_from_standalone_capa_requires_explicit_part_id() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let caller = QualityCaller {
            actor: bomcad_erp_core::Actor::system_admin("qa-1"),
            user_id: "qa-1".to_string(),
            display_name: "Quinn Quality".to_string(),
            is_agent: false,
        };
        open_capa(
            &db,
            &caller,
            &[],
            CreateCapaBody {
                company: Some("US01".to_string()),
                plant: Some("US01-01".to_string()),
                capa_id: Some("CAPA-STANDALONE-1".to_string()),
                ncr_id: None,
                ncr_ids: Vec::new(),
                root_cause: "Deburr step omitted on fixture change".to_string(),
                corrective_action: Some("Add deburr operation".to_string()),
                corrective_actions: Vec::new(),
                containment_action: None,
                preventive_actions: Vec::new(),
                owner: Some("qa-1".to_string()),
                due_date: Some("2026-07-01".to_string()),
                opened_at: Some("2026-06-01".to_string()),
                linked_eco_id: None,
                disciplines_8d: None,
            },
        )
        .expect("open standalone capa");

        for missing_part in [None, Some(String::new()), Some("   ".to_string())] {
            let err = spawn_eco_from_capa(
                &db,
                &caller,
                &[],
                "CAPA-STANDALONE-1",
                SpawnQualityEcoBody {
                    company: Some("US01".to_string()),
                    part_id: missing_part,
                    ..Default::default()
                },
            )
            .expect_err("standalone CAPA without part_id rejected");
            assert!(matches!(err, QualityError::Validation(_)));
        }

        let spawned = spawn_eco_from_capa(
            &db,
            &caller,
            &[],
            "CAPA-STANDALONE-1",
            SpawnQualityEcoBody {
                company: Some("US01".to_string()),
                part_id: Some("BRK-100".to_string()),
                ..Default::default()
            },
        )
        .expect("standalone CAPA with explicit part_id succeeds");
        assert_eq!(spawned.data["eco"]["part_id"], "BRK-100");
        assert_eq!(spawned.data["eco"]["source_capa_id"], "CAPA-STANDALONE-1");
    }
}

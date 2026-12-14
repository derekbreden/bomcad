//! Tenant-defined custom product family authoring, validation, persistence, and catalog loading.

use std::collections::BTreeMap;
use std::str::FromStr;

use bomcad_configurator::{
    Characteristic, CharacteristicDef, CharacteristicValue, ConstraintRule, DynamicFamilyCatalog,
    DynamicGeometrySpec, DynamicProductFamily, FamilySummary, Predicate, PricingRule,
    PricingSchedule, ProductModel, QuantityExpr, SolvedConfiguration, SuperBomItem, SuperRoutingOp,
    decimal_from_json, deserialize_opt_decimal_flex, resolve_family,
};
use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, EventEnvelope, EventFilter, EventStore, Money, PartId,
    Permission, PlantId, Revision, Unit,
};
use bomcad_master::{ItemRecord, PlantMrpSettings, PlantRecord, WorkCenterRecord};
use bomcad_ops::{WorkCenter, WorkCenterId};
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::workbench::{
    PERMS_CUSTOM_FAMILY_WRITE, SALES_WORKBENCH_WRITER_ID, WorkbenchCaller, WorkbenchError,
    WorkbenchResult, check_any_permission, check_permission, default_company_currency,
    ensure_human_actor, infer_wc_kind, list_all_master, normalize_opt_text, resolve_company_code,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CustomLeadTimeRule {
    pub id: String,
    pub condition: Predicate,
    pub delta_days: i64,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct AuthoringCompatibilityRule {
    #[serde(default)]
    pub id: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub when: Value,
    #[serde(default)]
    pub then: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub delta_amount: Option<Decimal>,
    #[serde(default)]
    pub delta_days: Option<i64>,
    #[serde(default, alias = "explanation")]
    pub message: Option<String>,
}

/// Result of creating, updating, or deleting a custom product family, paired with SSE events.
#[derive(Debug, Clone)]
pub struct CustomFamilyMutationOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

pub(crate) fn load_custom_families_for_company(
    db: &TenantDb,
    company: &CompanyCode,
) -> WorkbenchResult<Vec<DynamicProductFamily>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("cpq_family".to_string()),
        ..Default::default()
    })?;
    let mut latest: BTreeMap<String, DynamicProductFamily> = BTreeMap::new();
    for ev in events {
        if ev.event_type == "cpq.family_upserted"
            && let Ok(fam) = DynamicProductFamily::from_json_value(ev.payload.clone())
            && fam.company == *company
        {
            latest.insert(fam.family_code.clone(), fam);
        } else if ev.event_type == "cpq.family_deleted" && ev.company == *company {
            let code = ev
                .payload
                .get("family_code")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ev.aggregate_id.trim());
            if !code.is_empty() && latest.remove(code).is_none() {
                let matching_key = latest
                    .keys()
                    .find(|k| k.eq_ignore_ascii_case(code))
                    .cloned();
                if let Some(k) = matching_key {
                    latest.remove(&k);
                }
            }
        }
    }
    Ok(latest.into_values().collect())
}

pub(crate) fn build_family_catalog_for_company(
    db: &TenantDb,
    company: &CompanyCode,
) -> WorkbenchResult<(DynamicFamilyCatalog, BTreeMap<String, DynamicProductFamily>)> {
    let mut catalog = DynamicFamilyCatalog::with_builtins();
    let custom_list = load_custom_families_for_company(db, company)?;
    let mut custom_map = BTreeMap::new();
    for fam in custom_list {
        let code = fam.family_code.clone();
        if catalog.register_dynamic(fam.clone()).is_ok() {
            custom_map.insert(code, fam);
        }
    }
    Ok((catalog, custom_map))
}

pub(crate) fn resolve_model_from_catalog(
    catalog: &DynamicFamilyCatalog,
    family_id: &str,
) -> WorkbenchResult<(String, ProductModel)> {
    let trimmed = family_id.trim();
    if let Ok((model, _builder)) = resolve_family(trimmed) {
        return Ok((model.family_code.clone(), model));
    }
    if let Some(model) = catalog.get_model(trimmed) {
        return Ok((model.family_code.clone(), model.clone()));
    }
    for summary in catalog.list_families() {
        if summary.family_code.eq_ignore_ascii_case(trimmed)
            && let Some(model) = catalog.get_model(&summary.family_code)
        {
            return Ok((model.family_code.clone(), model.clone()));
        }
    }
    Err(WorkbenchError::NotFound(format!(
        "unknown product family '{trimmed}'"
    )))
}

pub(crate) fn resolve_item_lead_time_days(
    item: Option<&ItemRecord>,
    plant_id: Option<&PlantId>,
    bom_fallback_days: u32,
) -> u32 {
    let Some(it) = item else {
        return bom_fallback_days;
    };
    let from_mrp = |m: &PlantMrpSettings| -> Option<u32> {
        m.planned_delivery_days
            .filter(|&d| d > 0)
            .or_else(|| m.in_house_production_days.filter(|&d| d > 0))
            .or_else(|| (m.lead_time_days > 0).then_some(m.lead_time_days))
    };
    if let Some(pid) = plant_id
        && let Some(mrp) = it.plant_mrp.get(pid.as_str())
        && let Some(d) = from_mrp(mrp)
    {
        return d;
    }
    for mrp in it.plant_mrp.values() {
        if let Some(d) = from_mrp(mrp) {
            return d;
        }
    }
    bom_fallback_days
}

fn validate_tenant_cad_file(
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
    field_name: &str,
) -> WorkbenchResult<String> {
    let trimmed = file_id.trim();
    if trimmed.is_empty() {
        return Err(WorkbenchError::Validation(format!(
            "{field_name} must not be empty when provided"
        )));
    }
    let row = db.get_file(trimmed)?;
    match row {
        Some(f) if f.company == *company => Ok(f.file_id),
        _ => Err(WorkbenchError::Validation(format!(
            "{field_name} '{trimmed}' was not found in files for company '{}'",
            company.as_str()
        ))),
    }
}

pub(crate) fn extract_family_cad_metadata(
    family: &DynamicProductFamily,
    tenant: &str,
) -> (Option<String>, Option<String>, BTreeMap<String, String>) {
    let cad_file_id = family
        .metadata
        .get("cad_file_id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cad_model_url = cad_file_id
        .as_ref()
        .map(|fid| format!("/api/tenants/{tenant}/cad/models/{fid}"));
    let variant_cad_files: BTreeMap<String, String> = family
        .metadata
        .get("variant_cad_files_json")
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(raw).ok())
        .unwrap_or_default();
    (cad_file_id, cad_model_url, variant_cad_files)
}

pub(crate) fn resolve_family_cad_file(
    custom_family: Option<&DynamicProductFamily>,
    solved: &SolvedConfiguration,
    configured_sku: &str,
) -> Option<String> {
    let fam = custom_family?;
    if let Some(raw_map) = fam.metadata.get("variant_cad_files_json")
        && let Ok(variants) = serde_json::from_str::<BTreeMap<String, String>>(raw_map)
    {
        for (k, fid) in &variants {
            if !fid.trim().is_empty() && k.trim().eq_ignore_ascii_case(configured_sku) {
                return Some(fid.trim().to_string());
            }
        }
        let mut pair_candidates: Vec<(usize, &str, &str)> = Vec::new();
        for (k, fid) in &variants {
            let trimmed_fid = fid.trim();
            if trimmed_fid.is_empty() {
                continue;
            }
            let parts: Vec<&str> = k
                .split([',', ';'])
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect();
            if parts.is_empty() || !parts.iter().all(|p| p.contains('=') || p.contains(':')) {
                continue;
            }
            let all_match = parts.iter().all(|part| {
                let Some((ck, cv)) = part.split_once('=').or_else(|| part.split_once(':')) else {
                    return false;
                };
                let ck = ck.trim();
                let cv = cv.trim();
                solved
                    .values
                    .get(ck)
                    .is_some_and(|actual| actual.to_string().eq_ignore_ascii_case(cv))
            });
            if all_match {
                pair_candidates.push((parts.len(), k.as_str(), trimmed_fid));
            }
        }
        pair_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        if let Some((_, _, fid)) = pair_candidates.first() {
            return Some((*fid).to_string());
        }
        for (k, fid) in &variants {
            let trimmed_k = k.trim();
            let trimmed_fid = fid.trim();
            if trimmed_fid.is_empty() || trimmed_k.contains('=') || trimmed_k.contains(':') {
                continue;
            }
            if solved
                .values
                .values()
                .any(|v| v.to_string().eq_ignore_ascii_case(trimmed_k))
            {
                return Some(trimmed_fid.to_string());
            }
        }
    }

    fam.metadata
        .get("cad_file_id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_i64_flex(val: &Value, field: &str) -> WorkbenchResult<i64> {
    match val {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite() && (f.fract().abs() < 1e-9))
                    .map(|f| f.round() as i64)
            })
            .ok_or_else(|| {
                WorkbenchError::Validation(format!("'{field}' must be an integer, got {n}"))
            }),
        Value::String(s) => s.trim().parse::<i64>().map_err(|_| {
            WorkbenchError::Validation(format!("'{field}' must be an integer, got '{s}'"))
        }),
        other => Err(WorkbenchError::Validation(format!(
            "'{field}' must be an integer, got {other}"
        ))),
    }
}

fn parse_char_value_for_characteristic(
    char_opt: Option<&Characteristic>,
    raw: &Value,
    char_name: &str,
) -> WorkbenchResult<CharacteristicValue> {
    if let Ok(tagged) = serde_json::from_value::<CharacteristicValue>(raw.clone()) {
        return Ok(tagged);
    }
    match (char_opt, raw) {
        (Some(Characteristic::IntRange { .. }), v) => {
            Ok(CharacteristicValue::Int(parse_i64_flex(v, char_name)?))
        }
        (Some(Characteristic::DecimalRange { .. }), v) => {
            let d = decimal_from_json(v).map_err(|e| {
                WorkbenchError::Validation(format!("invalid decimal for '{char_name}': {e}"))
            })?;
            Ok(CharacteristicValue::Decimal(d))
        }
        (Some(Characteristic::Bool), Value::Bool(b)) => Ok(CharacteristicValue::Bool(*b)),
        (Some(Characteristic::Bool), Value::String(s)) => {
            match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => Ok(CharacteristicValue::Bool(true)),
                "false" | "0" | "no" => Ok(CharacteristicValue::Bool(false)),
                _ => Err(WorkbenchError::Validation(format!(
                    "characteristic '{char_name}' expects boolean, got '{s}'"
                ))),
            }
        }
        (Some(Characteristic::Enum(_)), Value::String(s)) => {
            Ok(CharacteristicValue::Enum(s.clone()))
        }
        (Some(Characteristic::Enum(_)), Value::Number(n)) => {
            Ok(CharacteristicValue::Enum(n.to_string()))
        }
        (Some(Characteristic::Enum(_)), Value::Bool(b)) => {
            Ok(CharacteristicValue::Enum(b.to_string()))
        }
        (_, Value::Bool(b)) => Ok(CharacteristicValue::Bool(*b)),
        (_, Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(CharacteristicValue::Int(i))
            } else {
                let d = decimal_from_json(raw).map_err(|e| {
                    WorkbenchError::Validation(format!(
                        "invalid numeric value for '{char_name}': {e}"
                    ))
                })?;
                Ok(CharacteristicValue::Decimal(d))
            }
        }
        (_, Value::String(s)) => Ok(CharacteristicValue::Enum(s.clone())),
        (_, other) => Err(WorkbenchError::Validation(format!(
            "unsupported value for characteristic '{char_name}': {other}"
        ))),
    }
}

fn build_predicate_from_when_value(
    when_val: &Value,
    char_defs: &BTreeMap<String, Characteristic>,
) -> WorkbenchResult<Predicate> {
    if when_val.is_null() {
        return Ok(Predicate::Always);
    }
    if let Ok(native_pred) = serde_json::from_value::<Predicate>(when_val.clone()) {
        return Ok(native_pred);
    }
    let Some(map) = when_val.as_object() else {
        return Err(WorkbenchError::Validation(
            "rule condition ('when'/'then') must be an object mapping characteristic codes to values"
                .to_string(),
        ));
    };
    if map.is_empty() {
        return Ok(Predicate::Always);
    }
    let mut preds: Vec<Predicate> = Vec::with_capacity(map.len());
    for (char_code, raw_val) in map {
        let def = char_defs.get(char_code);
        if let Value::Array(arr) = raw_val {
            if arr.is_empty() {
                return Err(WorkbenchError::Validation(format!(
                    "condition value list for characteristic '{char_code}' must not be empty"
                )));
            }
            let mut vals = Vec::with_capacity(arr.len());
            for elem in arr {
                vals.push(parse_char_value_for_characteristic(def, elem, char_code)?);
            }
            if vals.len() == 1 {
                preds.push(Predicate::Equals {
                    characteristic: char_code.clone(),
                    value: vals.remove(0),
                });
            } else {
                preds.push(Predicate::In {
                    characteristic: char_code.clone(),
                    values: vals,
                });
            }
        } else {
            let val = parse_char_value_for_characteristic(def, raw_val, char_code)?;
            preds.push(Predicate::Equals {
                characteristic: char_code.clone(),
                value: val,
            });
        }
    }
    if preds.len() == 1 {
        Ok(preds.remove(0))
    } else {
        Ok(Predicate::And(preds))
    }
}

fn parse_quantity_expr_flex(
    val: Option<&Value>,
    default_val: Decimal,
    field_name: &str,
) -> WorkbenchResult<QuantityExpr> {
    match val {
        None | Some(Value::Null) => Ok(QuantityExpr::Fixed(default_val)),
        Some(v) => {
            if let Ok(native) = serde_json::from_value::<QuantityExpr>(v.clone()) {
                return Ok(native);
            }
            let d = decimal_from_json(v)
                .map_err(|e| WorkbenchError::Validation(format!("invalid {field_name}: {e}")))?;
            Ok(QuantityExpr::Fixed(d))
        }
    }
}

fn parse_characteristic_def_flex(entry: &Value) -> WorkbenchResult<CharacteristicDef> {
    if let Ok(native) = serde_json::from_value::<CharacteristicDef>(entry.clone()) {
        return Ok(native);
    }
    let obj = entry.as_object().ok_or_else(|| {
        WorkbenchError::Validation("each characteristic definition must be a JSON object".into())
    })?;
    let code_opt = obj
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name_opt = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = code_opt
        .or(name_opt)
        .ok_or_else(|| {
            WorkbenchError::Validation(
                "characteristic definition requires non-empty 'code' (or 'name')".into(),
            )
        })?
        .to_string();
    let label = obj
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(name_opt)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| name.clone());
    let unit = obj
        .get("unit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let required = obj
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let characteristic = if let Some(ch_val) = obj.get("characteristic") {
        serde_json::from_value::<Characteristic>(ch_val.clone()).map_err(|_| {
            WorkbenchError::Validation(format!(
                "invalid 'characteristic' domain definition for '{name}'"
            ))
        })?
    } else {
        let kind_str = obj
            .get("type")
            .or_else(|| obj.get("kind"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());
        if let Some(arr) = obj
            .get("options")
            .or_else(|| obj.get("values"))
            .or_else(|| obj.get("domain"))
            .and_then(Value::as_array)
            && !matches!(
                kind_str.as_deref(),
                Some("int_range" | "decimal_range" | "bool" | "boolean")
            )
        {
            let opts: Vec<String> = arr
                .iter()
                .filter_map(|v| match v {
                    Value::String(s) => {
                        let t = s.trim();
                        (!t.is_empty()).then(|| t.to_string())
                    }
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .collect();
            Characteristic::Enum(opts)
        } else if matches!(kind_str.as_deref(), Some("bool" | "boolean")) {
            Characteristic::Bool
        } else if matches!(
            kind_str.as_deref(),
            Some("decimal_range" | "decimal" | "float" | "number")
        ) {
            let min = decimal_from_json(obj.get("min").ok_or_else(|| {
                WorkbenchError::Validation(format!("characteristic '{name}' requires 'min'"))
            })?)
            .map_err(|e| WorkbenchError::Validation(format!("invalid min for '{name}': {e}")))?;
            let max = decimal_from_json(obj.get("max").ok_or_else(|| {
                WorkbenchError::Validation(format!("characteristic '{name}' requires 'max'"))
            })?)
            .map_err(|e| WorkbenchError::Validation(format!("invalid max for '{name}': {e}")))?;
            let step = match obj.get("step") {
                Some(v) if !v.is_null() => decimal_from_json(v).map_err(|e| {
                    WorkbenchError::Validation(format!("invalid step for '{name}': {e}"))
                })?,
                _ => Decimal::ZERO,
            };
            Characteristic::DecimalRange { min, max, step }
        } else if matches!(kind_str.as_deref(), Some("int_range" | "int" | "integer"))
            || (obj.contains_key("min") && obj.contains_key("max"))
        {
            let min_val = obj.get("min").ok_or_else(|| {
                WorkbenchError::Validation(format!("characteristic '{name}' requires 'min'"))
            })?;
            let max_val = obj.get("max").ok_or_else(|| {
                WorkbenchError::Validation(format!("characteristic '{name}' requires 'max'"))
            })?;
            let step_val = obj.get("step").filter(|v| !v.is_null());
            if let (Ok(min_i), Ok(max_i)) = (
                parse_i64_flex(min_val, "min"),
                parse_i64_flex(max_val, "max"),
            ) && step_val
                .map(|s| parse_i64_flex(s, "step").is_ok())
                .unwrap_or(true)
            {
                let step_i = match step_val {
                    Some(s) => parse_i64_flex(s, "step")?,
                    None => 1,
                };
                Characteristic::IntRange {
                    min: min_i,
                    max: max_i,
                    step: step_i,
                }
            } else {
                let min = decimal_from_json(min_val).map_err(|e| {
                    WorkbenchError::Validation(format!("invalid min for '{name}': {e}"))
                })?;
                let max = decimal_from_json(max_val).map_err(|e| {
                    WorkbenchError::Validation(format!("invalid max for '{name}': {e}"))
                })?;
                let step = match step_val {
                    Some(s) => decimal_from_json(s).map_err(|e| {
                        WorkbenchError::Validation(format!("invalid step for '{name}': {e}"))
                    })?,
                    None => Decimal::ZERO,
                };
                Characteristic::DecimalRange { min, max, step }
            }
        } else {
            return Err(WorkbenchError::Validation(format!(
                "characteristic '{name}' must define 'characteristic' or 'options'/'type'"
            )));
        }
    };

    let default = match obj.get("default") {
        None | Some(Value::Null) => None,
        Some(raw_def) => Some(parse_char_value_for_characteristic(
            Some(&characteristic),
            raw_def,
            &name,
        )?),
    };

    Ok(CharacteristicDef {
        name,
        label,
        unit,
        characteristic,
        required,
        default,
    })
}

/// Parses native [`DynamicProductFamily`] JSON as well as declarative authoring shorthand into a
/// validated [`DynamicProductFamily`].
fn parse_custom_family_payload(
    db: &TenantDb,
    company: &CompanyCode,
    payload: Value,
    forced_code: Option<&str>,
) -> WorkbenchResult<DynamicProductFamily> {
    let Some(obj) = payload.as_object() else {
        return Err(WorkbenchError::Validation(
            "custom family payload must be a JSON object".into(),
        ));
    };

    let has_authoring_shorthand = obj.contains_key("compatibility_rules")
        || obj.contains_key("cad_file_id")
        || obj.contains_key("variant_cad_files")
        || obj.contains_key("base_price")
        || obj.contains_key("plant_id");

    if !has_authoring_shorthand {
        let mut native_val = payload.clone();
        if let Some(m) = native_val.as_object_mut() {
            m.insert(
                "company".to_string(),
                Value::String(company.as_str().to_string()),
            );
            if let Some(code) = forced_code {
                if let Some(body_code) = m
                    .get("family_code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && !body_code.eq_ignore_ascii_case(code)
                {
                    return Err(WorkbenchError::Validation(format!(
                        "payload family_code '{body_code}' does not match path family code '{code}'"
                    )));
                }
                m.insert("family_code".to_string(), Value::String(code.to_string()));
            }
        }
        if let Ok(mut fam) = DynamicProductFamily::from_json_value(native_val) {
            if let Some(fid) = fam
                .metadata
                .get("cad_file_id")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                let verified = validate_tenant_cad_file(db, company, &fid, "cad_file_id")?;
                fam.metadata.insert("cad_file_id".to_string(), verified);
            }
            if let Some(raw_map) = fam.metadata.get("variant_cad_files_json").cloned()
                && !raw_map.trim().is_empty()
            {
                let parsed: BTreeMap<String, String> =
                    serde_json::from_str(&raw_map).map_err(|e| {
                        WorkbenchError::Validation(format!("invalid variant_cad_files_json: {e}"))
                    })?;
                let mut verified_map = BTreeMap::new();
                for (k, fid) in parsed {
                    let verified = validate_tenant_cad_file(
                        db,
                        company,
                        &fid,
                        &format!("variant_cad_files['{k}']"),
                    )?;
                    verified_map.insert(k, verified);
                }
                fam.metadata.insert(
                    "variant_cad_files_json".to_string(),
                    serde_json::to_string(&verified_map).map_err(|e| {
                        WorkbenchError::Internal(format!("serializing variant CAD map: {e}"))
                    })?,
                );
            }
            fam.validate()
                .map_err(|e| WorkbenchError::Validation(e.to_string()))?;
            return Ok(fam);
        }
    }

    let body_code = obj
        .get("family_code")
        .or_else(|| obj.get("code"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let family_code = match (forced_code, body_code) {
        (Some(fc), Some(bc)) => {
            if !bc.eq_ignore_ascii_case(fc) {
                return Err(WorkbenchError::Validation(format!(
                    "payload family_code '{bc}' does not match path family code '{fc}'"
                )));
            }
            fc.to_string()
        }
        (Some(fc), None) => fc.to_string(),
        (None, Some(bc)) => bc,
        (None, None) => {
            return Err(WorkbenchError::Validation(
                "custom family requires a non-empty 'family_code'".into(),
            ));
        }
    };

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| WorkbenchError::Validation("custom family requires a non-empty 'name'".into()))?
        .to_string();
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    let mut plants = list_all_master::<PlantRecord>(db, company)?;
    plants.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
    let plant = obj
        .get("plant")
        .or_else(|| obj.get("plant_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new("US-01"));

    let revision = obj
        .get("revision")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
        .unwrap_or_else(|| Revision::new("A"));

    let active = obj.get("active").and_then(Value::as_bool).unwrap_or(true);

    let raw_chars = obj
        .get("characteristics")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            WorkbenchError::Validation("custom family requires a 'characteristics' array".into())
        })?;
    let mut characteristics: Vec<CharacteristicDef> = Vec::with_capacity(raw_chars.len());
    let mut char_defs: BTreeMap<String, Characteristic> = BTreeMap::new();
    for ch_val in raw_chars {
        let def = parse_characteristic_def_flex(ch_val)?;
        char_defs.insert(def.name.clone(), def.characteristic.clone());
        characteristics.push(def);
    }

    let default_ccy = default_company_currency(db, company);
    let mut pricing: PricingSchedule = if let Some(p_val) = obj.get("pricing")
        && !p_val.is_null()
    {
        if let Ok(native_p) = serde_json::from_value::<PricingSchedule>(p_val.clone()) {
            native_p
        } else {
            let p_obj = p_val
                .as_object()
                .ok_or_else(|| WorkbenchError::Validation("'pricing' must be a JSON object".into()))?;
            let ccy = match p_obj
                .get("currency")
                .or_else(|| obj.get("currency"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(s) => Currency::from_str(s)?,
                None => default_ccy,
            };
            let base_price = match p_obj.get("base_price").or_else(|| obj.get("base_price")) {
                Some(v) if !v.is_null() => decimal_from_json(v).map_err(|e| {
                    WorkbenchError::Validation(format!("invalid pricing.base_price: {e}"))
                })?,
                _ => Decimal::ZERO,
            };
            let rules = match p_obj.get("rules") {
                Some(v) if !v.is_null() => {
                    serde_json::from_value::<Vec<PricingRule>>(v.clone()).map_err(|e| {
                        WorkbenchError::Validation(format!("invalid pricing.rules: {e}"))
                    })?
                }
                _ => Vec::new(),
            };
            PricingSchedule {
                currency: ccy,
                base_price,
                rules,
            }
        }
    } else {
        let ccy = match obj
            .get("currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => Currency::from_str(s)?,
            None => default_ccy,
        };
        let base_price = match obj.get("base_price") {
            Some(v) if !v.is_null() => decimal_from_json(v)
                .map_err(|e| WorkbenchError::Validation(format!("invalid base_price: {e}")))?,
            _ => Decimal::ZERO,
        };
        PricingSchedule {
            currency: ccy,
            base_price,
            rules: Vec::new(),
        }
    };

    let mut rules: Vec<ConstraintRule> = match obj.get("rules") {
        Some(v) if !v.is_null() => serde_json::from_value::<Vec<ConstraintRule>>(v.clone())
            .map_err(|e| WorkbenchError::Validation(format!("invalid rules: {e}")))?,
        _ => Vec::new(),
    };
    let mut lead_time_rules: Vec<CustomLeadTimeRule> = Vec::new();
    if let Some(compat_val) = obj.get("compatibility_rules")
        && !compat_val.is_null()
    {
        let compat_list: Vec<AuthoringCompatibilityRule> =
            serde_json::from_value(compat_val.clone()).map_err(|e| {
                WorkbenchError::Validation(format!("invalid compatibility_rules: {e}"))
            })?;
        for (idx, r) in compat_list.into_iter().enumerate() {
            let rule_id = normalize_opt_text(r.id).unwrap_or_else(|| format!("CR-{:02}", idx + 1));
            let kind = r.kind.trim().to_ascii_lowercase();
            match kind.as_str() {
                "forbid" | "exclude" | "excludes" => {
                    let when_pred = build_predicate_from_when_value(&r.when, &char_defs)?;
                    let excludes_pred = match r.then.as_ref() {
                        Some(v) if !v.is_null() => build_predicate_from_when_value(v, &char_defs)?,
                        _ => {
                            return Err(WorkbenchError::Validation(format!(
                                "forbid rule '{rule_id}' requires a non-empty 'then' object"
                            )));
                        }
                    };
                    let explanation = normalize_opt_text(r.message).unwrap_or_else(|| {
                        format!(
                            "Rule {rule_id}: this combination of configuration options is not allowed."
                        )
                    });
                    rules.push(ConstraintRule::Excludes {
                        id: rule_id,
                        when: when_pred,
                        excludes: excludes_pred,
                        explanation,
                    });
                }
                "require" | "requires" => {
                    let when_pred = build_predicate_from_when_value(&r.when, &char_defs)?;
                    let then_obj = r
                        .then
                        .as_ref()
                        .and_then(Value::as_object)
                        .filter(|m| !m.is_empty())
                        .ok_or_else(|| {
                            WorkbenchError::Validation(format!(
                                "require rule '{rule_id}' requires a non-empty 'then' object"
                            ))
                        })?;
                    let explanation = normalize_opt_text(r.message).unwrap_or_else(|| {
                        format!(
                            "Rule {rule_id}: selected options require a compatible dependent option."
                        )
                    });
                    let multi = then_obj.len() > 1;
                    for (k_idx, (target_char, target_raw)) in then_obj.iter().enumerate() {
                        let def = char_defs.get(target_char);
                        let allowed_values: Vec<CharacteristicValue> = match target_raw {
                            Value::Array(arr) => {
                                if arr.is_empty() {
                                    return Err(WorkbenchError::Validation(format!(
                                        "require rule '{rule_id}' target '{target_char}' must not be empty"
                                    )));
                                }
                                let mut vals = Vec::with_capacity(arr.len());
                                for elem in arr {
                                    vals.push(parse_char_value_for_characteristic(
                                        def,
                                        elem,
                                        target_char,
                                    )?);
                                }
                                vals
                            }
                            other => vec![parse_char_value_for_characteristic(
                                def,
                                other,
                                target_char,
                            )?],
                        };
                        let sub_id = if multi {
                            format!("{rule_id}-{}", k_idx + 1)
                        } else {
                            rule_id.clone()
                        };
                        rules.push(ConstraintRule::Requires {
                            id: sub_id,
                            when: when_pred.clone(),
                            characteristic: target_char.clone(),
                            allowed_values,
                            explanation: explanation.clone(),
                        });
                    }
                }
                "price_delta" | "price_adder" | "surcharge" => {
                    let cond_pred = build_predicate_from_when_value(&r.when, &char_defs)?;
                    let delta_amount = r.delta_amount.ok_or_else(|| {
                        WorkbenchError::Validation(format!(
                            "price_delta rule '{rule_id}' requires 'delta_amount'"
                        ))
                    })?;
                    let description = normalize_opt_text(r.message)
                        .unwrap_or_else(|| format!("Option price adjustment ({rule_id})"));
                    pricing.rules.push(PricingRule::OptionAdder {
                        id: rule_id,
                        description,
                        condition: cond_pred,
                        amount: delta_amount,
                    });
                }
                "lead_time_delta_days" | "lead_time_delta" => {
                    let cond_pred = build_predicate_from_when_value(&r.when, &char_defs)?;
                    let delta_days = r.delta_days.ok_or_else(|| {
                        WorkbenchError::Validation(format!(
                            "lead_time_delta_days rule '{rule_id}' requires 'delta_days'"
                        ))
                    })?;
                    let message = normalize_opt_text(r.message)
                        .unwrap_or_else(|| format!("Lead time adjustment ({delta_days:+} days)"));
                    lead_time_rules.push(CustomLeadTimeRule {
                        id: rule_id,
                        condition: cond_pred,
                        delta_days,
                        message,
                    });
                }
                other => {
                    return Err(WorkbenchError::Validation(format!(
                        "unsupported compatibility_rule kind '{other}'; expected 'forbid', 'require', 'price_delta', or 'lead_time_delta_days'"
                    )));
                }
            }
        }
    }

    let items = list_all_master::<ItemRecord>(db, company)?;
    let items_by_id: BTreeMap<String, &ItemRecord> = items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i))
        .collect();
    let items_by_sku: BTreeMap<String, &ItemRecord> = items
        .iter()
        .filter(|i| !i.sku.trim().is_empty())
        .map(|i| (i.sku.to_ascii_uppercase(), i))
        .collect();

    let mut super_bom: Vec<SuperBomItem> = Vec::new();
    if let Some(raw_bom) = obj.get("super_bom").and_then(Value::as_array) {
        for (idx, entry) in raw_bom.iter().enumerate() {
            if let Ok(native_item) = serde_json::from_value::<SuperBomItem>(entry.clone()) {
                super_bom.push(native_item);
                continue;
            }
            let b_obj = entry.as_object().ok_or_else(|| {
                WorkbenchError::Validation(format!("super_bom[{idx}] must be a JSON object"))
            })?;
            let part_str = b_obj
                .get("part_id")
                .or_else(|| b_obj.get("item_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    WorkbenchError::Validation(format!(
                        "super_bom[{idx}] requires non-empty 'part_id'"
                    ))
                })?;
            let item_opt = items_by_id
                .get(part_str)
                .or_else(|| items_by_sku.get(&part_str.to_ascii_uppercase()))
                .copied();
            let item_no = b_obj
                .get("item_no")
                .and_then(Value::as_u64)
                .map(|n| n as u32)
                .unwrap_or(((idx + 1) as u32) * 10);
            let description = b_obj
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| item_opt.map(|i| i.name.clone()))
                .unwrap_or_else(|| part_str.to_string());
            let category = b_obj
                .get("category")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Component")
                .to_string();
            let unit = match b_obj
                .get("unit")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(u) => Unit::from_str(u)?,
                None => item_opt.map(|i| i.base_unit).unwrap_or(Unit::Ea),
            };
            let selection = if let Some(w) = b_obj.get("when") {
                build_predicate_from_when_value(w, &char_defs)?
            } else if let Some(s) = b_obj.get("selection") {
                build_predicate_from_when_value(s, &char_defs)?
            } else {
                Predicate::Always
            };
            let quantity = parse_quantity_expr_flex(
                b_obj
                    .get("quantity")
                    .or_else(|| b_obj.get("qty_per"))
                    .or_else(|| b_obj.get("qty")),
                Decimal::ONE,
                &format!("super_bom[{idx}].qty_per"),
            )?;
            let unit_cost = match b_obj.get("unit_cost") {
                Some(v) if !v.is_null() => {
                    if let Ok(m) = serde_json::from_value::<Money>(v.clone()) {
                        Money::new(m.amount, pricing.currency)
                    } else {
                        let d = decimal_from_json(v).map_err(|e| {
                            WorkbenchError::Validation(format!(
                                "invalid super_bom[{idx}].unit_cost: {e}"
                            ))
                        })?;
                        Money::new(d, pricing.currency)
                    }
                }
                _ => Money::new(
                    item_opt
                        .map(|i| i.standard_unit_cost_6dp)
                        .unwrap_or(Decimal::ZERO),
                    pricing.currency,
                ),
            };
            let lead_time_days = b_obj
                .get("lead_time_days")
                .and_then(Value::as_u64)
                .map(|d| d as u32)
                .unwrap_or_else(|| resolve_item_lead_time_days(item_opt, Some(&plant), 0));
            let solid_name = b_obj
                .get("solid_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            super_bom.push(SuperBomItem {
                item_no,
                part_id: PartId::new(part_str),
                description,
                category,
                unit,
                selection,
                quantity,
                unit_cost,
                lead_time_days,
                solid_name,
            });
        }
    }

    let mut super_routing: Vec<SuperRoutingOp> = Vec::new();
    if let Some(raw_rt) = obj.get("super_routing").and_then(Value::as_array) {
        for (idx, entry) in raw_rt.iter().enumerate() {
            if let Ok(native_op) = serde_json::from_value::<SuperRoutingOp>(entry.clone()) {
                super_routing.push(native_op);
                continue;
            }
            let r_obj = entry.as_object().ok_or_else(|| {
                WorkbenchError::Validation(format!("super_routing[{idx}] must be a JSON object"))
            })?;
            let seq = r_obj
                .get("op_seq")
                .or_else(|| r_obj.get("seq"))
                .and_then(Value::as_u64)
                .map(|n| n as u32)
                .unwrap_or(((idx + 1) as u32) * 10);
            let wc_str = r_obj
                .get("work_center_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    WorkbenchError::Validation(format!(
                        "super_routing[{idx}] requires non-empty 'work_center_id'"
                    ))
                })?;
            let description = r_obj
                .get("operation_name")
                .or_else(|| r_obj.get("description"))
                .or_else(|| r_obj.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("Operation {seq}"));
            let selection = if let Some(w) = r_obj.get("when") {
                build_predicate_from_when_value(w, &char_defs)?
            } else if let Some(s) = r_obj.get("selection") {
                build_predicate_from_when_value(s, &char_defs)?
            } else {
                Predicate::Always
            };
            let setup_minutes = parse_quantity_expr_flex(
                r_obj.get("setup_minutes").or_else(|| r_obj.get("setup_min")),
                Decimal::ZERO,
                &format!("super_routing[{idx}].setup_min"),
            )?;
            let run_minutes = parse_quantity_expr_flex(
                r_obj
                    .get("run_minutes")
                    .or_else(|| r_obj.get("run_min_per_unit"))
                    .or_else(|| r_obj.get("run_min")),
                Decimal::ZERO,
                &format!("super_routing[{idx}].run_min_per_unit"),
            )?;
            let queue_minutes = match r_obj
                .get("queue_minutes")
                .or_else(|| r_obj.get("queue_min"))
            {
                Some(v) if !v.is_null() => decimal_from_json(v).map_err(|e| {
                    WorkbenchError::Validation(format!(
                        "invalid super_routing[{idx}].queue_minutes: {e}"
                    ))
                })?,
                _ => Decimal::ZERO,
            };
            let linked_plate_or_guide = r_obj
                .get("linked_plate_or_guide")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            super_routing.push(SuperRoutingOp {
                seq,
                work_center_id: WorkCenterId::new(wc_str),
                description,
                selection,
                setup_minutes,
                run_minutes,
                queue_minutes,
                linked_plate_or_guide,
            });
        }
    }

    let mut work_centers: BTreeMap<WorkCenterId, WorkCenter> = match obj.get("work_centers") {
        Some(v) if !v.is_null() => serde_json::from_value(v.clone())
            .map_err(|e| WorkbenchError::Validation(format!("invalid work_centers: {e}")))?,
        _ => BTreeMap::new(),
    };
    if !super_routing.is_empty() {
        let master_wcs = list_all_master::<WorkCenterRecord>(db, company)?;
        let cal = BusinessCalendar::standard_mon_fri(format!("{}-STD", plant.as_str()));
        for op in &super_routing {
            if work_centers.contains_key(&op.work_center_id) {
                continue;
            }
            let wc_id_str = op.work_center_id.as_str();
            let master_match = master_wcs.iter().find(|wc| {
                wc.id.eq_ignore_ascii_case(wc_id_str) || wc.code.eq_ignore_ascii_case(wc_id_str)
            });
            let wc = match master_match {
                Some(rec) => WorkCenter::new(
                    op.work_center_id.clone(),
                    rec.plant_id.clone(),
                    rec.name.clone(),
                    infer_wc_kind(&rec.name),
                    rec.daily_capacity_minutes.max(1),
                    rec.labor_rate_per_hr,
                    rec.machine_overhead_rate_per_hr,
                    cal.clone(),
                )
                .with_currency(pricing.currency),
                None => WorkCenter::new(
                    op.work_center_id.clone(),
                    plant.clone(),
                    wc_id_str.to_string(),
                    infer_wc_kind(wc_id_str),
                    480,
                    Decimal::from(85),
                    Decimal::from(60),
                    cal.clone(),
                )
                .with_currency(pricing.currency),
            };
            work_centers.insert(op.work_center_id.clone(), wc);
        }
    }

    let geometry: Option<DynamicGeometrySpec> = match obj.get("geometry") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|e| WorkbenchError::Validation(format!("invalid geometry: {e}")))?,
        ),
    };

    let mut metadata: BTreeMap<String, String> = match obj.get("metadata") {
        Some(v) if !v.is_null() => serde_json::from_value(v.clone())
            .map_err(|e| WorkbenchError::Validation(format!("invalid metadata: {e}")))?,
        _ => BTreeMap::new(),
    };
    if !lead_time_rules.is_empty() {
        metadata.insert(
            "lead_time_rules_json".to_string(),
            serde_json::to_string(&lead_time_rules).map_err(|e| {
                WorkbenchError::Internal(format!("serializing lead time rules: {e}"))
            })?,
        );
    }

    if let Some(cad_val) = obj.get("cad_file_id") {
        if cad_val.is_null() {
            metadata.remove("cad_file_id");
        } else if let Some(s) = cad_val.as_str() {
            if s.trim().is_empty() {
                metadata.remove("cad_file_id");
            } else {
                let verified = validate_tenant_cad_file(db, company, s, "cad_file_id")?;
                metadata.insert("cad_file_id".to_string(), verified);
            }
        } else {
            return Err(WorkbenchError::Validation(
                "cad_file_id must be a string".into(),
            ));
        }
    } else if let Some(existing_fid) = metadata
        .get("cad_file_id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let verified = validate_tenant_cad_file(db, company, &existing_fid, "cad_file_id")?;
        metadata.insert("cad_file_id".to_string(), verified);
    }

    if let Some(var_val) = obj.get("variant_cad_files") {
        if var_val.is_null() {
            metadata.remove("variant_cad_files_json");
        } else {
            let raw_map: BTreeMap<String, String> =
                serde_json::from_value(var_val.clone()).map_err(|e| {
                    WorkbenchError::Validation(format!(
                        "variant_cad_files must be a string-to-file_id map: {e}"
                    ))
                })?;
            let mut verified_map = BTreeMap::new();
            for (k, fid) in raw_map {
                let verified = validate_tenant_cad_file(
                    db,
                    company,
                    &fid,
                    &format!("variant_cad_files['{k}']"),
                )?;
                verified_map.insert(k, verified);
            }
            if verified_map.is_empty() {
                metadata.remove("variant_cad_files_json");
            } else {
                metadata.insert(
                    "variant_cad_files_json".to_string(),
                    serde_json::to_string(&verified_map).map_err(|e| {
                        WorkbenchError::Internal(format!("serializing variant CAD map: {e}"))
                    })?,
                );
            }
        }
    } else if let Some(raw_map) = metadata.get("variant_cad_files_json").cloned()
        && !raw_map.trim().is_empty()
    {
        let parsed: BTreeMap<String, String> = serde_json::from_str(&raw_map).map_err(|e| {
            WorkbenchError::Validation(format!("invalid metadata.variant_cad_files_json: {e}"))
        })?;
        let mut verified_map = BTreeMap::new();
        for (k, fid) in parsed {
            let verified = validate_tenant_cad_file(
                db,
                company,
                &fid,
                &format!("variant_cad_files['{k}']"),
            )?;
            verified_map.insert(k, verified);
        }
        metadata.insert(
            "variant_cad_files_json".to_string(),
            serde_json::to_string(&verified_map).map_err(|e| {
                WorkbenchError::Internal(format!("serializing variant CAD map: {e}"))
            })?,
        );
    }

    let family = DynamicProductFamily {
        company: company.clone(),
        family_code,
        name,
        description,
        plant,
        revision,
        active,
        characteristics,
        rules,
        super_bom,
        super_routing,
        work_centers,
        pricing,
        geometry,
        metadata,
    };

    family
        .validate()
        .map_err(|e| WorkbenchError::Validation(e.to_string()))?;
    Ok(family)
}

/// Lists all tenant-defined custom product families persisted in `db`.
pub fn list_custom_families(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    company_opt: Option<&str>,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, company_opt)?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let custom_families = load_custom_families_for_company(db, &company)?;
    let mut custom_catalog = DynamicFamilyCatalog::empty();
    for fam in &custom_families {
        let _ = custom_catalog.register_dynamic(fam.clone());
    }
    let summaries: Vec<FamilySummary> = custom_catalog.list_families();

    Ok(json!({
        "company": company.as_str(),
        "count": custom_families.len(),
        "families": custom_families,
        "summaries": summaries,
    }))
}

/// Validates and persists a new custom product family in the tenant event store.
pub fn create_custom_family(
    db: &TenantDb,
    tenant: &str,
    caller: &WorkbenchCaller<'_>,
    payload: Value,
) -> WorkbenchResult<CustomFamilyMutationOutcome> {
    ensure_human_actor(caller, "create custom product families")?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_company_code(db, caller.actor, req_co.as_deref())?;
    check_any_permission(caller.actor, PERMS_CUSTOM_FAMILY_WRITE, &company, None)?;

    let family = parse_custom_family_payload(db, &company, payload, None)?;

    let mut catalog = DynamicFamilyCatalog::empty();
    catalog
        .register_dynamic(family.clone())
        .map_err(|e| WorkbenchError::Validation(e.to_string()))?;
    let summary = catalog.list_families().into_iter().next();

    let ev = EventEnvelope::new(
        company.clone(),
        Some(family.plant.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "cpq_family",
        &family.family_code,
        "cpq.family_upserted",
        family
            .to_json_value()
            .map_err(|e| WorkbenchError::Validation(e.to_string()))?,
    );
    db.append(&[ev])?;

    let (cad_file_id, cad_model_url, variant_cad_files) =
        extract_family_cad_metadata(&family, tenant);

    Ok(CustomFamilyMutationOutcome {
        payload: json!({
            "company": company.as_str(),
            "family": &family,
            "summary": summary,
            "cad_file_id": cad_file_id,
            "cad_model_url": cad_model_url,
            "variant_cad_files": variant_cad_files,
        }),
        events: vec![json!({
            "kind": "cpq.family_upserted",
            "company": company.as_str(),
            "family_code": &family.family_code,
            "name": &family.name,
            "actor": &caller.actor.id,
        })],
    })
}

/// Fetches a single persisted custom product family by `family_code`.
pub fn get_custom_family(
    db: &TenantDb,
    tenant: &str,
    caller: &WorkbenchCaller<'_>,
    code: &str,
    company_opt: Option<&str>,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, company_opt)?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let trimmed = code.trim();
    let custom_families = load_custom_families_for_company(db, &company)?;
    let family = custom_families
        .into_iter()
        .find(|f| f.family_code.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!("custom product family '{trimmed}' not found"))
        })?;

    let mut catalog = DynamicFamilyCatalog::empty();
    let _ = catalog.register_dynamic(family.clone());
    let summary = catalog.list_families().into_iter().next();
    let (cad_file_id, cad_model_url, variant_cad_files) =
        extract_family_cad_metadata(&family, tenant);

    Ok(json!({
        "company": company.as_str(),
        "family": &family,
        "summary": summary,
        "cad_file_id": cad_file_id,
        "cad_model_url": cad_model_url,
        "variant_cad_files": variant_cad_files,
    }))
}

/// Updates an existing custom product family in place.
pub fn update_custom_family(
    db: &TenantDb,
    tenant: &str,
    caller: &WorkbenchCaller<'_>,
    code: &str,
    payload: Value,
) -> WorkbenchResult<CustomFamilyMutationOutcome> {
    ensure_human_actor(caller, "update custom product families")?;
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_company_code(db, caller.actor, req_co.as_deref())?;
    check_any_permission(caller.actor, PERMS_CUSTOM_FAMILY_WRITE, &company, None)?;

    let trimmed = code.trim();
    let existing = load_custom_families_for_company(db, &company)?
        .into_iter()
        .find(|f| f.family_code.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!("custom product family '{trimmed}' not found"))
        })?;

    let family = parse_custom_family_payload(db, &company, payload, Some(&existing.family_code))?;

    let mut catalog = DynamicFamilyCatalog::empty();
    catalog
        .register_dynamic(family.clone())
        .map_err(|e| WorkbenchError::Validation(e.to_string()))?;
    let summary = catalog.list_families().into_iter().next();

    let ev = EventEnvelope::new(
        company.clone(),
        Some(family.plant.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "cpq_family",
        &family.family_code,
        "cpq.family_upserted",
        family
            .to_json_value()
            .map_err(|e| WorkbenchError::Validation(e.to_string()))?,
    );
    db.append(&[ev])?;

    let (cad_file_id, cad_model_url, variant_cad_files) =
        extract_family_cad_metadata(&family, tenant);

    Ok(CustomFamilyMutationOutcome {
        payload: json!({
            "company": company.as_str(),
            "family": &family,
            "summary": summary,
            "cad_file_id": cad_file_id,
            "cad_model_url": cad_model_url,
            "variant_cad_files": variant_cad_files,
        }),
        events: vec![json!({
            "kind": "cpq.family_upserted",
            "company": company.as_str(),
            "family_code": &family.family_code,
            "name": &family.name,
            "actor": &caller.actor.id,
        })],
    })
}

/// Marks a tenant-defined custom product family as deleted in the tenant event store.
pub fn delete_custom_family(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    code: &str,
    company_opt: Option<&str>,
) -> WorkbenchResult<CustomFamilyMutationOutcome> {
    ensure_human_actor(caller, "delete custom product families")?;
    let company = resolve_company_code(db, caller.actor, company_opt)?;
    check_any_permission(caller.actor, PERMS_CUSTOM_FAMILY_WRITE, &company, None)?;

    let trimmed = code.trim();
    let existing = load_custom_families_for_company(db, &company)?
        .into_iter()
        .find(|f| f.family_code.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!("custom product family '{trimmed}' not found"))
        })?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(existing.plant.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "cpq_family",
        &existing.family_code,
        "cpq.family_deleted",
        json!({
            "company": company.as_str(),
            "family_code": &existing.family_code,
            "deleted_by": &caller.actor.id,
        }),
    );
    db.append(&[ev])?;

    Ok(CustomFamilyMutationOutcome {
        payload: json!({
            "company": company.as_str(),
            "family_code": &existing.family_code,
            "deleted": true,
        }),
        events: vec![json!({
            "kind": "cpq.family_deleted",
            "company": company.as_str(),
            "family_code": &existing.family_code,
            "actor": &caller.actor.id,
        })],
    })
}

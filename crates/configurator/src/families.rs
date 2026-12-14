//! Built-in configurable product family registry and JSON selection parsers.

use std::collections::BTreeMap;
use std::str::FromStr;

use bomcad_erp_core::{Currency, ErpError, ErpResult};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    Characteristic, CharacteristicDef, CharacteristicValue, ConfigurationInput, ConstraintRule,
    ParametricGeometryBuilder, ProductModel, soda_dispenser_family, soda_dispenser_model,
    volttrack_family, volttrack_model,
};

/// Parses a JSON number or numeric string into a [`Decimal`].
pub fn decimal_from_json(val: &serde_json::Value) -> Result<Decimal, String> {
    match val {
        serde_json::Value::Number(n) => {
            Decimal::from_str(&n.to_string()).map_err(|e| format!("invalid decimal number: {e}"))
        }
        serde_json::Value::String(s) => {
            Decimal::from_str(s.trim()).map_err(|e| format!("invalid decimal string '{s}': {e}"))
        }
        other => Err(format!("expected number or numeric string, got {other}")),
    }
}

/// Serde deserializer accepting either JSON numbers or numeric strings for [`Decimal`].
pub fn deserialize_decimal_flex<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    decimal_from_json(&val).map_err(serde::de::Error::custom)
}

/// Serde deserializer accepting optional JSON numbers, numeric strings, or `null` for [`Decimal`].
pub fn deserialize_opt_decimal_flex<'de, D>(deserializer: D) -> Result<Option<Decimal>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
    match opt {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(v) => decimal_from_json(&v)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

/// Summary descriptor for an active configurable product family.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfiguratorFamilyInfo {
    pub family_id: String,
    pub name: String,
    pub description: String,
    pub revision: String,
    pub plant: String,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub base_price: Decimal,
    pub characteristics: Vec<CharacteristicDef>,
    pub rules: Vec<ConstraintRule>,
    pub super_bom_items: usize,
    pub super_routing_ops: usize,
}

fn model_to_family_info(m: ProductModel) -> ConfiguratorFamilyInfo {
    ConfiguratorFamilyInfo {
        family_id: m.family_code,
        name: m.name,
        description: m.description,
        revision: m.revision.to_string(),
        plant: m.plant.to_string(),
        currency: m.pricing.currency,
        base_price: m.pricing.base_price,
        characteristics: m.characteristics,
        rules: m.rules,
        super_bom_items: m.super_bom.len(),
        super_routing_ops: m.super_routing.len(),
    }
}

/// Lists the built-in configurable product families (`VT-MCR`, `HSM-CFG`).
pub fn list_configurator_families() -> Vec<ConfiguratorFamilyInfo> {
    [volttrack_model(), soda_dispenser_model()]
        .into_iter()
        .map(model_to_family_info)
        .collect()
}

/// Lists built-in configurable product families scoped to a tenant's slug, company name, and
/// item catalog so unrelated tenants receive only matching sample families unless
/// `include_samples` is true.
pub fn list_scoped_configurator_families(
    tenant_slug: &str,
    company_name: Option<&str>,
    item_codes: &[String],
    include_samples: bool,
) -> Vec<ConfiguratorFamilyInfo> {
    if include_samples {
        return list_configurator_families();
    }
    let slug_low = tenant_slug.trim().to_ascii_lowercase();
    let company_low = company_name
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let matches_volttrack = slug_low.contains("volttrack")
        || slug_low.starts_with("vt-")
        || slug_low.contains("-vt-")
        || slug_low.contains("cable-reel")
        || slug_low.contains("cablereel")
        || company_low.contains("volttrack")
        || item_codes
            .iter()
            .any(|c| c.trim().to_ascii_uppercase().starts_with("VT-"));
    let matches_soda = slug_low.contains("soda")
        || slug_low.contains("hsm")
        || slug_low.contains("beverage")
        || company_low.contains("soda")
        || company_low.contains("beverage")
        || item_codes
            .iter()
            .any(|c| c.trim().to_ascii_uppercase().starts_with("HSM-"));

    let mut out = Vec::new();
    if matches_volttrack {
        out.push(model_to_family_info(volttrack_model()));
    }
    if matches_soda {
        out.push(model_to_family_info(soda_dispenser_model()));
    }
    out
}

/// Resolves a built-in product family code or alias to its model and 3D geometry builder.
pub fn resolve_family(
    family_id: &str,
) -> ErpResult<(ProductModel, Box<dyn ParametricGeometryBuilder>)> {
    match family_id.trim().to_ascii_uppercase().as_str() {
        "VT-MCR" | "VOLTTRACK" => {
            let (m, b) = volttrack_family();
            Ok((m, Box::new(b)))
        }
        "HSM-CFG" | "SODA" | "SODA-DISPENSER" => {
            let (m, b) = soda_dispenser_family();
            Ok((m, Box::new(b)))
        }
        other => Err(ErpError::NotFound(format!(
            "unknown product family '{other}'; available families: VT-MCR, HSM-CFG"
        ))),
    }
}

/// Converts a JSON `selections` map into a typed [`ConfigurationInput`] guided by `model`.
pub fn parse_configuration_selections(
    model: &ProductModel,
    selections: &BTreeMap<String, serde_json::Value>,
) -> ErpResult<ConfigurationInput> {
    let mut input = ConfigurationInput::new();
    for (key, raw) in selections {
        if let Ok(tagged) = serde_json::from_value::<CharacteristicValue>(raw.clone()) {
            input.set(key.clone(), tagged);
            continue;
        }
        let def = model.characteristic(key);
        let parsed = match (def.map(|d| &d.characteristic), raw) {
            (Some(Characteristic::IntRange { .. }), serde_json::Value::Number(n)) => {
                let i = n
                    .as_i64()
                    .or_else(|| n.as_f64().map(|f| f.round() as i64))
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "characteristic '{key}' expects integer, got {n}"
                        ))
                    })?;
                CharacteristicValue::Int(i)
            }
            (Some(Characteristic::IntRange { .. }), serde_json::Value::String(s)) => {
                let i = s.trim().parse::<i64>().map_err(|_| {
                    ErpError::Validation(format!(
                        "characteristic '{key}' expects integer, got '{s}'"
                    ))
                })?;
                CharacteristicValue::Int(i)
            }
            (Some(Characteristic::DecimalRange { .. }), serde_json::Value::Number(n)) => {
                let d = Decimal::from_str(&n.to_string()).map_err(|_| {
                    ErpError::Validation(format!(
                        "characteristic '{key}' expects decimal, got {n}"
                    ))
                })?;
                CharacteristicValue::Decimal(d)
            }
            (Some(Characteristic::DecimalRange { .. }), serde_json::Value::String(s)) => {
                let d = Decimal::from_str(s.trim()).map_err(|_| {
                    ErpError::Validation(format!(
                        "characteristic '{key}' expects decimal, got '{s}'"
                    ))
                })?;
                CharacteristicValue::Decimal(d)
            }
            (Some(Characteristic::Bool), serde_json::Value::Bool(b)) => {
                CharacteristicValue::Bool(*b)
            }
            (Some(Characteristic::Bool), serde_json::Value::String(s)) => {
                match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => CharacteristicValue::Bool(true),
                    "false" | "0" | "no" => CharacteristicValue::Bool(false),
                    _ => {
                        return Err(ErpError::Validation(format!(
                            "characteristic '{key}' expects boolean, got '{s}'"
                        )));
                    }
                }
            }
            (Some(Characteristic::Enum(_)), serde_json::Value::String(s)) => {
                CharacteristicValue::Enum(s.clone())
            }
            (_, serde_json::Value::Bool(b)) => CharacteristicValue::Bool(*b),
            (_, serde_json::Value::Number(n)) => {
                if let Some(i) = n.as_i64() {
                    CharacteristicValue::Int(i)
                } else {
                    let d = Decimal::from_str(&n.to_string()).map_err(|_| {
                        ErpError::Validation(format!("invalid numeric value for '{key}': {n}"))
                    })?;
                    CharacteristicValue::Decimal(d)
                }
            }
            (_, serde_json::Value::String(s)) => CharacteristicValue::Enum(s.clone()),
            (_, other) => {
                return Err(ErpError::Validation(format!(
                    "unsupported selection value for '{key}': {other}"
                )));
            }
        };
        input.set(key.clone(), parsed);
    }
    Ok(input)
}

//! The part of JSON Schema 2020-12 that tool schemas use, checked strictly.
//!
//! A schema may use only the keywords in [`KEYWORDS`]; a tool whose schema uses another is
//! refused when the server is made, so nothing a schema says is silently skipped. Values are
//! never coerced: `"3"` is not a number and `1.5` is not an integer.

use serde_json::{Map, Value};

/// Every keyword a tool schema may use.
pub const KEYWORDS: [&str; 19] = [
    "$schema",
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "minItems",
    "maxItems",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "minLength",
    "maxLength",
    "enum",
    "const",
    "description",
    "title",
    "default",
];

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";
const TYPES: [&str; 7] = ["object", "array", "string", "number", "integer", "boolean", "null"];

/// Refuses a schema that uses a keyword or a form this checker does not apply, and writes
/// `"additionalProperties": false` into every object schema that leaves it out, so what
/// `tools/list` shows is what the server enforces.
pub(crate) fn prepare(schema: &mut Value, at: &str) -> Result<(), String> {
    let Some(object) = schema.as_object_mut() else {
        return Err(format!("{at} is not a schema object"));
    };
    for key in object.keys() {
        if !KEYWORDS.contains(&key.as_str()) {
            return Err(format!("{at} uses `{key}`, which the argument checker does not apply"));
        }
    }
    if let Some(dialect) = object.get("$schema")
        && dialect.as_str().map(|d| d.trim_end_matches('#')) != Some(DIALECT) {
            return Err(format!("{at} names the dialect {dialect}; only JSON Schema 2020-12 is applied"));
        }
    let types = declared_types(object.get("type")).map_err(|e| format!("{at}: {e}"))?;
    for key in ["minItems", "maxItems", "minLength", "maxLength"] {
        if let Some(v) = object.get(key)
            && v.as_u64().is_none() {
                return Err(format!("{at}: `{key}` must be a whole number"));
            }
    }
    for key in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
        if let Some(v) = object.get(key)
            && !v.is_number() {
                return Err(format!("{at}: `{key}` must be a number"));
            }
    }
    if let Some(list) = object.get("enum")
        && !list.as_array().is_some_and(|l| !l.is_empty()) {
            return Err(format!("{at}: `enum` must be a non-empty array"));
        }
    if let Some(required) = object.get("required")
        && !required.as_array().is_some_and(|r| r.iter().all(Value::is_string)) {
            return Err(format!("{at}: `required` must be an array of names"));
        }
    let is_object = types.as_ref().is_some_and(|t| t.contains(&"object")) || object.contains_key("properties");
    if is_object {
        object.entry("additionalProperties").or_insert(Value::Bool(false));
    }
    if let Some(properties) = object.get_mut("properties") {
        let Some(properties) = properties.as_object_mut() else {
            return Err(format!("{at}: `properties` must be an object"));
        };
        for (name, property) in properties.iter_mut() {
            prepare(property, &format!("{at}.{name}"))?;
        }
    }
    match object.get_mut("additionalProperties") {
        None | Some(Value::Bool(_)) => {}
        Some(extra) => prepare(extra, &format!("{at}.*"))?,
    }
    if let Some(items) = object.get_mut("items") {
        prepare(items, &format!("{at}[]"))?;
    }
    Ok(())
}

fn declared_types(declared: Option<&Value>) -> Result<Option<Vec<&str>>, String> {
    let list = match declared {
        None => return Ok(None),
        Some(Value::String(one)) => vec![one.as_str()],
        Some(Value::Array(many)) if !many.is_empty() => {
            many.iter().map(|t| t.as_str().ok_or("`type` lists something that is not a name")).collect::<Result<_, _>>()?
        }
        Some(_) => return Err("`type` must be a name or a list of names".to_owned()),
    };
    for t in &list {
        if !TYPES.contains(t) {
            return Err(format!("`type` names {t:?}, which JSON Schema does not have"));
        }
    }
    Ok(Some(list))
}

/// The JSON type name of a value, with integers told apart from other numbers.
fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(n) if n.as_f64().is_some_and(|f| f.fract() == 0.0) => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn matches_type(value: &Value, wanted: &str) -> bool {
    let actual = type_of(value);
    actual == wanted || (wanted == "number" && actual == "integer")
}

fn describe(value: &Value) -> String {
    match value {
        Value::String(_) => "a string".to_owned(),
        Value::Array(_) => "an array".to_owned(),
        Value::Object(_) => "an object".to_owned(),
        other => format!("{other}"),
    }
}

fn place(at: &str) -> String {
    if at.is_empty() { "the arguments".to_owned() } else { format!("`{at}`") }
}

/// Checks `value` against a schema that [`prepare`] accepted. The error names the key or
/// element that is wrong and what it should be.
pub(crate) fn check(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let Some(schema) = schema.as_object() else { return Ok(()) };
    if let Ok(Some(types)) = declared_types(schema.get("type"))
        && !types.iter().any(|t| matches_type(value, t)) {
            let wanted = match types.as_slice() {
                [one] => article(one),
                many => many.iter().map(|t| article(t)).collect::<Vec<_>>().join(" or "),
            };
            return Err(format!("{} must be {wanted}, not {}", place(at), describe(value)));
        }
    if let Some(expected) = schema.get("const")
        && !same_json(expected, value) {
            return Err(format!("{} must be {expected}", place(at)));
        }
    if let Some(Value::Array(options)) = schema.get("enum")
        && !options.iter().any(|o| same_json(o, value)) {
            let list = options.iter().map(Value::to_string).collect::<Vec<_>>().join(", ");
            return Err(format!("{} must be one of {list}, not {value}", place(at)));
        }
    match value {
        Value::Number(n) => check_number(schema, n.as_f64().unwrap_or(f64::NAN), at)?,
        Value::String(s) => {
            let length = s.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
                && length < min {
                    return Err(format!("{} must be at least {min} characters long", place(at)));
                }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
                && length > max {
                    return Err(format!("{} must be at most {max} characters long", place(at)));
                }
        }
        Value::Array(items) => {
            let count = items.len() as u64;
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64)
                && count < min {
                    return Err(format!("{} must have at least {min} items, not {count}", place(at)));
                }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
                && count > max {
                    return Err(format!("{} must have at most {max} items, not {count}", place(at)));
                }
            if let Some(item_schema) = schema.get("items") {
                for (i, item) in items.iter().enumerate() {
                    check(item_schema, item, &format!("{at}[{i}]"))?;
                }
            }
        }
        Value::Object(fields) => check_object(schema, fields, at)?,
        _ => {}
    }
    Ok(())
}

fn check_object(schema: &Map<String, Value>, fields: &Map<String, Value>, at: &str) -> Result<(), String> {
    let join = |key: &str| if at.is_empty() { key.to_owned() } else { format!("{at}.{key}") };
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(Value::Array(required)) = schema.get("required") {
        for name in required.iter().filter_map(Value::as_str) {
            if !fields.contains_key(name) {
                return Err(format!("`{}` is required", join(name)));
            }
        }
    }
    for (key, field) in fields {
        match properties.and_then(|p| p.get(key)) {
            Some(property) => check(property, field, &join(key))?,
            None => match schema.get("additionalProperties") {
                Some(Value::Bool(true)) => {}
                Some(Value::Bool(false)) | None => {
                    let known = properties.map(|p| p.keys().map(|k| format!("`{k}`")).collect::<Vec<_>>().join(", "));
                    let known = match known {
                        Some(list) if !list.is_empty() => format!("; the keys are {list}"),
                        _ => "; it takes no keys".to_owned(),
                    };
                    return Err(format!("`{}` is not an argument of this tool{known}", join(key)));
                }
                Some(extra) => check(extra, field, &join(key))?,
            },
        }
    }
    Ok(())
}

fn check_number(schema: &Map<String, Value>, n: f64, at: &str) -> Result<(), String> {
    let bound = |key: &str| schema.get(key).and_then(Value::as_f64);
    if let Some(min) = bound("minimum")
        && n < min {
            return Err(format!("{} must be at least {min}, not {n}", place(at)));
        }
    if let Some(max) = bound("maximum")
        && n > max {
            return Err(format!("{} must be at most {max}, not {n}", place(at)));
        }
    if let Some(min) = bound("exclusiveMinimum")
        && n <= min {
            return Err(format!("{} must be more than {min}, not {n}", place(at)));
        }
    if let Some(max) = bound("exclusiveMaximum")
        && n >= max {
            return Err(format!("{} must be less than {max}, not {n}", place(at)));
        }
    Ok(())
}

fn article(t: &str) -> String {
    match t {
        "object" | "array" | "integer" => format!("an {t}"),
        "null" => "null".to_owned(),
        other => format!("a {other}"),
    }
}

/// JSON equality with numbers compared by value, so `1` equals `1.0`.
fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_json(x, y)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same_json(v, w)))
        }
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prepared(mut schema: Value) -> Value {
        prepare(&mut schema, "schema").unwrap();
        schema
    }

    #[test]
    fn closes_objects_that_do_not_say() {
        let schema = prepared(json!({"type": "object", "properties": {"a": {"type": "object"}}}));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["a"]["additionalProperties"], false);
        let open = prepared(json!({"type": "object", "additionalProperties": true}));
        assert_eq!(open["additionalProperties"], true);
    }

    #[test]
    fn refuses_keywords_it_does_not_apply() {
        let error = prepare(&mut json!({"type": "string", "pattern": "^a"}), "x").unwrap_err();
        assert!(error.contains("`pattern`"), "{error}");
        assert!(prepare(&mut json!({"anyOf": []}), "x").is_err());
        assert!(prepare(&mut json!({"type": "text"}), "x").is_err());
        assert!(prepare(&mut json!({"$schema": "http://json-schema.org/draft-07/schema#"}), "x").is_err());
    }

    #[test]
    fn never_coerces() {
        let schema = prepared(json!({"type": "object", "properties": {
            "n": {"type": "number"}, "i": {"type": "integer"}, "b": {"type": "boolean"},
            "v": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}}}));
        assert!(check(&schema, &json!({"n": 1, "i": 2.0, "b": true, "v": [1, 2.5, 3]}), "").is_ok());
        assert_eq!(check(&schema, &json!({"n": "1"}), "").unwrap_err(), "`n` must be a number, not a string");
        assert_eq!(check(&schema, &json!({"i": 1.5}), "").unwrap_err(), "`i` must be an integer, not 1.5");
        assert_eq!(check(&schema, &json!({"b": 1}), "").unwrap_err(), "`b` must be a boolean, not 1");
        assert_eq!(check(&schema, &json!({"v": [1, "2", 3]}), "").unwrap_err(), "`v[1]` must be a number, not a string");
        assert!(check(&schema, &json!({"v": [1, 2]}), "").unwrap_err().contains("at least 3"));
        assert!(check(&schema, &json!({"extra": 1}), "").unwrap_err().starts_with("`extra` is not an argument"));
    }

    #[test]
    fn checks_bounds_required_and_choices() {
        let schema = prepared(json!({"type": "object", "required": ["view"], "properties": {
            "view": {"enum": ["top", "iso"]}, "within": {"type": "number", "minimum": 0}}}));
        assert_eq!(check(&schema, &json!({}), "").unwrap_err(), "`view` is required");
        assert!(check(&schema, &json!({"view": "side"}), "").unwrap_err().contains("one of \"top\", \"iso\""));
        assert!(check(&schema, &json!({"view": "top", "within": -1}), "").unwrap_err().contains("at least 0"));
    }
}

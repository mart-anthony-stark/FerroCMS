//! Compiles a collection's attributes into a JSON Schema payload validator.

use anyhow::{Context, Result, anyhow};
use jsonschema::Validator;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{AttributeDef, CollectionSchema, FieldType};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldError {
    /// JSON pointer to the offending value; empty for the payload itself.
    pub path: String,
    pub message: String,
}

#[derive(Debug)]
pub struct PayloadValidator(Validator);

impl PayloadValidator {
    pub fn compile(schema: &CollectionSchema) -> Result<Self> {
        for (name, attr) in schema.columns() {
            if let Some(default) = &attr.default {
                build(&attribute_schema(attr))?
                    .validate(default)
                    .map_err(|e| anyhow!("{e}"))
                    .with_context(|| format!("default of attribute \"{name}\" is invalid"))?;
            }
        }
        Ok(Self(build(&payload_schema(schema))?))
    }

    pub fn validate(&self, payload: &Value) -> Result<(), Vec<FieldError>> {
        let errors: Vec<_> = self
            .0
            .iter_errors(payload)
            .map(|e| FieldError {
                path: e.instance_path().to_string(),
                message: e.to_string(),
            })
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn build(schema: &Value) -> Result<Validator> {
    jsonschema::options()
        .should_validate_formats(true)
        .build(schema)
        .map_err(|e| anyhow!("could not compile validator: {e}"))
}

fn payload_schema(schema: &CollectionSchema) -> Value {
    let properties: Map<_, _> = schema
        .columns()
        .map(|(name, attr)| (name.to_owned(), attribute_schema(attr)))
        .collect();
    let required: Vec<_> = schema
        .columns()
        .filter(|(_, attr)| attr.required)
        .map(|(name, _)| name)
        .collect();
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn attribute_schema(attr: &AttributeDef) -> Value {
    let mut rules = match attr.kind {
        FieldType::String | FieldType::Text | FieldType::RichText => json!({"type": "string"}),
        FieldType::Email => json!({"type": "string", "format": "email"}),
        FieldType::Uid => json!({"type": "string", "pattern": "^[A-Za-z0-9_.~-]+$"}),
        FieldType::Enumeration => json!({"type": "string", "enum": attr.variants}),
        FieldType::Integer => json!({"type": "integer", "minimum": i32::MIN, "maximum": i32::MAX}),
        FieldType::BigInteger => {
            json!({"type": "integer", "minimum": i64::MIN, "maximum": i64::MAX})
        }
        FieldType::Float | FieldType::Decimal => json!({"type": "number"}),
        FieldType::Boolean => json!({"type": "boolean"}),
        FieldType::Date => json!({"type": "string", "format": "date"}),
        FieldType::DateTime => json!({"type": "string", "format": "date-time"}),
        FieldType::Json => json!({}),
        FieldType::Relation => unreachable!("relations are not columns"),
    };

    // A separate clause, so user limits add to the type's own range.
    let mut limits = Map::new();
    let mut limit = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            limits.insert(key.to_owned(), value);
        }
    };
    limit("minLength", attr.min_length.map(Value::from));
    limit("maxLength", attr.max_length.map(Value::from));
    limit("minimum", attr.min.clone().map(Value::Number));
    limit("maximum", attr.max.clone().map(Value::Number));
    if !limits.is_empty() {
        rules["allOf"] = json!([limits]);
    }

    if attr.required {
        if attr.kind == FieldType::Json {
            rules["not"] = json!({"type": "null"});
        }
    } else {
        if let Some(kind) = rules.get("type").cloned() {
            rules["type"] = json!([kind, "null"]);
        }
        if let Some(Value::Array(variants)) = rules.get_mut("enum") {
            variants.push(Value::Null);
        }
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::parser;

    fn compile(attributes: Value) -> Result<PayloadValidator> {
        let source = json!({
            "collectionName": "things",
            "singularName": "thing",
            "displayName": "Thing",
            "attributes": attributes,
        });
        PayloadValidator::compile(&parser::parse(&source.to_string())?)
    }

    fn accepts(attribute: Value, value: Value) -> bool {
        compile(json!({ "a": attribute }))
            .unwrap()
            .validate(&json!({ "a": value }))
            .is_ok()
    }

    #[test]
    fn enforces_types_and_limits() {
        let title = json!({"type": "string", "required": true, "minLength": 5, "maxLength": 8});
        assert!(accepts(title.clone(), json!("hello")));
        assert!(!accepts(title.clone(), json!("hey")));
        assert!(!accepts(title.clone(), json!("hello world")));
        assert!(!accepts(title, json!(null)));

        let int = json!({"type": "integer", "min": 0});
        assert!(accepts(int.clone(), json!(5)));
        assert!(accepts(int.clone(), json!(null)));
        assert!(!accepts(int.clone(), json!(-1)));
        assert!(!accepts(int, json!(3_000_000_000_i64)));

        let status = json!({"type": "enumeration", "enum": ["open", "closed"]});
        assert!(accepts(status.clone(), json!("open")));
        assert!(accepts(status.clone(), json!(null)));
        assert!(!accepts(status, json!("other")));

        assert!(!accepts(json!({"type": "email"}), json!("nope")));
        assert!(!accepts(json!({"type": "date"}), json!("2026-02-30")));
        assert!(!accepts(
            json!({"type": "json", "required": true}),
            json!(null)
        ));
    }

    #[test]
    fn reports_every_problem_with_its_path() {
        let validator = compile(json!({
            "a": {"type": "string", "required": true},
            "b": {"type": "integer"},
        }))
        .unwrap();
        let errors = validator.validate(&json!({"b": "x", "c": 1})).unwrap_err();
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors.iter().any(|e| e.path == "/b"));
    }

    #[test]
    fn rejects_invalid_defaults() {
        let error = compile(json!({"a": {"type": "integer", "default": "x"}})).unwrap_err();
        assert!(format!("{error:#}").contains("default of attribute \"a\""));
    }
}

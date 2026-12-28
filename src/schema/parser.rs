//! Reads `schemas/*.json` and rejects definitions Ferro cannot honour.

use std::{fs, path::Path};

use anyhow::{Context, Result, bail, ensure};

use super::{AttributeDef, CollectionSchema, FieldType, RESERVED_ATTRIBUTES};

/// PostgreSQL silently truncates identifiers beyond this many bytes.
const MAX_IDENTIFIER_LEN: usize = 63;

pub fn read_dir(dir: &Path) -> Result<Vec<CollectionSchema>> {
    let mut paths = fs::read_dir(dir)
        .with_context(|| format!("could not read schemas directory {}", dir.display()))?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<Vec<_>>>()?;
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "json"));
    paths.sort();

    // Reports every broken file at once rather than one per run.
    let mut schemas = Vec::new();
    let mut errors = Vec::new();
    for path in &paths {
        match read_file(path) {
            Ok(schema) => schemas.push(schema),
            Err(error) => errors.push(format!("{}: {error:#}", path.display())),
        }
    }
    ensure!(errors.is_empty(), "invalid schemas\n{}", errors.join("\n"));
    Ok(schemas)
}

fn read_file(path: &Path) -> Result<CollectionSchema> {
    parse(&fs::read_to_string(path)?)
}

pub fn parse(source: &str) -> Result<CollectionSchema> {
    let schema: CollectionSchema = serde_json::from_str(source)?;
    check(&schema)?;
    Ok(schema)
}

/// Name of the index backing `"unique": true`.
pub fn unique_index_name(collection: &str, attribute: &str) -> String {
    format!("ferro_uq_{collection}_{attribute}")
}

fn check(schema: &CollectionSchema) -> Result<()> {
    check_identifier(&schema.collection_name).context("collectionName")?;
    for (name, attr) in &schema.attributes {
        check_attribute(schema, name, attr).with_context(|| format!("attribute \"{name}\""))?;
    }
    Ok(())
}

fn check_attribute(schema: &CollectionSchema, name: &str, attr: &AttributeDef) -> Result<()> {
    check_identifier(name)?;
    ensure!(
        !RESERVED_ATTRIBUTES.contains(&name),
        "name is reserved by Ferro"
    );

    let kind = attr.kind;
    let has_length = attr.min_length.is_some() || attr.max_length.is_some();
    ensure!(
        !has_length || kind.is_textual(),
        "minLength/maxLength only apply to text types"
    );
    let has_range = attr.min.is_some() || attr.max.is_some();
    ensure!(
        !has_range || kind.is_numeric(),
        "min/max only apply to numeric types"
    );

    match &attr.variants {
        Some(variants) => ensure!(
            kind == FieldType::Enumeration && !variants.is_empty(),
            "\"enum\" must be a non-empty list on an enumeration"
        ),
        None => ensure!(
            kind != FieldType::Enumeration,
            "enumeration needs an \"enum\" list"
        ),
    }

    if kind == FieldType::Relation {
        ensure!(
            attr.relation.is_some() && attr.target.is_some(),
            "relation needs both \"relation\" and \"target\""
        );
        ensure!(
            attr.default.is_none() && !attr.unique,
            "relation cannot have \"default\" or \"unique\""
        );
    } else {
        ensure!(
            attr.relation.is_none() && attr.target.is_none(),
            "\"relation\"/\"target\" only apply to relations"
        );
    }

    if let Some(target) = &attr.target_field {
        ensure!(kind == FieldType::Uid, "targetField only applies to uid");
        match schema.attributes.get(target) {
            Some(t) if matches!(t.kind, FieldType::String | FieldType::Text) => {}
            _ => bail!("targetField \"{target}\" must name a string or text attribute"),
        }
    }

    if attr.unique {
        ensure!(kind != FieldType::Json, "json cannot be unique");
        ensure!(
            attr.default.is_none(),
            "\"unique\" and \"default\" conflict: only one entry could use the default"
        );
        ensure!(
            unique_index_name(&schema.collection_name, name).len() <= MAX_IDENTIFIER_LEN,
            "collection and attribute names are too long together for a unique index"
        );
    }
    Ok(())
}

fn check_identifier(name: &str) -> Result<()> {
    ensure!(
        name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && name.len() <= MAX_IDENTIFIER_LEN,
        "\"{name}\" must be snake_case, start with a letter and be at most {MAX_IDENTIFIER_LEN} characters"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn parse_attributes(attributes: Value) -> Result<CollectionSchema> {
        parse(
            &json!({
                "collectionName": "things",
                "singularName": "thing",
                "displayName": "Thing",
                "attributes": attributes,
            })
            .to_string(),
        )
    }

    #[test]
    fn bundled_schemas_are_valid() {
        let schemas = read_dir(Path::new("schemas")).unwrap();
        let article = schemas
            .iter()
            .find(|s| s.collection_name == "articles")
            .unwrap();
        assert!(article.options.draft_and_publish);
        assert_eq!(article.attributes["title"].max_length, Some(160));
        assert_eq!(article.attributes["author"].kind, FieldType::Relation);
        assert_eq!(article.columns().count(), 4);
    }

    #[test]
    fn rejects_definitions_it_cannot_honour() {
        for (attributes, expected) in [
            (json!({"id": {"type": "string"}}), "reserved"),
            (json!({"a\"; DROP": {"type": "string"}}), "snake_case"),
            (
                json!({"a": {"type": "string", "requird": true}}),
                "unknown field",
            ),
            (json!({"a": {"type": "nope"}}), "unknown variant"),
            (
                json!({"a": {"type": "integer", "minLength": 1}}),
                "text types",
            ),
            (json!({"a": {"type": "string", "max": 1}}), "numeric types"),
            (json!({"a": {"type": "enumeration"}}), "\"enum\" list"),
            (json!({"a": {"type": "relation"}}), "\"target\""),
            (
                json!({"a": {"type": "uid", "targetField": "b"}}),
                "must name",
            ),
            (
                json!({"a": {"type": "string", "unique": true, "default": "x"}}),
                "conflict",
            ),
        ] {
            let error = format!("{:#}", parse_attributes(attributes.clone()).unwrap_err());
            assert!(error.contains(expected), "{attributes}: {error}");
        }
    }
}

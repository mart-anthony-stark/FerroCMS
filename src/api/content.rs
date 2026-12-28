//! Generic handlers behind `/api/{collection}`.

use std::sync::{Arc, PoisonError};

use axum::{
    Json,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::StatusCode,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{AppState, error::ApiError};
use crate::{
    db::{
        query_engine::{self, Page},
        value,
    },
    schema::{
        CollectionSchema, FieldType, parser::unique_index_name, registry::Collection,
        validator::FieldError,
    },
};

const DEFAULT_PAGE_SIZE: u32 = 25;
const MAX_PAGE_SIZE: u32 = 100;
const MAX_INSERT_ATTEMPTS: u32 = 3;

pub async fn list(
    State(state): State<AppState>,
    Path(collection): Path<String>,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, ApiError> {
    let collection = lookup(&state, &collection)?;
    let page = parse_page(&params)?;
    let (entries, total) = query_engine::list(&state.pool, &collection.schema, page).await?;
    Ok(Json(json!({
        "data": entries,
        "meta": {
            "pagination": {
                "page": page.number,
                "pageSize": page.size,
                "pageCount": total.unsigned_abs().div_ceil(page.size.into()),
                "total": total,
            }
        }
    })))
}

pub async fn find(
    State(state): State<AppState>,
    Path((collection, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let collection = lookup(&state, &collection)?;
    let id = id.parse().map_err(|_| ApiError::NotFound)?;
    let entry = query_engine::find(&state.pool, &collection.schema, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(json!({ "data": entry })))
}

pub async fn create(
    State(state): State<AppState>,
    Path(collection): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let collection = lookup(&state, &collection)?;
    let schema = &collection.schema;
    let Json(mut payload) = body?;

    let mut generated = Vec::new();
    if let Value::Object(fields) = &mut payload {
        apply_defaults(schema, fields);
        generated = generate_uids(schema, fields);
    }
    collection
        .validator
        .validate(&payload)
        .map_err(ApiError::Validation)?;

    let mut attempt = 1;
    loop {
        let values = to_columns(schema, &payload)?;
        let error = match query_engine::insert(&state.pool, schema, values).await {
            Ok(entry) => return Ok((StatusCode::CREATED, Json(json!({ "data": entry })))),
            Err(error) => error,
        };
        // Two entries may share a title; only uids the client chose can conflict.
        let clash = generated.iter().find(|(name, _)| {
            let index = unique_index_name(&schema.collection_name, name);
            error
                .as_database_error()
                .is_some_and(|e| e.is_unique_violation() && e.constraint() == Some(&index))
        });
        match clash {
            Some((name, base)) if attempt < MAX_INSERT_ATTEMPTS => {
                payload[name] = format!("{base}-{}", random_suffix()).into();
            }
            _ => return Err(error.into()),
        }
        attempt += 1;
    }
}

fn lookup(state: &AppState, name: &str) -> Result<Arc<Collection>, ApiError> {
    state
        .registry
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(name)
        .ok_or(ApiError::NotFound)
}

fn apply_defaults(schema: &CollectionSchema, fields: &mut Map<String, Value>) {
    for (name, attr) in schema.columns() {
        if let Some(default) = &attr.default
            && !fields.contains_key(name)
        {
            fields.insert(name.into(), default.clone());
        }
    }
}

/// Fills in omitted uids from their target field, returning each name and slug.
fn generate_uids(
    schema: &CollectionSchema,
    fields: &mut Map<String, Value>,
) -> Vec<(String, String)> {
    let mut generated = Vec::new();
    for (name, attr) in schema.columns() {
        if attr.kind != FieldType::Uid || fields.contains_key(name) {
            continue;
        }
        let source = attr.target_field.as_ref().and_then(|t| fields.get(t));
        let Some(source) = source.and_then(Value::as_str) else {
            continue;
        };
        let mut slug = slug::slugify(source);
        if slug.is_empty() {
            slug = random_suffix();
        }
        fields.insert(name.into(), slug.clone().into());
        generated.push((name.to_owned(), slug));
    }
    generated
}

fn random_suffix() -> String {
    Uuid::new_v4().simple().to_string()[..8].to_owned()
}

fn to_columns(
    schema: &CollectionSchema,
    payload: &Value,
) -> Result<Vec<(String, sea_query::Value)>, ApiError> {
    schema
        .columns()
        .filter_map(|(name, attr)| Some((name, attr.kind, payload.get(name)?)))
        .map(|(name, kind, value)| {
            let value = value::to_sql(kind, value).map_err(|e| {
                ApiError::Validation(vec![FieldError {
                    path: format!("/{name}"),
                    message: e.to_string(),
                }])
            })?;
            Ok((name.to_owned(), value))
        })
        .collect()
}

/// Rejects anything but pagination: silently ignoring a filter would return
/// entries the client meant to exclude.
fn parse_page(params: &[(String, String)]) -> Result<Page, ApiError> {
    let mut page = Page {
        number: 1,
        size: DEFAULT_PAGE_SIZE,
    };
    for (key, value) in params {
        let (target, max) = match key.as_str() {
            "pagination[page]" => (&mut page.number, u32::MAX),
            "pagination[pageSize]" => (&mut page.size, MAX_PAGE_SIZE),
            _ => {
                return Err(ApiError::BadRequest(format!(
                    "query parameter \"{key}\" is not supported"
                )));
            }
        };
        *target = value
            .parse()
            .ok()
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| {
                ApiError::BadRequest(format!("\"{key}\" must be between 1 and {max}"))
            })?;
    }
    Ok(page)
}

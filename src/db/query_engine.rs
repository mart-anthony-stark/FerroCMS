//! Builds and runs parameterised SQL for a collection.

use sea_query::{
    Alias, Expr, ExprTrait, Func, Order, PostgresQueryBuilder, Query, SqliteQueryBuilder,
    Value as SqlValue,
};
use sea_query_sqlx::SqlxBinder;
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, ColumnIndex, Decode, Type};

use super::{
    Database,
    value::{self, EntryRow},
};
use crate::schema::{CollectionSchema, parser::unique_index_name};
use chrono::Utc;

#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub number: u32,
    pub size: u32,
}

pub async fn insert(
    database: &Database,
    schema: &CollectionSchema,
    mut values: Vec<(String, SqlValue)>,
) -> sqlx::Result<Value> {
    if matches!(database, Database::Sqlite(_)) {
        // Timestamp columns added by a migration cannot have a default here.
        if schema.options.timestamps {
            let now = SqlValue::ChronoDateTimeUtc(Some(Utc::now()));
            values.push(("created_at".into(), now.clone()));
            values.push(("updated_at".into(), now));
        }
        for (_, value) in &mut values {
            *value = value::for_sqlite(value.clone());
        }
    }
    let (columns, values): (Vec<_>, Vec<_>) = values
        .into_iter()
        .map(|(name, value)| (Alias::new(name), Expr::val(value)))
        .unzip();
    let mut query = Query::insert();
    query
        .into_table(Alias::new(&schema.collection_name))
        .returning(Query::returning().columns(selected_columns(schema)));
    if columns.is_empty() {
        query.or_default_values();
    } else {
        query.columns(columns).values_panic(values);
    }
    fetch(database, schema, &query)
        .await?
        .pop()
        .ok_or(sqlx::Error::RowNotFound)
}

pub async fn find(
    database: &Database,
    schema: &CollectionSchema,
    id: i64,
) -> sqlx::Result<Option<Value>> {
    let query = Query::select()
        .columns(selected_columns(schema))
        .from(Alias::new(&schema.collection_name))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .take();
    Ok(fetch(database, schema, &query).await?.pop())
}

/// Returns one page of entries, oldest first, and the total number of entries.
pub async fn list(
    database: &Database,
    schema: &CollectionSchema,
    page: Page,
) -> sqlx::Result<(Vec<Value>, i64)> {
    let table = Alias::new(&schema.collection_name);
    let query = Query::select()
        .columns(selected_columns(schema))
        .from(table.clone())
        .order_by(Alias::new("id"), Order::Asc)
        .limit(page.size.into())
        .offset(u64::from(page.number - 1) * u64::from(page.size))
        .take();
    let count = Query::select()
        .expr(Func::count(Expr::col(Alias::new("id"))))
        .from(table)
        .take();

    let entries = fetch(database, schema, &query).await?;
    let total = match database {
        Database::Postgres(pool) => {
            let (sql, args) = count.build_sqlx(PostgresQueryBuilder);
            sqlx::query_scalar_with(AssertSqlSafe(sql), args)
                .fetch_one(pool)
                .await?
        }
        Database::Sqlite(pool) => {
            let (sql, args) = count.build_sqlx(SqliteQueryBuilder);
            sqlx::query_scalar_with(AssertSqlSafe(sql), args)
                .fetch_one(pool)
                .await?
        }
    };
    Ok((entries, total))
}

/// Whether `error` means that this attribute's value is already in use.
pub fn is_unique_violation(error: &sqlx::Error, collection: &str, attribute: &str) -> bool {
    let Some(error) = error.as_database_error() else {
        return false;
    };
    if !error.is_unique_violation() {
        return false;
    }
    match error.constraint() {
        Some(index) => index == unique_index_name(collection, attribute),
        // SQLite names the column instead of the index, and only in the message.
        None => error.message() == format!("UNIQUE constraint failed: {collection}.{attribute}"),
    }
}

/// Runs a query to completion. An SQLite `INSERT ... RETURNING` only commits
/// once every row is read, so inserts must not stop at the first one.
async fn fetch(
    database: &Database,
    schema: &CollectionSchema,
    query: &impl SqlxBinder,
) -> sqlx::Result<Vec<Value>> {
    match database {
        Database::Postgres(pool) => {
            let (sql, args) = query.build_sqlx(PostgresQueryBuilder);
            let rows = sqlx::query_with(AssertSqlSafe(sql), args)
                .fetch_all(pool)
                .await?;
            rows.iter().map(|row| decode(schema, row)).collect()
        }
        Database::Sqlite(pool) => {
            let (sql, args) = query.build_sqlx(SqliteQueryBuilder);
            let rows = sqlx::query_with(AssertSqlSafe(sql), args)
                .fetch_all(pool)
                .await?;
            rows.iter().map(|row| decode(schema, row)).collect()
        }
    }
}

fn selected_columns(schema: &CollectionSchema) -> Vec<Alias> {
    let timestamps: &[&str] = if schema.options.timestamps {
        &["created_at", "updated_at"]
    } else {
        &[]
    };
    std::iter::once("id")
        .chain(schema.columns().map(|(name, _)| name))
        .chain(timestamps.iter().copied())
        .map(Alias::new)
        .collect()
}

fn decode<R: EntryRow>(schema: &CollectionSchema, row: &R) -> sqlx::Result<Value>
where
    for<'a> &'a str: ColumnIndex<R>,
    for<'a> i64: Decode<'a, R::Database> + Type<R::Database>,
{
    let mut entry = Map::new();
    entry.insert("id".into(), row.try_get::<i64, _>("id")?.into());
    for (name, attr) in schema.columns() {
        entry.insert(name.into(), row.json(attr.kind, name)?);
    }
    if schema.options.timestamps {
        for name in ["created_at", "updated_at"] {
            entry.insert(name.into(), row.timestamp(name)?);
        }
    }
    Ok(Value::Object(entry))
}

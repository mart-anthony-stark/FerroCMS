//! Builds and runs parameterised SQL for a collection.

use sea_query::{
    Alias, Expr, ExprTrait, Func, Order, PostgresQueryBuilder, Query, Value as SqlValue,
};
use sea_query_sqlx::SqlxBinder;
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row, postgres::PgRow};

use super::value;
use crate::schema::CollectionSchema;

#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub number: u32,
    pub size: u32,
}

pub async fn insert(
    pool: &PgPool,
    schema: &CollectionSchema,
    values: Vec<(String, SqlValue)>,
) -> sqlx::Result<Value> {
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
    let (sql, args) = query.build_sqlx(PostgresQueryBuilder);
    let row = sqlx::query_with(AssertSqlSafe(sql), args)
        .fetch_one(pool)
        .await?;
    decode(schema, &row)
}

pub async fn find(
    pool: &PgPool,
    schema: &CollectionSchema,
    id: i64,
) -> sqlx::Result<Option<Value>> {
    let (sql, args) = Query::select()
        .columns(selected_columns(schema))
        .from(Alias::new(&schema.collection_name))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .build_sqlx(PostgresQueryBuilder);
    sqlx::query_with(AssertSqlSafe(sql), args)
        .fetch_optional(pool)
        .await?
        .map(|row| decode(schema, &row))
        .transpose()
}

/// Returns one page of entries, oldest first, and the total number of entries.
pub async fn list(
    pool: &PgPool,
    schema: &CollectionSchema,
    page: Page,
) -> sqlx::Result<(Vec<Value>, i64)> {
    let table = Alias::new(&schema.collection_name);
    let (sql, args) = Query::select()
        .columns(selected_columns(schema))
        .from(table.clone())
        .order_by(Alias::new("id"), Order::Asc)
        .limit(page.size.into())
        .offset(u64::from(page.number - 1) * u64::from(page.size))
        .build_sqlx(PostgresQueryBuilder);
    let (count_sql, count_args) = Query::select()
        .expr(Func::count(Expr::col(Alias::new("id"))))
        .from(table)
        .build_sqlx(PostgresQueryBuilder);

    let rows = sqlx::query_with(AssertSqlSafe(sql), args)
        .fetch_all(pool)
        .await?;
    let total = sqlx::query_scalar_with(AssertSqlSafe(count_sql), count_args)
        .fetch_one(pool)
        .await?;
    let entries = rows
        .iter()
        .map(|row| decode(schema, row))
        .collect::<sqlx::Result<_>>()?;
    Ok((entries, total))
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

fn decode(schema: &CollectionSchema, row: &PgRow) -> sqlx::Result<Value> {
    let mut entry = Map::new();
    entry.insert("id".into(), row.try_get::<i64, _>("id")?.into());
    for (name, attr) in schema.columns() {
        entry.insert(name.into(), value::from_row(attr.kind, row, name)?);
    }
    if schema.options.timestamps {
        for name in ["created_at", "updated_at"] {
            entry.insert(name.into(), value::timestamp(row, name)?);
        }
    }
    Ok(Value::Object(entry))
}

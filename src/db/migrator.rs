//! Brings PostgreSQL in line with the schema registry.
//!
//! Migrations never drop tables or columns, and never change a column's type.
//! `required` is enforced by the API rather than by `NOT NULL`, so a required
//! attribute can be added to a populated table, or removed, without breaking it.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use sea_query::{Alias, ColumnDef, Expr, Index, PostgresQueryBuilder, Table};
use sqlx::{AssertSqlSafe, PgConnection, PgPool};

use super::value;
use crate::schema::{
    AttributeDef, CollectionSchema, FieldType, parser::unique_index_name, registry::SchemaRegistry,
};

/// Serialises migrations when several replicas start together.
const LOCK_KEY: i64 = 0x0066_6572_726f;

/// Records which tables Ferro created.
const SYSTEM_TABLE: &str = "_ferro_collections";

/// What already exists in the current PostgreSQL schema.
#[derive(Debug, Default)]
struct Database {
    /// Table name to column name to `information_schema` data type.
    tables: HashMap<String, HashMap<String, String>>,
    indexes: HashSet<String>,
    /// Tables created by Ferro.
    managed: HashSet<String>,
}

pub async fn migrate(pool: &PgPool, registry: &SchemaRegistry) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    for statement in pending(&mut tx, registry).await? {
        tracing::info!(sql = statement, "migrating");
        // Identifiers are checked by the parser and quoted by sea-query.
        sqlx::raw_sql(AssertSqlSafe(statement.clone()))
            .execute(&mut *tx)
            .await
            .with_context(|| format!("migration failed: {statement}"))?;
    }
    tx.commit().await?;
    Ok(())
}

/// The statements [`migrate`] would run. Only reads from the database.
pub async fn pending(conn: &mut PgConnection, registry: &SchemaRegistry) -> Result<Vec<String>> {
    let database = introspect(conn).await?;
    let mut statements = Vec::new();
    if !database.tables.contains_key(SYSTEM_TABLE) {
        statements.push(format!(
            "CREATE TABLE {SYSTEM_TABLE} (name text PRIMARY KEY)"
        ));
    }
    for collection in registry.iter() {
        let name = &collection.schema.collection_name;
        statements.extend(
            plan(&collection.schema, &database)
                .with_context(|| format!("collection \"{name}\""))?,
        );
        if !database.managed.contains(name) {
            statements.push(format!(
                "INSERT INTO {SYSTEM_TABLE} (name) VALUES ('{name}')"
            ));
        }
    }
    Ok(statements)
}

async fn introspect(conn: &mut PgConnection) -> Result<Database> {
    let mut database = Database::default();
    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text
         FROM information_schema.columns WHERE table_schema = current_schema()",
    )
    .fetch_all(&mut *conn)
    .await?;
    for (table, column, data_type) in columns {
        database
            .tables
            .entry(table)
            .or_default()
            .insert(column, data_type);
    }
    database.indexes = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = current_schema()",
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    if database.tables.contains_key(SYSTEM_TABLE) {
        database.managed = sqlx::query_scalar("SELECT name FROM _ferro_collections")
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    }
    Ok(database)
}

/// The DDL needed to make one collection's table match its schema.
fn plan(schema: &CollectionSchema, database: &Database) -> Result<Vec<String>> {
    let name = &schema.collection_name;
    let table = Alias::new(name);
    let mut statements = Vec::new();

    let existing = database.tables.get(name);
    if existing.is_some() {
        ensure!(
            database.managed.contains(name),
            "table \"{name}\" already exists and was not created by Ferro; \
             refusing to modify it"
        );
    } else {
        let mut create = Table::create();
        create.table(table.clone()).col(
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .auto_increment()
                .primary_key(),
        );
        for mut column in timestamp_columns(schema) {
            create.col(&mut column);
        }
        for (column, attr) in schema.columns() {
            create.col(attribute_column(column, attr));
        }
        statements.push(create.to_string(PostgresQueryBuilder));
    }

    if let Some(existing) = existing {
        for mut column in timestamp_columns(schema) {
            if !existing.contains_key(&column.get_column_name()) {
                statements.push(add_column(&table, &mut column));
            }
        }
        for (column, attr) in schema.columns() {
            let expected = data_type(attr.kind);
            if let Some(actual) = existing.get(column) {
                ensure!(
                    actual == expected,
                    "attribute \"{column}\" needs a {expected} column but the database has \
                     {actual}; column types are not changed automatically"
                );
                continue;
            }
            let mut definition = attribute_column(column, attr);
            let Some(default) = &attr.default else {
                statements.push(add_column(&table, &mut definition));
                continue;
            };
            // Backfills existing rows. The API applies defaults to new ones, so the
            // database default is dropped rather than left to go stale.
            definition.default(Expr::val(value::to_sql(attr.kind, default)?));
            statements.push(add_column(&table, &mut definition));
            statements.push(format!(
                "ALTER TABLE \"{name}\" ALTER COLUMN \"{column}\" DROP DEFAULT"
            ));
        }
    }

    for (column, attr) in schema.columns() {
        let index = unique_index_name(name, column);
        match (attr.unique, database.indexes.contains(&index)) {
            (true, false) => statements.push(
                Index::create()
                    .unique()
                    .name(index)
                    .table(table.clone())
                    .col(Alias::new(column))
                    .to_string(PostgresQueryBuilder),
            ),
            (false, true) => {
                statements.push(Index::drop().name(index).to_string(PostgresQueryBuilder));
            }
            _ => {}
        }
    }
    Ok(statements)
}

fn add_column(table: &Alias, column: &mut ColumnDef) -> String {
    Table::alter()
        .table(table.clone())
        .add_column(column)
        .to_string(PostgresQueryBuilder)
}

fn timestamp_columns(schema: &CollectionSchema) -> Vec<ColumnDef> {
    if !schema.options.timestamps {
        return Vec::new();
    }
    ["created_at", "updated_at"]
        .into_iter()
        .map(|name| {
            ColumnDef::new(Alias::new(name))
                .timestamp_with_time_zone()
                .not_null()
                .default(Expr::current_timestamp())
                .take()
        })
        .collect()
}

fn attribute_column(name: &str, attr: &AttributeDef) -> ColumnDef {
    let mut column = ColumnDef::new(Alias::new(name));
    match attr.kind {
        FieldType::String
        | FieldType::Text
        | FieldType::RichText
        | FieldType::Email
        | FieldType::Uid
        | FieldType::Enumeration => column.text(),
        FieldType::Integer => column.integer(),
        FieldType::BigInteger => column.big_integer(),
        FieldType::Float => column.double(),
        FieldType::Decimal => column.decimal(),
        FieldType::Boolean => column.boolean(),
        FieldType::Date => column.date(),
        FieldType::DateTime => column.timestamp_with_time_zone(),
        FieldType::Json => column.json_binary(),
        FieldType::Relation => unreachable!("relations are not columns"),
    };
    column
}

/// The `information_schema` name of the type [`attribute_column`] produces.
fn data_type(kind: FieldType) -> &'static str {
    match kind {
        FieldType::String
        | FieldType::Text
        | FieldType::RichText
        | FieldType::Email
        | FieldType::Uid
        | FieldType::Enumeration => "text",
        FieldType::Integer => "integer",
        FieldType::BigInteger => "bigint",
        FieldType::Float => "double precision",
        FieldType::Decimal => "numeric",
        FieldType::Boolean => "boolean",
        FieldType::Date => "date",
        FieldType::DateTime => "timestamp with time zone",
        FieldType::Json => "jsonb",
        FieldType::Relation => unreachable!("relations are not columns"),
    }
}

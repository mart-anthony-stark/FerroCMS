//! Brings the database in line with the schema registry.
//!
//! Migrations never drop tables or columns, and never change a column's type.
//! `required` is enforced by the API rather than by `NOT NULL`, so a required
//! attribute can be added to a populated table, or removed, without breaking it.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use sea_query::{Alias, ColumnDef, Expr, Index, Query, Table};
use sqlx::{AssertSqlSafe, PgConnection, SqliteConnection};

use super::{Backend, Database, to_sql_string, value};
use crate::schema::{
    AttributeDef, CollectionSchema, FieldType, parser::unique_index_name, registry::SchemaRegistry,
};

/// Serialises migrations when several replicas start together.
const LOCK_KEY: i64 = 0x0066_6572_726f;

/// Records which tables Ferro created.
const SYSTEM_TABLE: &str = "_ferro_collections";

/// The current time in the format of [`value::for_sqlite`].
const SQLITE_NOW: &str = "(strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))";

/// What already exists in the database; for PostgreSQL, in the current schema.
#[derive(Debug)]
struct Existing {
    backend: Backend,
    /// Table name to column name to type, as named by [`data_type`].
    tables: HashMap<String, HashMap<String, String>>,
    indexes: HashSet<String>,
    /// Tables created by Ferro.
    managed: HashSet<String>,
}

impl Existing {
    fn new(backend: Backend, columns: Vec<(String, String, String)>, indexes: Vec<String>) -> Self {
        let mut tables: HashMap<_, HashMap<_, _>> = HashMap::new();
        for (table, column, data_type) in columns {
            tables.entry(table).or_default().insert(column, data_type);
        }
        Self {
            backend,
            tables,
            indexes: indexes.into_iter().collect(),
            managed: HashSet::new(),
        }
    }
}

pub async fn migrate(database: &Database, registry: &SchemaRegistry) -> Result<()> {
    match database {
        Database::Postgres(pool) => {
            let mut tx = pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(LOCK_KEY)
                .execute(&mut *tx)
                .await?;
            let existing = introspect_postgres(&mut tx).await?;
            for statement in plan_all(registry, &existing)? {
                tracing::info!(sql = statement, "migrating");
                // Identifiers are checked by the parser and quoted by sea-query.
                sqlx::raw_sql(AssertSqlSafe(statement.clone()))
                    .execute(&mut *tx)
                    .await
                    .with_context(|| format!("migration failed: {statement}"))?;
            }
            tx.commit().await?;
        }
        Database::Sqlite(pool) => {
            // Takes the write lock before reading, so the plan cannot go stale.
            let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
            let existing = introspect_sqlite(&mut tx).await?;
            for statement in plan_all(registry, &existing)? {
                tracing::info!(sql = statement, "migrating");
                sqlx::raw_sql(AssertSqlSafe(statement.clone()))
                    .execute(&mut *tx)
                    .await
                    .with_context(|| format!("migration failed: {statement}"))?;
            }
            tx.commit().await?;
        }
    }
    Ok(())
}

/// The statements [`migrate`] would run. Only reads from the database.
pub async fn pending(database: &Database, registry: &SchemaRegistry) -> Result<Vec<String>> {
    let existing = match database {
        Database::Postgres(pool) => introspect_postgres(&mut *pool.acquire().await?).await?,
        Database::Sqlite(pool) => introspect_sqlite(&mut *pool.acquire().await?).await?,
    };
    plan_all(registry, &existing)
}

fn plan_all(registry: &SchemaRegistry, existing: &Existing) -> Result<Vec<String>> {
    let mut statements = Vec::new();
    if !existing.tables.contains_key(SYSTEM_TABLE) {
        statements.push(format!(
            "CREATE TABLE {SYSTEM_TABLE} (name text PRIMARY KEY)"
        ));
    }
    for collection in registry.iter() {
        let name = &collection.schema.collection_name;
        statements.extend(
            plan(&collection.schema, existing).with_context(|| format!("collection \"{name}\""))?,
        );
        if !existing.managed.contains(name) {
            statements.push(format!(
                "INSERT INTO {SYSTEM_TABLE} (name) VALUES ('{name}')"
            ));
        }
    }
    Ok(statements)
}

async fn introspect_postgres(conn: &mut PgConnection) -> Result<Existing> {
    let columns = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text
         FROM information_schema.columns WHERE table_schema = current_schema()",
    )
    .fetch_all(&mut *conn)
    .await?;
    let indexes = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = current_schema()",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut existing = Existing::new(Backend::Postgres, columns, indexes);
    if existing.tables.contains_key(SYSTEM_TABLE) {
        let managed: Vec<String> = sqlx::query_scalar("SELECT name FROM _ferro_collections")
            .fetch_all(&mut *conn)
            .await?;
        existing.managed.extend(managed);
    }
    Ok(existing)
}

async fn introspect_sqlite(conn: &mut SqliteConnection) -> Result<Existing> {
    let columns = sqlx::query_as(
        "SELECT t.name, c.name, lower(c.type)
         FROM sqlite_master t JOIN pragma_table_info(t.name) c
         WHERE t.type IN ('table', 'view')",
    )
    .fetch_all(&mut *conn)
    .await?;
    let indexes = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'index'")
        .fetch_all(&mut *conn)
        .await?;
    let mut existing = Existing::new(Backend::Sqlite, columns, indexes);
    if existing.tables.contains_key(SYSTEM_TABLE) {
        let managed: Vec<String> = sqlx::query_scalar("SELECT name FROM _ferro_collections")
            .fetch_all(&mut *conn)
            .await?;
        existing.managed.extend(managed);
    }
    Ok(existing)
}

/// The DDL needed to make one collection's table match its schema.
fn plan(schema: &CollectionSchema, database: &Existing) -> Result<Vec<String>> {
    let backend = database.backend;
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
        for mut column in timestamp_columns(schema, backend) {
            create.col(&mut column);
        }
        for (column, attr) in schema.columns() {
            create.col(attribute_column(column, attr, backend));
        }
        statements.push(to_sql_string!(backend, create));
    }

    if let Some(existing) = existing {
        for mut column in timestamp_columns(schema, backend) {
            let column_name = column.get_column_name();
            if existing.contains_key(&column_name) {
                continue;
            }
            match backend {
                Backend::Postgres => {
                    statements.push(add_column(backend, &table, &mut column));
                }
                // Added columns cannot default to the current time.
                Backend::Sqlite => {
                    let mut column = ColumnDef::new(Alias::new(&column_name));
                    column.custom(data_type(FieldType::DateTime, backend));
                    statements.push(add_column(backend, &table, &mut column));
                    statements.push(format!(
                        "UPDATE \"{name}\" SET \"{column_name}\" = {SQLITE_NOW}"
                    ));
                }
            }
        }
        for (column, attr) in schema.columns() {
            let expected = data_type(attr.kind, backend);
            if let Some(actual) = existing.get(column) {
                ensure!(
                    actual == expected,
                    "attribute \"{column}\" needs a {expected} column but the database has \
                     {actual}; column types are not changed automatically"
                );
                continue;
            }
            let mut definition = attribute_column(column, attr, backend);
            let Some(default) = &attr.default else {
                statements.push(add_column(backend, &table, &mut definition));
                continue;
            };
            // Backfills existing rows. The API applies defaults to new ones, so no
            // database default is left behind to go stale.
            let default = value::to_sql(attr.kind, default)?;
            match backend {
                Backend::Postgres => {
                    definition.default(Expr::val(default));
                    statements.push(add_column(backend, &table, &mut definition));
                    statements.push(format!(
                        "ALTER TABLE \"{name}\" ALTER COLUMN \"{column}\" DROP DEFAULT"
                    ));
                }
                // SQLite cannot drop a default.
                Backend::Sqlite => {
                    statements.push(add_column(backend, &table, &mut definition));
                    let update = Query::update()
                        .table(table.clone())
                        .value(Alias::new(column), Expr::val(value::for_sqlite(default)))
                        .take();
                    statements.push(to_sql_string!(backend, update));
                }
            }
        }
    }

    for (column, attr) in schema.columns() {
        let index = unique_index_name(name, column);
        match (attr.unique, database.indexes.contains(&index)) {
            (true, false) => statements.push(to_sql_string!(
                backend,
                Index::create()
                    .unique()
                    .name(&index)
                    .table(table.clone())
                    .col(Alias::new(column))
            )),
            (false, true) => {
                statements.push(to_sql_string!(backend, Index::drop().name(&index)));
            }
            _ => {}
        }
    }
    Ok(statements)
}

fn add_column(backend: Backend, table: &Alias, column: &mut ColumnDef) -> String {
    let alter = Table::alter()
        .table(table.clone())
        .add_column(column)
        .take();
    to_sql_string!(backend, alter)
}

fn timestamp_columns(schema: &CollectionSchema, backend: Backend) -> Vec<ColumnDef> {
    if !schema.options.timestamps {
        return Vec::new();
    }
    ["created_at", "updated_at"]
        .into_iter()
        .map(|name| {
            let mut column = ColumnDef::new(Alias::new(name));
            match backend {
                Backend::Postgres => column
                    .timestamp_with_time_zone()
                    .default(Expr::current_timestamp()),
                Backend::Sqlite => column
                    .custom(data_type(FieldType::DateTime, backend))
                    .default(Expr::cust(SQLITE_NOW)),
            };
            column.not_null().take()
        })
        .collect()
}

fn attribute_column(name: &str, attr: &AttributeDef, backend: Backend) -> ColumnDef {
    let mut column = ColumnDef::new(Alias::new(name));
    if backend == Backend::Sqlite {
        column.custom(data_type(attr.kind, backend));
        return column;
    }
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

/// The type [`attribute_column`] produces: its `information_schema` name in
/// PostgreSQL, the declared type in SQLite. SQLite accepts any name and derives
/// how to store values from it; `text` anywhere in the name means text. Distinct
/// names keep a changed attribute type detectable.
fn data_type(kind: FieldType, backend: Backend) -> &'static str {
    if backend == Backend::Sqlite {
        match kind {
            FieldType::Float => return "double",
            FieldType::Decimal => return "real",
            FieldType::Date => return "date_text",
            FieldType::DateTime => return "datetime_text",
            FieldType::Json => return "json_text",
            _ => {}
        }
    }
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

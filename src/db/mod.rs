//! The database behind the API: PostgreSQL or SQLite, chosen by the URL.

pub mod migrator;
pub mod query_engine;
pub mod value;

use std::path::Path;

use anyhow::{Context, Result, bail};
use sqlx::{
    Connection, PgConnection, PgPool, SqlitePool,
    postgres::{PgConnectOptions, PgPoolOptions},
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};

#[derive(Debug, Clone)]
pub enum Database {
    Postgres(PgPool),
    Sqlite(SqlitePool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Postgres,
    Sqlite,
}

/// Builds a sea-query statement in the dialect of the given [`Backend`].
macro_rules! to_sql_string {
    ($backend:expr, $statement:expr) => {
        match $backend {
            $crate::db::Backend::Postgres => {
                $statement.to_string(::sea_query::PostgresQueryBuilder)
            }
            $crate::db::Backend::Sqlite => $statement.to_string(::sea_query::SqliteQueryBuilder),
        }
    };
}
use to_sql_string;

impl Database {
    /// Opens the database, creating a missing SQLite file unless the URL sets
    /// a `mode` of its own.
    pub async fn connect(url: &str) -> Result<Self> {
        match backend(url)? {
            Backend::Postgres => connect_postgres(url).await,
            Backend::Sqlite => {
                let mut options = sqlite_options(url)?;
                if !url.contains("mode=") {
                    options = options.create_if_missing(true);
                }
                // Lets reads continue during a write.
                options = options.journal_mode(SqliteJournalMode::Wal);
                tracing::info!(file = %options.get_filename().display(), "using SQLite");
                open_sqlite(url, options).await
            }
        }
    }

    /// Like [`Self::connect`], but never creates or changes a SQLite file. A
    /// missing one is treated as an empty database.
    pub async fn connect_read_only(url: &str) -> Result<Self> {
        match backend(url)? {
            Backend::Postgres => connect_postgres(url).await,
            Backend::Sqlite => {
                let options = sqlite_options(url)?;
                if is_in_memory(url) || !options.get_filename().exists() {
                    let url = "sqlite::memory:";
                    return open_sqlite(url, sqlite_options(url)?).await;
                }
                open_sqlite(url, options.read_only(true)).await
            }
        }
    }
}

fn backend(url: &str) -> Result<Backend> {
    match url.split_once(':') {
        Some(("postgres" | "postgresql", _)) => Ok(Backend::Postgres),
        Some(("sqlite", _)) => Ok(Backend::Sqlite),
        // The URL may hold a password, so it is not repeated here.
        _ => bail!("DATABASE_URL must start with postgres:// or sqlite://"),
    }
}

async fn connect_postgres(url: &str) -> Result<Database> {
    let options: PgConnectOptions = url
        .parse()
        .context("DATABASE_URL is not a valid PostgreSQL URL")?;
    // The pool retries refused connections until it times out, hiding the cause.
    // One direct connection first reports the real problem immediately.
    PgConnection::connect_with(&options)
        .await
        .context("could not connect to PostgreSQL")?
        .close()
        .await?;
    let pool = PgPoolOptions::new().connect_with(options).await?;
    Ok(Database::Postgres(pool))
}

fn sqlite_options(url: &str) -> Result<SqliteConnectOptions> {
    url.parse()
        .context("DATABASE_URL is not a valid SQLite URL")
}

fn is_in_memory(url: &str) -> bool {
    url.contains(":memory:") || url.contains("mode=memory")
}

async fn open_sqlite(url: &str, options: SqliteConnectOptions) -> Result<Database> {
    let file = options.get_filename().to_owned();
    let mut pool = SqlitePoolOptions::new();
    if is_in_memory(url) {
        // The data lives only as long as its connection.
        pool = pool
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None);
    }
    let pool = pool
        .connect_with(options)
        .await
        .with_context(|| format!("could not open SQLite database {}", Path::display(&file)))?;
    Ok(Database::Sqlite(pool))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_selects_the_backend() {
        for (url, expected) in [
            ("postgres://localhost/a", Backend::Postgres),
            ("postgresql://localhost/a", Backend::Postgres),
            ("sqlite://ferro.db", Backend::Sqlite),
            ("sqlite::memory:", Backend::Sqlite),
        ] {
            assert_eq!(backend(url).unwrap(), expected, "{url}");
        }
        for url in ["", "ferro.db", "mysql://user:secret@localhost/a"] {
            let error = backend(url).unwrap_err().to_string();
            assert!(!error.contains("secret"), "{error}");
        }
    }
}

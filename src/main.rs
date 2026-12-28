use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use ferro::{
    api::{self, AppState},
    config::{DatabaseConfig, SchemaConfig, ServerConfig},
    db::{Database, migrator},
    scaffold,
    schema::registry::SchemaRegistry,
};
use tokio::signal;
use tracing_subscriber::EnvFilter;

/// File-based headless CMS
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a new project
    New {
        /// Directory to create; must not exist yet, or be empty
        path: PathBuf,
    },
    /// Apply migrations and serve the API
    Start {
        #[command(flatten)]
        schemas: SchemaConfig,
        #[command(flatten)]
        database: DatabaseConfig,
        #[command(flatten)]
        server: ServerConfig,
    },
    /// Validate the content-type files without a database
    Check {
        #[command(flatten)]
        schemas: SchemaConfig,
    },
    /// Apply migrations and exit
    Migrate {
        #[command(flatten)]
        schemas: SchemaConfig,
        #[command(flatten)]
        database: DatabaseConfig,
        /// Print the SQL without running it
        #[arg(long)]
        dry_run: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    load_dotenv()?;
    let cli = Cli::parse();
    // Logs go to stderr so that `migrate --dry-run` prints nothing but SQL.
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,tower_http=debug")),
        )
        .init();

    match cli.command {
        Command::New { path } => new(&path),
        Command::Start {
            schemas,
            database,
            server,
        } => start(&schemas, &database, &server).await,
        Command::Check { schemas } => {
            let registry = SchemaRegistry::load(&schemas.schemas_dir)?;
            println!("Schemas are valid ({} found).", registry.len());
            Ok(())
        }
        Command::Migrate {
            schemas,
            database,
            dry_run,
        } => migrate(&schemas, &database, dry_run).await,
    }
}

/// Reads `.env` from the working directory only, never from a parent.
fn load_dotenv() -> Result<()> {
    match dotenvy::from_path(".env") {
        Err(error) if !error.not_found() => Err(error).context("could not load .env"),
        _ => Ok(()),
    }
}

fn new(path: &Path) -> Result<()> {
    scaffold::create(path)?;
    println!(
        "Created a Ferro project in {}\n\nNext, in that directory:\n  \
         ferro start\n\n\
         Entries are stored in ferro.db (SQLite). To use PostgreSQL, set DATABASE_URL in .env.",
        path.display()
    );
    Ok(())
}

async fn migrate(schemas: &SchemaConfig, database: &DatabaseConfig, dry_run: bool) -> Result<()> {
    let registry = SchemaRegistry::load(&schemas.schemas_dir)?;
    if !dry_run {
        let database = Database::connect(&database.database_url).await?;
        return migrator::migrate(&database, &registry).await;
    }
    let database = Database::connect_read_only(&database.database_url).await?;
    let statements = migrator::pending(&database, &registry).await?;
    if statements.is_empty() {
        tracing::info!("database is up to date");
    }
    for statement in statements {
        println!("{statement};");
    }
    Ok(())
}

async fn start(
    schemas: &SchemaConfig,
    database: &DatabaseConfig,
    server: &ServerConfig,
) -> Result<()> {
    let registry = SchemaRegistry::load(&schemas.schemas_dir)?;
    tracing::info!(collections = registry.len(), "schemas loaded");
    let database = Database::connect(&database.database_url).await?;
    migrator::migrate(&database, &registry).await?;

    let app = api::router(AppState {
        database,
        registry: Arc::new(RwLock::new(registry)),
    });
    let listener = tokio::net::TcpListener::bind((server.host, server.port))
        .await
        .with_context(|| format!("could not bind {}:{}", server.host, server.port))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c().await.expect("failed to listen for ctrl-c");
    };
    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to listen for SIGTERM")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

//! Settings, taken from flags, the environment or `.env`, in that order.

use std::{net::IpAddr, path::PathBuf};

use clap::Args;

#[derive(Debug, Args)]
pub struct SchemaConfig {
    /// Directory containing the content-type files
    #[arg(long, env = "FERRO_SCHEMAS_DIR", default_value = "./schemas")]
    pub schemas_dir: PathBuf,
}

#[derive(Debug, Args)]
pub struct DatabaseConfig {
    /// `SQLite` file, or `PostgreSQL` as in <postgres://user:password@localhost/ferro>
    #[arg(
        long,
        env = "DATABASE_URL",
        hide_env_values = true,
        default_value = "sqlite://ferro.db"
    )]
    pub database_url: String,
}

#[derive(Debug, Args)]
pub struct ServerConfig {
    /// Address to listen on; local only by default, as the API has no authentication yet
    #[arg(long, env = "FERRO_HOST", default_value = "127.0.0.1")]
    pub host: IpAddr,
    /// Port to listen on
    #[arg(long, env = "FERRO_PORT", default_value_t = 3000)]
    pub port: u16,
}

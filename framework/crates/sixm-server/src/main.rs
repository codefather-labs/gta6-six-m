use rp_domain::{RpDomainService, SqliteStorage};
use sixm_server::{spawn_server, RpServerState, ServerConfig};
use std::sync::Arc;
use tracing::info;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sixm_server=debug".into()),
        )
        .init();

    let config = ServerConfig::from_env();
    let storage = match config.db_path.as_deref() {
        Some(path) => Arc::new(SqliteStorage::open_file(path)?),
        None => Arc::new(SqliteStorage::open_in_memory()?),
    };
    let domain = Arc::new(RpDomainService::new(storage, config.spatial_cell_size));
    let state = RpServerState::new(config.clone(), domain);
    let running = spawn_server(state).await?;

    info!(
        addr = %running.addr,
        debug_mode = config.debug_mode,
        "GTA VI RP Server listening"
    );

    tokio::signal::ctrl_c().await?;
    info!("shutting down sixm-server");
    running.shutdown();
    Ok(())
}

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

    let mut config = ServerConfig::from_env_and_file();
    // P0: Standalone dedicated server defaults to file-backed WAL SQLite (`data/sixm.db`)
    // instead of silently discarding all player & ban state in memory.
    if config.db_path.is_none() {
        config.db_path = Some("data/sixm.db".into());
    }
    let storage = match config.db_path.as_deref() {
        Some(":memory:") | None => Arc::new(SqliteStorage::open_in_memory()?),
        Some(path) => Arc::new(SqliteStorage::open_file(path)?),
    };
    let domain = Arc::new(RpDomainService::new(storage, config.spatial_cell_size));
    let state = RpServerState::new(config.clone(), domain);
    let running = spawn_server(state.clone()).await?;

    info!(
        addr = %running.addr,
        max_players = config.max_players,
        db_path = ?config.db_path,
        require_player_auth = config.require_player_auth,
        debug_mode = config.debug_mode,
        "SIXM Dedicated Server listening"
    );

    tokio::signal::ctrl_c().await?;
    info!("gracefully shutting down sixm-server: persisting active player positions...");
    state.flush_all_character_states();
    state.disconnect_all_sessions("Server shutting down");
    running.shutdown();
    Ok(())
}

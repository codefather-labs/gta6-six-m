use sixm_directory::{spawn_directory, DirectoryConfig};
use tracing::info;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sixm_directory=debug".into()),
        )
        .init();

    let cfg = DirectoryConfig::from_env();
    let running = spawn_directory(cfg.clone()).await?;
    info!(
        addr = %running.addr,
        state_file = ?cfg.state_file,
        ttl_secs = cfg.server_ttl_secs,
        "SIXM Master Server Directory ready"
    );

    tokio::signal::ctrl_c().await?;
    info!("Shutting down sixm-directory");
    running.shutdown();
    Ok(())
}

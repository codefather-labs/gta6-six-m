use sixm_adapter_mock::bot::{parse_bot_cli_args, spawn_bot_swarm};
use tracing::info;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cfg = parse_bot_cli_args(std::env::args())?;
    info!(
        count = cfg.count,
        server = %cfg.server_ws_url,
        center = ?cfg.center,
        radius = cfg.radius,
        "Starting SixM sixm-bot swarm"
    );

    let swarm = spawn_bot_swarm(cfg).await?;
    info!(active = swarm.bots.len(), "All test bots connected and orbiting. Press Ctrl+C to stop.");
    tokio::signal::ctrl_c().await?;
    swarm.shutdown();
    Ok(())
}

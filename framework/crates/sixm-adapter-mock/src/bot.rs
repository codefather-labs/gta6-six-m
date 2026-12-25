use crate::MockGameBackend;
use sixm_client_core::{start_client_runtime, ClientConfig, ClientError, ClientRuntimeHandle, LocalPlayerSample};
use sixm_protocol::{ClientMessage, EntityTransform, Vec3};
use std::f32::consts::TAU;
use std::sync::Arc;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct BotSwarmConfig {
    pub server_ws_url: String,
    pub count: usize,
    pub center: Vec3,
    pub radius: f32,
    pub angular_speed_rad_s: f32,
    pub prefix: String,
    pub emit_rp_chat: bool,
}

impl Default for BotSwarmConfig {
    fn default() -> Self {
        Self {
            server_ws_url: "ws://127.0.0.1:7777/ws".into(),
            count: 3,
            center: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 10.0,
            },
            radius: 6.0,
            angular_speed_rad_s: 0.8,
            prefix: "Bot".into(),
            emit_rp_chat: true,
        }
    }
}

/// Computes smooth circular orbit position, tangential velocity, and facing heading (degrees).
pub fn orbit_transform(center: Vec3, radius: f32, angle_rad: f32, angular_speed: f32) -> EntityTransform {
    let cos_a = angle_rad.cos();
    let sin_a = angle_rad.sin();
    let pos = Vec3 {
        x: center.x + radius * cos_a,
        y: center.y + radius * sin_a,
        z: center.z,
    };
    let vel = Vec3 {
        x: -radius * angular_speed * sin_a,
        y: radius * angular_speed * cos_a,
        z: 0.0,
    };
    let heading = vel.y.atan2(vel.x).to_degrees().rem_euclid(360.0);
    EntityTransform {
        position: pos,
        velocity: vel,
        heading,
        on_foot: true,
        vehicle_id: None,
        seat_index: None,
    }
}

/// Parses `--count`, `--server`, `--around x,y,z`, `--radius`, `--prefix` CLI args.
pub fn parse_bot_cli_args<I: IntoIterator<Item = String>>(args: I) -> Result<BotSwarmConfig, String> {
    let mut cfg = BotSwarmConfig::default();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--count" => {
                let v = iter.next().ok_or("missing value for --count")?;
                cfg.count = v.parse().map_err(|_| format!("invalid --count: {v}"))?;
            }
            "--server" => {
                cfg.server_ws_url = iter.next().ok_or("missing value for --server")?;
            }
            "--around" => {
                let v = iter.next().ok_or("missing value for --around")?;
                let parts: Vec<f32> = v
                    .split(',')
                    .map(|p| p.trim().parse::<f32>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| format!("invalid --around '{v}', expected x,y,z"))?;
                if parts.len() != 3 {
                    return Err(format!("invalid --around '{v}', expected x,y,z"));
                }
                cfg.center = Vec3 {
                    x: parts[0],
                    y: parts[1],
                    z: parts[2],
                };
            }
            "--radius" => {
                let v = iter.next().ok_or("missing value for --radius")?;
                cfg.radius = v.parse().map_err(|_| format!("invalid --radius: {v}"))?;
            }
            "--prefix" => {
                cfg.prefix = iter.next().ok_or("missing value for --prefix")?;
            }
            "--no-chat" => {
                cfg.emit_rp_chat = false;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(cfg)
}

pub struct RunningBot {
    pub handle: ClientRuntimeHandle<MockGameBackend>,
    pub driver_task: JoinHandle<()>,
}

impl RunningBot {
    pub fn shutdown(self) {
        self.driver_task.abort();
        self.handle.shutdown();
    }
}

pub struct BotSwarm {
    pub bots: Vec<RunningBot>,
}

impl BotSwarm {
    pub fn shutdown(self) {
        for bot in self.bots {
            bot.shutdown();
        }
    }
}

/// Connects `cfg.count` simulated RP bots to `sixm-server`, auto-creates & selects characters,
/// and walks them in smooth orbits around `cfg.center`.
pub async fn spawn_bot_swarm(cfg: BotSwarmConfig) -> Result<BotSwarm, ClientError> {
    let mut bots = Vec::with_capacity(cfg.count);
    for idx in 0..cfg.count {
        let base_angle = (idx as f32 / cfg.count.max(1) as f32) * TAU;
        let initial_tf = orbit_transform(cfg.center, cfg.radius, base_angle, cfg.angular_speed_rad_s);
        let backend = Arc::new(MockGameBackend::new(
            format!("sixm-bot-{}", idx + 1),
            LocalPlayerSample {
                transform: initial_tf,
                health: 100,
                armor: 25,
                ..Default::default()
            },
        ));
        let handle = start_client_runtime(
            ClientConfig {
                server_ws_url: cfg.server_ws_url.clone(),
                nui_ipc_bind: "127.0.0.1:0".into(),
                username: format!("{}_{}", cfg.prefix.to_ascii_lowercase(), idx + 1),
                token: format!("bot-token-{}", idx + 1),
                transform_sync_hz: 20,
            },
            backend.clone(),
        )
        .await?;

        // Wait briefly for auth, create character if needed, then select
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        if handle.snapshot().characters.is_empty() {
            let _ = handle.send_server(ClientMessage::CreateCharacter {
                first_name: cfg.prefix.clone(),
                last_name: format!("#{}", idx + 1),
            });
        }
        let mut char_id = None;
        for _ in 0..30 {
            if let Some(c) = handle.snapshot().characters.first() {
                char_id = Some(c.id);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        if let Some(cid) = char_id {
            let _ = handle.send_server(ClientMessage::SelectCharacter { character_id: cid });
        }

        let center = cfg.center;
        let radius = cfg.radius;
        let speed = cfg.angular_speed_rad_s;
        let emit_chat = cfg.emit_rp_chat;
        let bot_num = idx + 1;

        let driver_task = tokio::spawn(async move {
            let start = tokio::time::Instant::now();
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(50));
            let mut ticks: u64 = 0;
            loop {
                tick.tick().await;
                let elapsed = start.elapsed().as_secs_f32();
                let angle = base_angle + elapsed * speed;
                let tf = orbit_transform(center, radius, angle, speed);
                backend.set_local_player(LocalPlayerSample {
                    transform: tf,
                    health: 100,
                    armor: 25,
                    ..Default::default()
                });
                ticks += 1;
                if emit_chat && ticks == 40 {
                    tracing::debug!(bot = bot_num, "bot orbiting near target");
                }
            }
        });

        bots.push(RunningBot {
            handle,
            driver_task,
        });
    }
    Ok(BotSwarm { bots })
}

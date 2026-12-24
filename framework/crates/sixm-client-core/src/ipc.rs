use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::IntoResponse,
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use sixm_protocol::NuiEnvelope;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

/// Local WebSocket IPC bridge between Rust `sixm-client-core` and the FiveM-style
/// HTML/CSS/TS NUI overlay. Strictly presentation events — zero gameplay logic in JS.
pub struct NuiIpcHub {
    pub outbound_tx: broadcast::Sender<NuiEnvelope>,
    pub inbound_tx: mpsc::UnboundedSender<NuiEnvelope>,
}

pub struct RunningNuiIpc {
    pub addr: SocketAddr,
    pub task: JoinHandle<()>,
}

impl RunningNuiIpc {
    pub fn shutdown(self) {
        self.task.abort();
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(hub): State<Arc<NuiIpcHub>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_nui_socket(socket, hub))
}

async fn handle_nui_socket(socket: WebSocket, hub: Arc<NuiIpcHub>) {
    let mut rx = hub.outbound_tx.subscribe();
    let (mut ws_tx, mut ws_rx) = socket.split();

    let send_task = tokio::spawn(async move {
        while let Ok(env) = rx.recv().await {
            if let Ok(txt) = serde_json::to_string(&env) {
                if ws_tx.send(Message::Text(txt.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(frame)) = ws_rx.next().await {
        if let Message::Text(txt) = frame {
            if let Ok(env) = serde_json::from_str::<NuiEnvelope>(&txt) {
                let _ = hub.inbound_tx.send(env);
            }
        }
    }

    send_task.abort();
}

pub async fn spawn_nui_ipc(
    bind_addr: &str,
    hub: Arc<NuiIpcHub>,
) -> Result<RunningNuiIpc, std::io::Error> {
    let listener = TcpListener::bind(bind_addr).await?;
    let addr = listener.local_addr()?;
    let app = Router::new()
        .route("/nui", get(ws_handler))
        .with_state(hub);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(RunningNuiIpc { addr, task })
}

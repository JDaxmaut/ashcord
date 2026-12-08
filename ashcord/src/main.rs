use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::IntoResponse,
    routing::get,
    Router,
};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, Mutex};
use tower_http::services::ServeDir;

type Tx = mpsc::UnboundedSender<String>;

#[derive(Clone)]
struct AppState {
    next_id: Arc<AtomicU64>,
    clients: Arc<Mutex<HashMap<u64, Client>>>,
    voice: Arc<Mutex<HashSet<u64>>>,
}

struct Client {
    name: String,
    tx: Tx,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    let state = AppState {
        next_id: Arc::new(AtomicU64::new(1)),
        clients: Arc::new(Mutex::new(HashMap::new())),
        voice: Arc::new(Mutex::new(HashSet::new())),
    };

    let app = Router::new()
        .route("/ws", get(ws_handler))
        .route("/healthz", get(|| async { "ok" }))
        .fallback_service(ServeDir::new("static"))
        .with_state(state);

    let addr = "0.0.0.0:3000";
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    tracing::info!("CrabCord listening on http://{addr}");
    axum::serve(listener, app).await.unwrap();
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: AppState) {
    let id = state.next_id.fetch_add(1, Ordering::SeqCst);
    let (mut ws_sink, mut ws_stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();

    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if ws_sink.send(Message::Text(msg)).await.is_err() {
                break;
            }
        }
    });

    {
        let mut clients = state.clients.lock().await;
        clients.insert(
            id,
            Client {
                name: format!("guest-{id}"),
                tx: tx.clone(),
            },
        );
    }

    let users = user_list(&state).await;
    let voice: Vec<u64> = state.voice.lock().await.iter().copied().collect();
    let _ = tx.send(json!({"type":"welcome","id":id,"users":users,"voice":voice}).to_string());
    broadcast_presence(&state).await;

    while let Some(Ok(msg)) = ws_stream.next().await {
        match msg {
            Message::Text(txt) => {
                let v: Value = match serde_json::from_str(&txt) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                handle_msg(&state, id, v).await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    {
        let mut clients = state.clients.lock().await;
        clients.remove(&id);
    }
    let was_in_voice = {
        let mut v = state.voice.lock().await;
        v.remove(&id)
    };
    if was_in_voice {
        notify_voice(&state, id, json!({"type":"voice-peer-left","id":id})).await;
    }
    broadcast_presence(&state).await;
    send_task.abort();
}

async fn handle_msg(state: &AppState, id: u64, v: Value) {
    let t = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
    match t {
        "join" => {
            let raw = v.get("name").and_then(|x| x.as_str()).unwrap_or("guest").trim();
            let name = if raw.is_empty() {
                format!("guest-{id}")
            } else {
                raw.chars().take(32).collect()
            };
            {
                let mut c = state.clients.lock().await;
                if let Some(cl) = c.get_mut(&id) {
                    cl.name = name.clone();
                }
            }
            broadcast_presence(state).await;
        }
        "chat" => {
            let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("").trim();
            if text.is_empty() {
                return;
            }
            let text: String = text.chars().take(2000).collect();
            let name = {
                let c = state.clients.lock().await;
                c.get(&id).map(|c| c.name.clone()).unwrap_or_default()
            };
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            let msg = json!({"type":"chat","from":id,"name":name,"text":text,"ts":ts}).to_string();
            broadcast_all(state, msg).await;
        }
        "voice-join" => {
            {
                let mut vset = state.voice.lock().await;
                vset.insert(id);
            }
            let peers = {
                let c = state.clients.lock().await;
                let vset = state.voice.lock().await;
                vset.iter()
                    .filter(|&&x| x != id)
                    .filter_map(|&x| c.get(&x).map(|cl| json!({"id":x,"name":cl.name})))
                    .collect::<Vec<_>>()
            };
            send_to(state, id, json!({"type":"voice-peers","peers":peers}).to_string()).await;
            let name = {
                let c = state.clients.lock().await;
                c.get(&id).map(|c| c.name.clone()).unwrap_or_default()
            };
            notify_voice(state, id, json!({"type":"voice-peer-joined","id":id,"name":name})).await;
            broadcast_presence(state).await;
        }
        "voice-leave" => {
            {
                let mut vset = state.voice.lock().await;
                vset.remove(&id);
            }
            notify_voice(state, id, json!({"type":"voice-peer-left","id":id})).await;
            broadcast_presence(state).await;
        }
        "signal" => {
            if let Some(to) = v.get("to").and_then(|x| x.as_u64()) {
                let data = v.get("data").cloned().unwrap_or(Value::Null);
                send_to(state, to, json!({"type":"signal","from":id,"data":data}).to_string()).await;
            }
        }
        _ => {}
    }
}

async fn user_list(state: &AppState) -> Vec<Value> {
    let c = state.clients.lock().await;
    let v = state.voice.lock().await;
    c.iter()
        .map(|(&id, cl)| json!({"id":id,"name":cl.name,"voice":v.contains(&id)}))
        .collect()
}

async fn broadcast_all(state: &AppState, msg: String) {
    let c = state.clients.lock().await;
    for cl in c.values() {
        let _ = cl.tx.send(msg.clone());
    }
}

async fn broadcast_presence(state: &AppState) {
    let users = user_list(state).await;
    broadcast_all(state, json!({"type":"presence","users":users}).to_string()).await;
}

async fn send_to(state: &AppState, id: u64, msg: String) {
    let c = state.clients.lock().await;
    if let Some(cl) = c.get(&id) {
        let _ = cl.tx.send(msg);
    }
}

async fn notify_voice(state: &AppState, exclude: u64, msg: Value) {
    let s = msg.to_string();
    let c = state.clients.lock().await;
    let v = state.voice.lock().await;
    for &id in v.iter() {
        if id != exclude {
            if let Some(cl) = c.get(&id) {
                let _ = cl.tx.send(s.clone());
            }
        }
    }
}

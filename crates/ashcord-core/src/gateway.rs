//! Minimal Discord Gateway worker (user-token) for real-time events and voice state.
//!
//! This is a pragmatic Step B slice:
//! - connects to Discord Gateway (v9), identifies, heartbeats, tracks session
//! - receives READY / MESSAGE_CREATE / GUILD_CREATE (basic)
//! - sends VOICE_STATE_UPDATE for join/leave voice channels
//!
//! Full voice media (voice websocket + UDP/RTP/Opus) is not implemented yet.

use crossbeam_channel::{Receiver, Sender};
use serde_json::{json, Value};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message as WsMessage};

const GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=9&encoding=json";

#[derive(Debug, Clone)]
pub enum GatewayCommand {
    JoinVoice {
        guild_id: Option<String>,
        channel_id: String,
        self_mute: bool,
        self_deaf: bool,
    },
    LeaveVoice {
        guild_id: Option<String>,
    },
    /// Direct-message call signaling (gateway op 13). `None` ends the call.
    CallConnect {
        channel_id: Option<String>,
    },
    SetPresence {
        status: String, // online/idle/dnd/invisible
    },
    RequestGuildMembers {
        guild_id: String,
        query: String,
        limit: u32,
    },
}

#[derive(Debug, Clone)]
pub enum GatewayEvent {
    Connected,
    Ready {
        user_id: Option<String>,
    },
    Disconnected(String),
    Error(String),
    MessageCreate {
        channel_id: String,
        message: crate::rest::DiscordMessage,
    },
    MemberChunk {
        guild_id: String,
        members: Vec<crate::rest::DiscordGuildMember>,
    },
    VoiceStateUpdate {
        guild_id: Option<String>,
        channel_id: Option<String>,
        user_id: Option<String>,
        name: Option<String>,
        self_mute: bool,
        self_deaf: bool,
        self_stream: bool,
    },
    VoiceServerUpdate {
        guild_id: String,
        token: String,
        endpoint: Option<String>,
        session_id: Option<String>,
        user_id: Option<String>,
    },
    PresenceUpdate {
        guild_id: Option<String>,
        user_id: String,
        status: String,
    },
    /// Full (or partial) member/role snapshot delivered inside GUILD_CREATE.
    GuildSnapshot {
        guild_id: String,
        roles: Vec<crate::rest::DiscordRole>,
        members: Vec<crate::rest::DiscordGuildMember>,
    },
}

pub struct GatewayWorker {
    cmd_tx: Sender<GatewayCommand>,
    event_rx: Receiver<GatewayEvent>,
    _handle: Option<thread::JoinHandle<()>>,
}

impl GatewayWorker {
    pub fn spawn(token: impl Into<String>) -> Self {
        let token = token.into();
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<GatewayCommand>();
        let (event_tx, event_rx) = crossbeam_channel::unbounded::<GatewayEvent>();

        let handle = thread::Builder::new()
            .name("ashcord-gateway".into())
            .spawn(move || {
                if let Err(e) = run_gateway_loop(token, cmd_rx, event_tx.clone()) {
                    let _ = event_tx.send(GatewayEvent::Disconnected(e));
                }
            })
            .ok();

        Self {
            cmd_tx,
            event_rx,
            _handle: handle,
        }
    }

    pub fn send(&self, cmd: GatewayCommand) -> Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| "Gateway worker is not running".to_string())
    }

    pub fn try_recv(&self) -> Option<GatewayEvent> {
        self.event_rx.try_recv().ok()
    }
}

fn run_gateway_loop(
    token: String,
    cmd_rx: Receiver<GatewayCommand>,
    event_tx: Sender<GatewayEvent>,
) -> Result<(), String> {
    let (mut socket, _) =
        connect(GATEWAY_URL).map_err(|e| format!("Gateway connect failed: {e}"))?;
    // Best-effort read timeout so we can heartbeat/send commands without a second thread.
    match socket.get_mut() {
        MaybeTlsStream::Rustls(stream) => {
            let _ = stream
                .get_ref()
                .set_read_timeout(Some(Duration::from_millis(200)));
        }
        MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        }
        _ => {}
    }
    let _ = event_tx.send(GatewayEvent::Connected);

    let mut heartbeat_interval: Option<Duration> = None;
    let mut last_heartbeat = Instant::now();
    let mut seq: Option<i64> = None;
    let mut identified = false;
    let mut session_id: Option<String> = None;
    let mut session_user_id: Option<String> = None;

    // Non-blocking-ish loop with short sleeps.
    loop {
        // Handle outbound commands.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                GatewayCommand::JoinVoice {
                    guild_id,
                    channel_id,
                    self_mute,
                    self_deaf,
                } => {
                    let payload = json!({
                        "op": 4,
                        "d": {
                            "guild_id": guild_id,
                            "channel_id": channel_id,
                            "self_mute": self_mute,
                            "self_deaf": self_deaf,
                        }
                    });
                    send_json(&mut socket, &payload)?;
                }
                GatewayCommand::CallConnect { channel_id } => {
                    let payload = json!({
                        "op": 13,
                        "d": {
                            "channel_id": channel_id,
                        }
                    });
                    send_json(&mut socket, &payload)?;
                }
                GatewayCommand::LeaveVoice { guild_id } => {
                    let payload = json!({
                        "op": 4,
                        "d": {
                            "guild_id": guild_id,
                            "channel_id": Value::Null,
                            "self_mute": false,
                            "self_deaf": false,
                        }
                    });
                    send_json(&mut socket, &payload)?;
                }
                GatewayCommand::SetPresence { status } => {
                    let payload = json!({
                        "op": 3,
                        "d": {
                            "since": Value::Null,
                            "activities": [],
                            "status": status,
                            "afk": false
                        }
                    });
                    send_json(&mut socket, &payload)?;
                }
                GatewayCommand::RequestGuildMembers {
                    guild_id,
                    query,
                    limit,
                } => {
                    // op 8: request member list for user accounts (bots need intents).
                    let payload = json!({
                        "op": 8,
                        "d": {
                            "guild_id": guild_id,
                            "query": query,
                            "limit": limit,
                        }
                    });
                    send_json(&mut socket, &payload)?;
                }
            }
        }

        // Read messages (with timeout via socket read; tungstenite blocks, so use peek-like approach by setting nonblocking not trivial on tls).
        // We use read() and rely on heartbeat timing + OS socket behavior; to keep it simple, try read and on WouldBlock-like errors continue.
        match socket.read() {
            Ok(WsMessage::Text(text)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    if let Some(s) = v.get("s").and_then(|x| x.as_i64()) {
                        seq = Some(s);
                    }
                    let op = v.get("op").and_then(|x| x.as_i64()).unwrap_or(-1);
                    match op {
                        10 => {
                            // HELLO
                            let ms = v
                                .pointer("/d/heartbeat_interval")
                                .and_then(|x| x.as_u64())
                                .unwrap_or(41250);
                            heartbeat_interval = Some(Duration::from_millis(ms));
                            if !identified {
                                // Identify (user token). Properties are best-effort.
                                let identify = json!({
                                    "op": 2,
                                    "d": {
                                        "token": token,
                                        "capabilities": 4093,
                                        "properties": {
                                            "os": "Windows",
                                            "browser": "Ashcord",
                                            "device": "Ashcord",
                                            "system_locale": "en-US",
                                            "browser_user_agent": "Ashcord/0.1",
                                            "browser_version": "0.1",
                                            "os_version": "10",
                                            "referrer": "",
                                            "referring_domain": "",
                                            "referrer_current": "",
                                            "referring_domain_current": "",
                                            "release_channel": "stable",
                                            "client_build_number": 1,
                                            "client_event_source": Value::Null
                                        },
                                        "presence": { "status": "online", "since": 0, "activities": [], "afk": false },
                                        "compress": false,
                                        "client_state": { "guild_versions": {} }
                                    }
                                });
                                send_json(&mut socket, &identify)?;
                                identified = true;
                            }
                        }
                        11 => {
                            // Heartbeat ACK
                        }
                        0 => {
                            let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
                            match t {
                                "READY" => {
                                    session_id = v
                                        .pointer("/d/session_id")
                                        .and_then(|x| x.as_str())
                                        .map(|s| s.to_string());
                                    let user_id = v
                                        .pointer("/d/user/id")
                                        .and_then(|x| x.as_str())
                                        .map(|s| s.to_string());
                                    session_user_id = user_id.clone();

                                    let _ = event_tx.send(GatewayEvent::Ready { user_id });
                                }
                                "MESSAGE_CREATE" => {
                                    if let Some(d) = v.get("d") {
                                        if let Ok(msg) =
                                            serde_json::from_value::<crate::rest::DiscordMessage>(
                                                d.clone(),
                                            )
                                        {
                                            let channel_id = msg.channel_id.clone();
                                            let _ = event_tx.send(GatewayEvent::MessageCreate {
                                                channel_id,
                                                message: msg,
                                            });
                                        }
                                    }
                                }
                                "VOICE_STATE_UPDATE" => {
                                    let guild_id = v
                                        .pointer("/d/guild_id")
                                        .and_then(|x| x.as_str())
                                        .map(|s| s.to_string());
                                    let channel_id = v
                                        .pointer("/d/channel_id")
                                        .and_then(|x| x.as_str())
                                        .map(|s| s.to_string());
                                    let user_id = v
                                        .pointer("/d/user_id")
                                        .and_then(|x| x.as_str())
                                        .map(|s| s.to_string());
                                    let name = v
                                        .pointer("/d/member/nick")
                                        .and_then(|x| x.as_str())
                                        .filter(|s| !s.is_empty())
                                        .or_else(|| {
                                            v.pointer("/d/member/user/global_name")
                                                .and_then(|x| x.as_str())
                                        })
                                        .or_else(|| {
                                            v.pointer("/d/member/user/username")
                                                .and_then(|x| x.as_str())
                                        })
                                        .map(|s| s.to_string());
                                    let self_mute = v
                                        .pointer("/d/self_mute")
                                        .and_then(|x| x.as_bool())
                                        .unwrap_or(false);
                                    let self_deaf = v
                                        .pointer("/d/self_deaf")
                                        .and_then(|x| x.as_bool())
                                        .unwrap_or(false);
                                    let self_stream = v
                                        .pointer("/d/self_stream")
                                        .and_then(|x| x.as_bool())
                                        .unwrap_or(false);
                                    let _ = event_tx.send(GatewayEvent::VoiceStateUpdate {
                                        guild_id,
                                        channel_id,
                                        user_id,
                                        name,
                                        self_mute,
                                        self_deaf,
                                        self_stream,
                                    });
                                }
                                "VOICE_SERVER_UPDATE" => {
                                    let guild_id = v
                                        .pointer("/d/guild_id")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or_default()
                                        .to_string();
                                    let token = v
                                        .pointer("/d/token")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or_default()
                                        .to_string();
                                    let endpoint = v
                                        .pointer("/d/endpoint")
                                        .and_then(|x| x.as_str())
                                        .map(|s| s.to_string());
                                    let _ = event_tx.send(GatewayEvent::VoiceServerUpdate {
                                        guild_id,
                                        token,
                                        endpoint,
                                        session_id: session_id.clone(),
                                        user_id: session_user_id.clone(),
                                    });
                                }
                                "PRESENCE_UPDATE" => {
                                    if let Some(user_id) = v
                                        .pointer("/d/user/id")
                                        .and_then(|x| x.as_str())
                                        .filter(|id| !id.is_empty())
                                    {
                                        let status = v
                                            .pointer("/d/status")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("offline")
                                            .to_string();
                                        let guild_id = v
                                            .pointer("/d/guild_id")
                                            .and_then(|x| x.as_str())
                                            .map(|s| s.to_string());
                                        let _ = event_tx.send(GatewayEvent::PresenceUpdate {
                                            guild_id,
                                            user_id: user_id.to_string(),
                                            status,
                                        });
                                    }
                                }
                                "GUILD_CREATE" => {
                                    let guild_id = v
                                        .pointer("/d/id")
                                        .and_then(|x| x.as_str())
                                        .map(|s| s.to_string());
                                    // Initial voice occupants from the guild snapshot so
                                    // the sidebar shows who is in each voice channel
                                    // before anyone changes state.
                                    if let Some(states) =
                                        v.pointer("/d/voice_states").and_then(|x| x.as_array())
                                    {
                                        for s in states {
                                            let Some(user_id) = s
                                                .get("user_id")
                                                .and_then(|x| x.as_str())
                                                .filter(|id| !id.is_empty())
                                                .map(|s| s.to_string())
                                            else {
                                                continue;
                                            };
                                            let name = s
                                                .pointer("/member/nick")
                                                .and_then(|x| x.as_str())
                                                .filter(|s| !s.is_empty())
                                                .or_else(|| {
                                                    s.pointer("/member/user/global_name")
                                                        .and_then(|x| x.as_str())
                                                })
                                                .or_else(|| {
                                                    s.pointer("/member/user/username")
                                                        .and_then(|x| x.as_str())
                                                })
                                                .map(|s| s.to_string());
                                            let _ = event_tx.send(GatewayEvent::VoiceStateUpdate {
                                                guild_id: guild_id.clone(),
                                                channel_id: s
                                                    .get("channel_id")
                                                    .and_then(|x| x.as_str())
                                                    .map(|s| s.to_string()),
                                                user_id: Some(user_id),
                                                name,
                                                self_mute: s
                                                    .get("self_mute")
                                                    .and_then(|x| x.as_bool())
                                                    .unwrap_or(false),
                                                self_deaf: s
                                                    .get("self_deaf")
                                                    .and_then(|x| x.as_bool())
                                                    .unwrap_or(false),
                                                self_stream: s
                                                    .get("self_stream")
                                                    .and_then(|x| x.as_bool())
                                                    .unwrap_or(false),
                                            });
                                        }
                                    }
                                    if let Some(presences) =
                                        v.pointer("/d/presences").and_then(|x| x.as_array())
                                    {
                                        for p in presences {
                                            if let Some(user_id) = p
                                                .pointer("/user/id")
                                                .and_then(|x| x.as_str())
                                                .filter(|id| !id.is_empty())
                                            {
                                                let status = p
                                                    .get("status")
                                                    .and_then(|x| x.as_str())
                                                    .unwrap_or("offline")
                                                    .to_string();
                                                let _ =
                                                    event_tx.send(GatewayEvent::PresenceUpdate {
                                                        guild_id: guild_id.clone(),
                                                        user_id: user_id.to_string(),
                                                        status,
                                                    });
                                            }
                                        }
                                    }
                                    if let Some(gid) = guild_id {
                                        let roles = v
                                            .pointer("/d/roles")
                                            .and_then(|r| {
                                                serde_json::from_value::<
                                                    Vec<crate::rest::DiscordRole>,
                                                >(
                                                    r.clone()
                                                )
                                                .ok()
                                            })
                                            .unwrap_or_default();
                                        let members = v
                                            .pointer("/d/members")
                                            .and_then(|m| {
                                                serde_json::from_value::<
                                                    Vec<crate::rest::DiscordGuildMember>,
                                                >(
                                                    m.clone()
                                                )
                                                .ok()
                                            })
                                            .unwrap_or_default();
                                        if !roles.is_empty() || !members.is_empty() {
                                            let _ = event_tx.send(GatewayEvent::GuildSnapshot {
                                                guild_id: gid,
                                                roles,
                                                members,
                                            });
                                        }
                                    }
                                }
                                "GUILD_MEMBERS_CHUNK" => {
                                    let guild_id = v
                                        .pointer("/d/guild_id")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or_default()
                                        .to_string();
                                    let members = v
                                        .pointer("/d/members")
                                        .and_then(|m| {
                                            serde_json::from_value::<
                                                Vec<crate::rest::DiscordGuildMember>,
                                            >(m.clone())
                                            .ok()
                                        })
                                        .unwrap_or_default();
                                    if !guild_id.is_empty() {
                                        let _ = event_tx
                                            .send(GatewayEvent::MemberChunk { guild_id, members });
                                    }
                                }
                                _ => {}
                            }
                        }
                        1 => {
                            // Heartbeat request
                            send_heartbeat(&mut socket, seq)?;
                            last_heartbeat = Instant::now();
                        }
                        7 => {
                            return Err("Gateway requested reconnect (op 7)".to_string());
                        }
                        9 => {
                            return Err("Gateway invalid session (op 9)".to_string());
                        }
                        _ => {}
                    }
                }
            }
            Ok(WsMessage::Close(frame)) => {
                return Err(format!("Gateway closed: {:?}", frame));
            }
            Ok(WsMessage::Ping(data)) => {
                let _ = socket.send(WsMessage::Pong(data));
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // no data
            }
            Err(tungstenite::Error::ConnectionClosed) => {
                return Err("Gateway connection closed".to_string());
            }
            Err(tungstenite::Error::AlreadyClosed) => {
                return Err("Gateway already closed".to_string());
            }
            Err(e) => {
                // Some TLS reads block; avoid busy loop by sleeping briefly.
                let msg = e.to_string();
                if msg.to_lowercase().contains("would block") {
                    // ignore
                } else {
                    // Treat transient read issues as retryable by sleeping.
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }

        if let Some(interval) = heartbeat_interval {
            if last_heartbeat.elapsed() >= interval {
                send_heartbeat(&mut socket, seq)?;
                last_heartbeat = Instant::now();
            }
        }

        std::thread::sleep(Duration::from_millis(25));
    }
}

fn send_json(
    socket: &mut tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    value: &Value,
) -> Result<(), String> {
    socket
        .send(WsMessage::Text(value.to_string()))
        .map_err(|e| format!("Gateway send failed: {e}"))
}

fn send_heartbeat(
    socket: &mut tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    seq: Option<i64>,
) -> Result<(), String> {
    let payload = json!({"op": 1, "d": seq});
    send_json(socket, &payload)
}

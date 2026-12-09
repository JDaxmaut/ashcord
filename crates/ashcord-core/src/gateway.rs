//! Discord Gateway worker (user-token) for real-time events and voice state.
//!
//! - connects to Discord Gateway (v9), identifies, heartbeats, tracks session
//! - automatic reconnect with exponential backoff + RESUME (op 6) so brief
//!   network drops do not kill real-time updates
//! - heartbeat-ACK watchdog: a zombied connection is detected and reconnected
//! - receives READY / MESSAGE_CREATE / MESSAGE_UPDATE / MESSAGE_DELETE /
//!   TYPING_START / GUILD_CREATE / presence / voice state events
//! - sends VOICE_STATE_UPDATE for join/leave voice channels and op 13 calls
//!
//! Voice media (websocket/UDP/RTP/Opus) is handled by the separate voice
//! runtime, which reuses this connection for its op 4 updates.

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use serde_json::{json, Value};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message as WsMessage};

const GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=9&encoding=json";
const GATEWAY_QUERY: &str = "/?v=9&encoding=json";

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
    /// Session resumed after a reconnect; missed events are replayed by Discord.
    Resumed,
    /// Worker is waiting before the next reconnect attempt.
    Reconnecting {
        attempt: u32,
        wait_secs: u64,
    },
    Disconnected(String),
    Error(String),
    MessageCreate {
        channel_id: String,
        message: crate::rest::DiscordMessage,
    },
    MessageUpdate {
        channel_id: String,
        message: crate::rest::DiscordMessage,
    },
    MessageDelete {
        channel_id: String,
        message_id: String,
    },
    TypingStart {
        channel_id: String,
        user_id: String,
    },
    /// CHANNEL_CREATE / CHANNEL_UPDATE / CHANNEL_DELETE: the UI should reload
    /// the channel list for this guild.
    ChannelsChanged {
        guild_id: String,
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
        /// Only set for our own state: the voice session id needed to
        /// authenticate against the voice server.
        session_id: Option<String>,
    },
    VoiceServerUpdate {
        /// `None` for private (DM/group) calls.
        guild_id: Option<String>,
        /// Set for private calls: the DM channel id addresses the voice server.
        channel_id: Option<String>,
        token: String,
        endpoint: Option<String>,
    },
    /// CALL_CREATE / CALL_UPDATE / CALL_DELETE for a private (DM/group) call.
    /// `ringing` is the set of users Discord is currently ringing; `None`
    /// means the call was deleted/ended.
    CallChanged {
        channel_id: String,
        ringing: Option<Vec<String>>,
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
                run_gateway_loop(token, cmd_rx, event_tx);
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

    /// Clone of the command channel, so other workers (e.g. the voice runtime)
    /// can send op 4 updates through this connection.
    pub fn command_sender(&self) -> Sender<GatewayCommand> {
        self.cmd_tx.clone()
    }

    pub fn try_recv(&self) -> Option<GatewayEvent> {
        self.event_rx.try_recv().ok()
    }
}

/// Session state kept across reconnects so we can RESUME instead of re-identify.
#[derive(Default, Clone)]
struct Session {
    id: Option<String>,
    seq: Option<i64>,
    resume_url: Option<String>,
    user_id: Option<String>,
}

impl Session {
    fn can_resume(&self) -> bool {
        self.id.is_some() && self.seq.is_some()
    }
}

/// Reconnect backoff: 1s, 2s, 4s ... capped at 60s, with +/-20% jitter.
fn backoff_delay(attempt: u32) -> Duration {
    let base = 1u64 << attempt.min(6);
    let capped = base.min(60);
    let jitter = 0.8 + 0.4 * pseudo_random_unit();
    Duration::from_secs_f64(capped as f64 * jitter)
}

/// Tiny deterministic-ish jitter source (no rand dependency needed).
fn pseudo_random_unit() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (nanos % 1000) as f64 / 1000.0
}

fn run_gateway_loop(
    token: String,
    cmd_rx: Receiver<GatewayCommand>,
    event_tx: Sender<GatewayEvent>,
) {
    let mut session = Session::default();
    let mut attempt: u32 = 0;

    loop {
        let url = session
            .resume_url
            .as_deref()
            .map(|u| format!("{}{GATEWAY_QUERY}", u.trim_end_matches('/')))
            .unwrap_or_else(|| GATEWAY_URL.to_string());

        match run_connection(&token, &url, &mut session, &mut attempt, &cmd_rx, &event_tx) {
            ConnectionOutcome::Shutdown => return,
            ConnectionOutcome::Retry(reason) => {
                let _ = event_tx.send(GatewayEvent::Disconnected(reason));
                attempt = attempt.saturating_add(1);
                let wait = backoff_delay(attempt);
                let _ = event_tx.send(GatewayEvent::Reconnecting {
                    attempt,
                    wait_secs: wait.as_secs().max(1),
                });
                // Sleep in small slices so app shutdown is noticed quickly.
                let deadline = Instant::now() + wait;
                while Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
}

enum ConnectionOutcome {
    Shutdown,
    Retry(String),
}

fn run_connection(
    token: &str,
    url: &str,
    session: &mut Session,
    attempt: &mut u32,
    cmd_rx: &Receiver<GatewayCommand>,
    event_tx: &Sender<GatewayEvent>,
) -> ConnectionOutcome {
    let (mut socket, _) = match connect(url) {
        Ok(pair) => pair,
        Err(e) => return ConnectionOutcome::Retry(format!("Gateway connect failed: {e}")),
    };
    // Short read timeout so we can heartbeat/send commands without a second thread.
    match socket.get_mut() {
        MaybeTlsStream::Rustls(stream) => {
            let _ = stream
                .get_ref()
                .set_read_timeout(Some(Duration::from_millis(150)));
        }
        MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
        }
        _ => {}
    }
    let _ = event_tx.send(GatewayEvent::Connected);

    let mut heartbeat_interval: Option<Duration> = None;
    let mut last_heartbeat = Instant::now();
    let mut last_ack = Instant::now();
    let mut heartbeat_sent = false;
    let mut handshaked = false;

    loop {
        // Handle outbound commands. A disconnected channel means the app
        // dropped the worker (logout/shutdown), so the thread exits.
        loop {
            let cmd = match cmd_rx.try_recv() {
                Ok(cmd) => cmd,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return ConnectionOutcome::Shutdown,
            };
            let payload = match cmd {
                GatewayCommand::JoinVoice {
                    guild_id,
                    channel_id,
                    self_mute,
                    self_deaf,
                } => json!({
                    "op": 4,
                    "d": {
                        "guild_id": guild_id,
                        "channel_id": channel_id,
                        "self_mute": self_mute,
                        "self_deaf": self_deaf,
                    }
                }),
                GatewayCommand::CallConnect { channel_id } => json!({
                    "op": 13,
                    "d": { "channel_id": channel_id }
                }),
                GatewayCommand::LeaveVoice { guild_id } => json!({
                    "op": 4,
                    "d": {
                        "guild_id": guild_id,
                        "channel_id": Value::Null,
                        "self_mute": false,
                        "self_deaf": false,
                    }
                }),
                GatewayCommand::SetPresence { status } => json!({
                    "op": 3,
                    "d": {
                        "since": Value::Null,
                        "activities": [],
                        "status": status,
                        "afk": false
                    }
                }),
                GatewayCommand::RequestGuildMembers {
                    guild_id,
                    query,
                    limit,
                } => json!({
                    // op 8: request member list for user accounts (bots need intents).
                    "op": 8,
                    "d": {
                        "guild_id": guild_id,
                        "query": query,
                        "limit": limit,
                    }
                }),
            };
            if let Err(e) = send_json(&mut socket, &payload) {
                return ConnectionOutcome::Retry(e);
            }
        }

        match socket.read() {
            Ok(WsMessage::Text(text)) => {
                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(s) = v.get("s").and_then(|x| x.as_i64()) {
                    session.seq = Some(s);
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
                        // Discord expects the first heartbeat after interval * jitter.
                        last_heartbeat = Instant::now()
                            - Duration::from_millis(
                                (ms as f64 * (1.0 - pseudo_random_unit() * 0.5)) as u64,
                            );
                        last_ack = Instant::now();
                        heartbeat_sent = false;

                        let handshake = if session.can_resume() {
                            json!({
                                "op": 6,
                                "d": {
                                    "token": token,
                                    "session_id": session.id,
                                    "seq": session.seq,
                                }
                            })
                        } else {
                            identify_payload(token)
                        };
                        if let Err(e) = send_json(&mut socket, &handshake) {
                            return ConnectionOutcome::Retry(e);
                        }
                        handshaked = true;
                    }
                    11 => {
                        // Heartbeat ACK
                        last_ack = Instant::now();
                    }
                    0 => {
                        let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
                        match t {
                            "READY" => {
                                session.id = v
                                    .pointer("/d/session_id")
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string());
                                session.resume_url = v
                                    .pointer("/d/resume_gateway_url")
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string());
                                session.user_id = v
                                    .pointer("/d/user/id")
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string());
                                *attempt = 0;
                                let _ = event_tx.send(GatewayEvent::Ready {
                                    user_id: session.user_id.clone(),
                                });
                            }
                            "RESUMED" => {
                                *attempt = 0;
                                let _ = event_tx.send(GatewayEvent::Resumed);
                            }
                            "MESSAGE_CREATE" | "MESSAGE_UPDATE" => {
                                if let Some(d) = v.get("d") {
                                    if let Ok(msg) = serde_json::from_value::<
                                        crate::rest::DiscordMessage,
                                    >(d.clone())
                                    {
                                        let channel_id = msg.channel_id.clone();
                                        let event = if t == "MESSAGE_CREATE" {
                                            GatewayEvent::MessageCreate {
                                                channel_id,
                                                message: msg,
                                            }
                                        } else {
                                            GatewayEvent::MessageUpdate {
                                                channel_id,
                                                message: msg,
                                            }
                                        };
                                        let _ = event_tx.send(event);
                                    }
                                }
                            }
                            "MESSAGE_DELETE" => {
                                let channel_id = v
                                    .pointer("/d/channel_id")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string();
                                let message_id = v
                                    .pointer("/d/id")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string();
                                if !channel_id.is_empty() && !message_id.is_empty() {
                                    let _ = event_tx.send(GatewayEvent::MessageDelete {
                                        channel_id,
                                        message_id,
                                    });
                                }
                            }
                            "TYPING_START" => {
                                let channel_id = v
                                    .pointer("/d/channel_id")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string();
                                let user_id = v
                                    .pointer("/d/user_id")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string();
                                if !channel_id.is_empty() && !user_id.is_empty() {
                                    let _ = event_tx.send(GatewayEvent::TypingStart {
                                        channel_id,
                                        user_id,
                                    });
                                }
                            }
                            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" => {
                                if let Some(gid) = v
                                    .pointer("/d/guild_id")
                                    .and_then(|x| x.as_str())
                                    .filter(|s| !s.is_empty())
                                {
                                    let _ = event_tx.send(GatewayEvent::ChannelsChanged {
                                        guild_id: gid.to_string(),
                                    });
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
                                let name = voice_state_name(&v, "/d/member");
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
                                let session_id =
                                    self_voice_session_id(&v, session.user_id.as_deref());
                                let _ = event_tx.send(GatewayEvent::VoiceStateUpdate {
                                    guild_id,
                                    channel_id,
                                    user_id,
                                    name,
                                    self_mute,
                                    self_deaf,
                                    self_stream,
                                    session_id,
                                });
                            }
                            "VOICE_SERVER_UPDATE" => {
                                let guild_id = v
                                    .pointer("/d/guild_id")
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string());
                                // Private calls send `guild_id: null` and address
                                // the voice server by the DM channel id instead.
                                let channel_id = v
                                    .pointer("/d/channel_id")
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string());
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
                                    channel_id,
                                    token,
                                    endpoint,
                                });
                            }
                            "CALL_CREATE" | "CALL_UPDATE" | "CALL_DELETE" => {
                                let channel_id = v
                                    .pointer("/d/channel_id")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string();
                                if channel_id.is_empty() {
                                    continue;
                                }
                                let ringing = if t == "CALL_DELETE" {
                                    None
                                } else {
                                    Some(
                                        v.pointer("/d/ringing")
                                            .and_then(|x| x.as_array())
                                            .map(|list| {
                                                list.iter()
                                                    .filter_map(|id| {
                                                        id.as_str().map(|s| s.to_string())
                                                    })
                                                    .collect::<Vec<_>>()
                                            })
                                            .unwrap_or_default(),
                                    )
                                };
                                let _ = event_tx.send(GatewayEvent::CallChanged {
                                    channel_id,
                                    ringing,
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
                                handle_guild_create(&v, session, event_tx);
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
                        if let Err(e) = send_heartbeat(&mut socket, session.seq) {
                            return ConnectionOutcome::Retry(e);
                        }
                        last_heartbeat = Instant::now();
                        heartbeat_sent = true;
                    }
                    7 => {
                        // Reconnect requested: keep the session so we can RESUME.
                        return ConnectionOutcome::Retry(
                            "Gateway requested reconnect (op 7)".to_string(),
                        );
                    }
                    9 => {
                        // Invalid session. `d == true` means resumable; otherwise
                        // drop the session and re-identify on the next attempt.
                        let resumable = v.get("d").and_then(|x| x.as_bool()).unwrap_or(false);
                        if !resumable {
                            *session = Session::default();
                        }
                        return ConnectionOutcome::Retry(
                            "Gateway invalid session (op 9)".to_string(),
                        );
                    }
                    _ => {}
                }
            }
            Ok(WsMessage::Close(frame)) => {
                return ConnectionOutcome::Retry(format!("Gateway closed: {frame:?}"));
            }
            Ok(WsMessage::Ping(data)) => {
                let _ = socket.send(WsMessage::Pong(data));
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                // No data within the read timeout; normal for this poll loop.
            }
            Err(tungstenite::Error::ConnectionClosed) => {
                return ConnectionOutcome::Retry("Gateway connection closed".to_string());
            }
            Err(tungstenite::Error::AlreadyClosed) => {
                return ConnectionOutcome::Retry("Gateway already closed".to_string());
            }
            Err(e) => {
                return ConnectionOutcome::Retry(format!("Gateway read error: {e}"));
            }
        }

        if let Some(interval) = heartbeat_interval {
            if last_heartbeat.elapsed() >= interval {
                if let Err(e) = send_heartbeat(&mut socket, session.seq) {
                    return ConnectionOutcome::Retry(e);
                }
                last_heartbeat = Instant::now();
                heartbeat_sent = true;
            }
            // Watchdog: if Discord stops ACKing heartbeats the TCP connection is
            // a zombie (common on laptop sleep / NAT timeouts). Reconnect.
            if handshaked
                && heartbeat_sent
                && last_ack.elapsed() > interval * 2 + Duration::from_secs(5)
            {
                return ConnectionOutcome::Retry(
                    "Heartbeat ACK timeout (zombie connection)".to_string(),
                );
            }
        }

        thread::sleep(Duration::from_millis(5));
    }
}

fn identify_payload(token: &str) -> Value {
    json!({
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
    })
}

/// The voice session id for our own VOICE_STATE_UPDATE. It lives in the
/// payload (`d.session_id`) and is NOT the gateway session id: the voice
/// websocket identify authenticates with this value, so mixing the two up
/// makes Discord reject the voice connection and no audio ever flows.
fn self_voice_session_id(v: &Value, self_user_id: Option<&str>) -> Option<String> {
    let user_id = v.pointer("/d/user_id").and_then(|x| x.as_str())?;
    if Some(user_id) != self_user_id {
        return None;
    }
    v.pointer("/d/session_id")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
}

/// Display name from a voice-state-like object: nick > global_name > username.
fn voice_state_name(v: &Value, member_prefix: &str) -> Option<String> {
    v.pointer(&format!("{member_prefix}/nick"))
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            v.pointer(&format!("{member_prefix}/user/global_name"))
                .and_then(|x| x.as_str())
        })
        .or_else(|| {
            v.pointer(&format!("{member_prefix}/user/username"))
                .and_then(|x| x.as_str())
        })
        .map(|s| s.to_string())
}

fn handle_guild_create(v: &Value, session: &Session, event_tx: &Sender<GatewayEvent>) {
    let guild_id = v
        .pointer("/d/id")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    // Initial voice occupants from the guild snapshot so the sidebar shows who
    // is in each voice channel before anyone changes state.
    if let Some(states) = v.pointer("/d/voice_states").and_then(|x| x.as_array()) {
        for s in states {
            let Some(user_id) = s
                .get("user_id")
                .and_then(|x| x.as_str())
                .filter(|id| !id.is_empty())
                .map(|s| s.to_string())
            else {
                continue;
            };
            let _ = event_tx.send(GatewayEvent::VoiceStateUpdate {
                guild_id: guild_id.clone(),
                channel_id: s
                    .get("channel_id")
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string()),
                user_id: Some(user_id),
                name: voice_state_name(s, "/member"),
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
                session_id: None,
            });
        }
    }
    if let Some(presences) = v.pointer("/d/presences").and_then(|x| x.as_array()) {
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
                let _ = event_tx.send(GatewayEvent::PresenceUpdate {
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
            .and_then(|r| serde_json::from_value::<Vec<crate::rest::DiscordRole>>(r.clone()).ok())
            .unwrap_or_default();
        let members = v
            .pointer("/d/members")
            .and_then(|m| {
                serde_json::from_value::<Vec<crate::rest::DiscordGuildMember>>(m.clone()).ok()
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
    let _ = session; // session tracked by caller; kept for future lazy-guild handling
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        let d1 = backoff_delay(1);
        let d4 = backoff_delay(4);
        let d9 = backoff_delay(9);
        assert!(d1.as_secs_f64() < 2.5);
        assert!(d4.as_secs_f64() >= 12.0 && d4.as_secs_f64() <= 20.0);
        assert!(d9.as_secs_f64() <= 72.0);
    }

    #[test]
    fn session_resume_requires_id_and_seq() {
        let mut s = Session::default();
        assert!(!s.can_resume());
        s.id = Some("abc".into());
        assert!(!s.can_resume());
        s.seq = Some(42);
        assert!(s.can_resume());
    }

    #[test]
    fn voice_session_id_comes_from_payload_not_gateway_session() {
        let v = json!({"d": {"user_id": "42", "session_id": "voice-session-abc"}});
        assert_eq!(
            self_voice_session_id(&v, Some("42")).as_deref(),
            Some("voice-session-abc")
        );
        // Other users' states never carry our session forward.
        assert_eq!(self_voice_session_id(&v, Some("43")), None);
        assert_eq!(self_voice_session_id(&v, None), None);
        // A missing session id stays None; it must never fall back to the
        // gateway session id.
        let v = json!({"d": {"user_id": "42"}});
        assert_eq!(self_voice_session_id(&v, Some("42")), None);
    }

    #[test]
    fn voice_name_prefers_nick_then_global_then_username() {
        let v = json!({"member": {"nick": "Nicky", "user": {"global_name": "Global", "username": "raw"}}});
        assert_eq!(voice_state_name(&v, "/member").as_deref(), Some("Nicky"));
        let v =
            json!({"member": {"nick": "", "user": {"global_name": "Global", "username": "raw"}}});
        assert_eq!(voice_state_name(&v, "/member").as_deref(), Some("Global"));
        let v = json!({"member": {"user": {"username": "raw"}}});
        assert_eq!(voice_state_name(&v, "/member").as_deref(), Some("raw"));
    }
}

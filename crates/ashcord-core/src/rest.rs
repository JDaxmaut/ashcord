//! Discord REST client + background worker.
//!
//! Scope: user identity (implicit via token), guilds, guild channels, recent
//! channel messages, sending/editing/deleting messages, typing, friends and DMs.
//!
//! Robustness: 429 responses are retried using Discord's `retry_after`, buckets
//! that report `X-RateLimit-Remaining: 0` are paused until reset, and transient
//! 5xx responses get a short retry.
//!
//! Security: the token is held in memory and sent only to discord.com over TLS.
//! It is never logged by this module.

use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

const API_BASE: &str = "https://discord.com/api/v10";
const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Ashcord/0.1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordUser {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub global_name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub bot: bool,
}

impl DiscordUser {
    pub fn display_name(&self) -> &str {
        self.global_name.as_deref().unwrap_or(&self.username)
    }

    pub fn avatar_url(&self) -> Option<String> {
        let hash = self.avatar.as_deref()?;
        let ext = if hash.starts_with("a_") { "gif" } else { "png" };
        Some(format!(
            "https://cdn.discordapp.com/avatars/{}/{hash}.{ext}?size=64",
            self.id
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordGuild {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
}

impl DiscordGuild {
    pub fn icon_url(&self) -> Option<String> {
        let hash = self.icon.as_deref()?;
        let ext = if hash.starts_with("a_") { "gif" } else { "png" };
        Some(format!(
            "https://cdn.discordapp.com/icons/{}/{hash}.{ext}?size=96",
            self.id
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordChannel {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub position: i32,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub recipients: Vec<DiscordUser>,
    #[serde(default)]
    pub last_message_id: Option<String>,
}

impl DiscordChannel {
    /// Discord channel types: 0 text, 2 voice, 4 category, 5 announcement, 13 stage, 15 forum.
    /// 1 = DM, 3 = group DM.
    pub fn is_text(&self) -> bool {
        matches!(self.kind, 0 | 5 | 15)
    }

    pub fn is_voice(&self) -> bool {
        matches!(self.kind, 2 | 13)
    }

    pub fn is_category(&self) -> bool {
        self.kind == 4
    }

    pub fn is_dm(&self) -> bool {
        matches!(self.kind, 1 | 3)
    }

    pub fn display_name(&self) -> &str {
        if let Some(name) = self.name.as_deref() {
            let n = name.trim();
            if !n.is_empty() {
                return n;
            }
        }
        if let Some(u) = self.recipients.first() {
            return u.display_name();
        }
        "direct-message"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordGuildMember {
    #[serde(default)]
    pub user: Option<DiscordUser>,
    #[serde(default)]
    pub nick: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordRole {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: u32,
    #[serde(default)]
    pub position: i32,
    #[serde(default)]
    pub hoist: bool,
}

impl DiscordGuildMember {
    pub fn display_name(&self) -> String {
        if let Some(nick) = self.nick.as_deref().filter(|s| !s.is_empty()) {
            return nick.to_string();
        }
        self.user
            .as_ref()
            .map(|u| u.display_name().to_string())
            .unwrap_or_else(|| "Unknown".to_string())
    }

    pub fn id(&self) -> String {
        self.user.as_ref().map(|u| u.id.clone()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordAttachment {
    pub id: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub size: Option<u64>,
}

impl DiscordAttachment {
    pub fn is_image(&self) -> bool {
        if let Some(ct) = &self.content_type {
            return ct.starts_with("image/");
        }
        let name = self.filename.to_lowercase();
        name.ends_with(".png")
            || name.ends_with(".jpg")
            || name.ends_with(".jpeg")
            || name.ends_with(".gif")
            || name.ends_with(".webp")
    }

    pub fn download_url(&self) -> Option<&str> {
        self.url.as_deref().or(self.proxy_url.as_deref())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordMessage {
    pub id: String,
    pub channel_id: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub edited_timestamp: Option<String>,
    pub author: DiscordUser,
    #[serde(default)]
    pub attachments: Vec<DiscordAttachment>,
}

pub struct DiscordRest {
    token: String,
    client: reqwest::blocking::Client,
    /// Per-bucket "do not send before" deadlines, learned from rate-limit headers.
    bucket_pause: Mutex<HashMap<String, Instant>>,
}

impl DiscordRest {
    pub fn new(token: impl Into<String>) -> Result<Self, String> {
        let token = token.into();
        if token.trim().is_empty() {
            return Err("Discord token is empty.".into());
        }
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;
        Ok(Self {
            token,
            client,
            bucket_pause: Mutex::new(HashMap::new()),
        })
    }

    /// Rate-limit bucket key: path up to the major parameter (channel/guild/webhook id).
    fn bucket_key(path: &str) -> String {
        let mut parts = path.trim_start_matches('/').split('/');
        let a = parts.next().unwrap_or("");
        let b = parts.next().unwrap_or("");
        format!("{a}/{b}")
    }

    fn wait_for_bucket(&self, path: &str) {
        let key = Self::bucket_key(path);
        loop {
            let until = self.bucket_pause.lock().get(&key).copied();
            match until {
                Some(t) if t > Instant::now() => {
                    let wait = (t - Instant::now()).min(Duration::from_secs(30));
                    thread::sleep(wait);
                }
                _ => break,
            }
        }
    }

    fn note_rate_headers(&self, path: &str, headers: &reqwest::header::HeaderMap) {
        let remaining = headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u32>().ok());
        if remaining == Some(0) {
            let reset_after = headers
                .get("x-ratelimit-reset-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(1.0);
            let deadline = Instant::now() + Duration::from_secs_f64(reset_after.min(30.0) + 0.25);
            self.bucket_pause
                .lock()
                .insert(Self::bucket_key(path), deadline);
        }
    }

    /// Send a request with 429 retry (honoring `retry_after`) and transient 5xx retry.
    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<reqwest::blocking::Response, String> {
        let url = format!("{API_BASE}{path}");
        let mut attempt = 0u32;
        loop {
            self.wait_for_bucket(path);
            let mut req = self
                .client
                .request(method.clone(), &url)
                .header(reqwest::header::AUTHORIZATION, &self.token)
                .header(reqwest::header::ACCEPT, "application/json");
            if let Some(body) = body {
                req = req.json(body);
            } else if matches!(
                method,
                reqwest::Method::POST | reqwest::Method::PUT | reqwest::Method::PATCH
            ) {
                req = req
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body("{}");
            }
            let resp = req
                .send()
                .map_err(|e| format!("{} {path} failed: {e}", method))?;
            let status = resp.status();
            self.note_rate_headers(path, resp.headers());

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS && attempt < 5 {
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<f64>().ok())
                    .or_else(|| {
                        resp.json::<serde_json::Value>()
                            .ok()
                            .and_then(|v| v.get("retry_after").and_then(|r| r.as_f64()))
                    })
                    .unwrap_or(1.0);
                if retry_after > 60.0 {
                    return Err(format!(
                        "Rate limited on {path} for {retry_after:.0}s; try again later."
                    ));
                }
                attempt += 1;
                thread::sleep(Duration::from_secs_f64(retry_after.max(0.25) + 0.1));
                continue;
            }

            if matches!(status.as_u16(), 500 | 502 | 503 | 504) && attempt < 2 {
                attempt += 1;
                thread::sleep(Duration::from_millis(700 * u64::from(attempt)));
                continue;
            }

            return Ok(resp);
        }
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let resp = self.request(reqwest::Method::GET, path, None)?;
        parse_response(resp, path)
    }

    fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T, String> {
        let resp = self.request(reqwest::Method::POST, path, Some(body))?;
        parse_response(resp, path)
    }

    fn patch_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T, String> {
        let resp = self.request(reqwest::Method::PATCH, path, Some(body))?;
        parse_response(resp, path)
    }

    /// POST a JSON body where Discord answers `204 No Content`.
    fn post_empty(&self, path: &str, body: &serde_json::Value) -> Result<(), String> {
        let resp = self.request(reqwest::Method::POST, path, Some(body))?;
        empty_response(resp, path)
    }

    pub fn guilds(&self) -> Result<Vec<DiscordGuild>, String> {
        self.get_json("/users/@me/guilds")
    }

    pub fn channels(&self, guild_id: &str) -> Result<Vec<DiscordChannel>, String> {
        let mut channels: Vec<DiscordChannel> =
            self.get_json(&format!("/guilds/{guild_id}/channels"))?;
        sort_channels_discord_order(&mut channels);
        Ok(channels)
    }

    pub fn messages(&self, channel_id: &str, limit: u16) -> Result<Vec<DiscordMessage>, String> {
        let limit = limit.clamp(1, 100);
        let mut messages: Vec<DiscordMessage> =
            self.get_json(&format!("/channels/{channel_id}/messages?limit={limit}"))?;
        // Discord returns newest first; display oldest first.
        messages.reverse();
        Ok(messages)
    }

    pub fn send_message(&self, channel_id: &str, content: &str) -> Result<DiscordMessage, String> {
        let body = serde_json::json!({ "content": content, "tts": false });
        self.post_json(&format!("/channels/{channel_id}/messages"), &body)
    }

    pub fn edit_message(
        &self,
        channel_id: &str,
        message_id: &str,
        content: &str,
    ) -> Result<DiscordMessage, String> {
        let body = serde_json::json!({ "content": content });
        self.patch_json(
            &format!("/channels/{channel_id}/messages/{message_id}"),
            &body,
        )
    }

    pub fn delete_message(&self, channel_id: &str, message_id: &str) -> Result<(), String> {
        let resp = self.request(
            reqwest::Method::DELETE,
            &format!("/channels/{channel_id}/messages/{message_id}"),
            None,
        )?;
        empty_response(
            resp,
            &format!("/channels/{channel_id}/messages/{message_id}"),
        )
    }

    /// Fire-and-forget typing indicator (Discord answers 204; lasts ~10s).
    pub fn typing(&self, channel_id: &str) -> Result<(), String> {
        let resp = self.request(
            reqwest::Method::POST,
            &format!("/channels/{channel_id}/typing"),
            None,
        )?;
        empty_response(resp, &format!("/channels/{channel_id}/typing"))
    }

    pub fn send_message_with_file(
        &self,
        channel_id: &str,
        content: &str,
        file_path: &std::path::Path,
    ) -> Result<DiscordMessage, String> {
        let file_name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("upload.bin")
            .to_string();
        let bytes = std::fs::read(file_path).map_err(|e| format!("Failed to read file: {e}"))?;
        let path = format!("/channels/{channel_id}/messages");
        let url = format!("{API_BASE}{path}");
        let payload = serde_json::json!({"content": content, "tts": false}).to_string();

        let mut attempt = 0u32;
        loop {
            self.wait_for_bucket(&path);
            let part = reqwest::blocking::multipart::Part::bytes(bytes.clone())
                .file_name(file_name.clone());
            let form = reqwest::blocking::multipart::Form::new()
                .text("payload_json", payload.clone())
                .part("files[0]", part);
            let resp = self
                .client
                .post(&url)
                .header(reqwest::header::AUTHORIZATION, &self.token)
                .multipart(form)
                .send()
                .map_err(|e| format!("POST {path} (upload) failed: {e}"))?;
            let status = resp.status();
            self.note_rate_headers(&path, resp.headers());
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS && attempt < 3 {
                let retry_after = resp
                    .json::<serde_json::Value>()
                    .ok()
                    .and_then(|v| v.get("retry_after").and_then(|r| r.as_f64()))
                    .unwrap_or(1.0);
                if retry_after > 60.0 {
                    return Err(format!("Rate limited on {path}; try again later."));
                }
                attempt += 1;
                thread::sleep(Duration::from_secs_f64(retry_after.max(0.25) + 0.1));
                continue;
            }
            return parse_response(resp, &path);
        }
    }

    pub fn guild_members(
        &self,
        guild_id: &str,
        limit: u16,
    ) -> Result<Vec<DiscordGuildMember>, String> {
        let limit = limit.clamp(1, 1000);
        self.get_json(&format!("/guilds/{guild_id}/members?limit={limit}"))
    }

    pub fn guild_roles(&self, guild_id: &str) -> Result<Vec<DiscordRole>, String> {
        self.get_json(&format!("/guilds/{guild_id}/roles"))
    }

    pub fn relationships(&self) -> Result<Vec<DiscordRelationship>, String> {
        // User-only endpoint (friends/blocked). May 401 for bot tokens.
        self.get_json("/users/@me/relationships")
    }

    /// Accept an incoming friend request (PUT with empty body).
    pub fn accept_friend_request(&self, user_id: &str) -> Result<(), String> {
        self.put_empty(&format!("/users/@me/relationships/{user_id}"))
    }

    /// Remove a friend, cancel an outgoing request, or unblock a user.
    pub fn remove_relationship(&self, user_id: &str) -> Result<(), String> {
        let path = format!("/users/@me/relationships/{user_id}");
        let resp = self.request(reqwest::Method::DELETE, &path, None)?;
        empty_response(resp, &path)
    }

    fn put_empty(&self, path: &str) -> Result<(), String> {
        let resp = self.request(reqwest::Method::PUT, path, None)?;
        empty_response(resp, path)
    }

    pub fn create_dm(&self, recipient_id: &str) -> Result<DiscordChannel, String> {
        let body = serde_json::json!({ "recipient_id": recipient_id });
        self.post_json("/users/@me/channels", &body)
    }

    pub fn user_dm_channels(&self) -> Result<Vec<DiscordChannel>, String> {
        self.get_json("/users/@me/channels")
    }

    /// Ring the other members of an active private call. An empty body rings
    /// every recipient (`recipients` defaults to all).
    pub fn ring_call(&self, channel_id: &str) -> Result<(), String> {
        self.post_empty(
            &format!("/channels/{channel_id}/call/ring"),
            &serde_json::json!({}),
        )
    }

    /// Decline/stop ringing an incoming private call for this account
    /// (`recipients` defaults to the current user).
    pub fn stop_ringing_call(&self, channel_id: &str) -> Result<(), String> {
        self.post_empty(
            &format!("/channels/{channel_id}/call/stop-ringing"),
            &serde_json::json!({}),
        )
    }

    /// Send a friend request by Discord username (user accounts only).
    pub fn send_friend_request(&self, username: &str) -> Result<(), String> {
        // Modern (pomo) usernames need an explicit discriminator of 0; without
        // it Discord rejects the request with 400 Invalid Form Body, so the
        // Add Friend button silently failed for every new-style username.
        let body = serde_json::json!({ "username": username, "discriminator": 0 });
        self.post_empty("/users/@me/relationships", &body)
    }
}

/// Discord orders channels by (parent category position, channel position).
/// Uncategorized channels come first. The old sort put categories last and
/// interleaved channels from different categories by raw position.
pub fn sort_channels_discord_order(channels: &mut [DiscordChannel]) {
    // Categories first, in their own position order; remember that order so all
    // children of a category stay directly below it.
    let mut categories: Vec<(i32, String)> = channels
        .iter()
        .filter(|c| c.is_category())
        .map(|c| (c.position, c.id.clone()))
        .collect();
    categories.sort();
    let cat_rank: HashMap<String, usize> = categories
        .into_iter()
        .enumerate()
        .map(|(rank, (_, id))| (id, rank))
        .collect();

    channels.sort_by_key(|c| {
        let parent_rank = c.parent_id.as_ref().and_then(|p| cat_rank.get(p).copied());
        match parent_rank {
            // A channel whose parent is a known category.
            Some(rank) => (1u8, rank, 1u8, c.position, c.id.clone()),
            // The category row itself.
            None if c.is_category() => {
                let rank = cat_rank.get(&c.id).copied().unwrap_or(usize::MAX);
                (1, rank, 0, c.position, c.id.clone())
            }
            // Uncategorized channels (or a stale parent id) come first.
            None => (0, 0, 0, c.position, c.id.clone()),
        }
    });
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordRelationship {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub user: Option<DiscordUser>,
}

impl DiscordRelationship {
    pub fn is_friend(&self) -> bool {
        self.kind == 1
    }

    pub fn display_name(&self) -> String {
        if let Some(nick) = self.nickname.as_deref().filter(|s| !s.is_empty()) {
            return nick.to_string();
        }
        self.user
            .as_ref()
            .map(|u| u.display_name().to_string())
            .unwrap_or_else(|| self.id.clone())
    }
}

fn parse_response<T: DeserializeOwned>(
    resp: reqwest::blocking::Response,
    path: &str,
) -> Result<T, String> {
    let status = resp.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(format!("Rate limited on {path}; try again in a moment."));
    }
    if !status.is_success() {
        let body = resp.text().unwrap_or_default();
        let msg = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| {
                v.get("message")
                    .and_then(|m| m.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| body.chars().take(200).collect());
        return Err(format!("Discord API {status} on {path}: {msg}"));
    }
    resp.json::<T>()
        .map_err(|e| format!("Decode failed for {path}: {e}"))
}

/// Success check for endpoints that answer with an empty body (2xx/204).
fn empty_response(resp: reqwest::blocking::Response, path: &str) -> Result<(), String> {
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(format!("Rate limited on {path}; try again in a moment."));
    }
    let body = resp.text().unwrap_or_default();
    let msg = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| body.chars().take(200).collect());
    Err(format!("Discord API {status} on {path}: {msg}"))
}

#[derive(Debug, Clone)]
pub enum RestCommand {
    LoadGuilds,
    LoadChannels {
        guild_id: String,
    },
    LoadMembers {
        guild_id: String,
    },
    LoadRoles {
        guild_id: String,
    },
    LoadMessages {
        channel_id: String,
    },
    SendMessage {
        channel_id: String,
        content: String,
    },
    EditMessage {
        channel_id: String,
        message_id: String,
        content: String,
    },
    DeleteMessage {
        channel_id: String,
        message_id: String,
    },
    SendTyping {
        channel_id: String,
    },
    SendMessageWithFile {
        channel_id: String,
        content: String,
        file_path: std::path::PathBuf,
    },
    RingCall {
        channel_id: String,
    },
    StopRingingCall {
        channel_id: String,
    },
    LoadFriends,
    LoadDmChannels,
    OpenDm {
        recipient_id: String,
    },
    SendFriendRequest {
        username: String,
    },
    AcceptFriend {
        user_id: String,
    },
    RemoveRelationship {
        user_id: String,
    },
}

#[derive(Debug, Clone)]
pub enum RestEvent {
    Guilds(Vec<DiscordGuild>),
    Channels {
        guild_id: String,
        channels: Vec<DiscordChannel>,
    },
    Members {
        guild_id: String,
        members: Vec<DiscordGuildMember>,
    },
    Roles {
        guild_id: String,
        roles: Vec<DiscordRole>,
    },
    Messages {
        channel_id: String,
        messages: Vec<DiscordMessage>,
    },
    MessageSent(DiscordMessage),
    MessageEdited(DiscordMessage),
    MessageDeleted {
        channel_id: String,
        message_id: String,
    },
    Friends(Vec<DiscordRelationship>),
    DmChannels(Vec<DiscordChannel>),
    DmOpened(DiscordChannel),
    FriendRequestSent(String),
    /// A private call started ringing its recipients.
    CallRang {
        channel_id: String,
    },
    /// Ringing was stopped for this account (declined or cancelled).
    CallRingStopped {
        channel_id: String,
    },
    /// A relationship was accepted/removed; the UI should reload friends.
    RelationshipsChanged,
    Error(String),
}

pub struct RestWorker {
    cmd_tx: Sender<RestCommand>,
    event_rx: Receiver<RestEvent>,
    _handle: Option<thread::JoinHandle<()>>,
}

impl RestWorker {
    pub fn spawn(token: impl Into<String>) -> Result<Self, String> {
        let rest = DiscordRest::new(token)?;
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<RestCommand>();
        let (event_tx, event_rx) = crossbeam_channel::unbounded::<RestEvent>();

        let handle = thread::Builder::new()
            .name("ashcord-rest".into())
            .spawn(move || {
                while let Ok(cmd) = cmd_rx.recv() {
                    let event = match cmd {
                        RestCommand::LoadGuilds => match rest.guilds() {
                            Ok(guilds) => RestEvent::Guilds(guilds),
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::LoadChannels { guild_id } => match rest.channels(&guild_id) {
                            Ok(channels) => RestEvent::Channels { guild_id, channels },
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::LoadMembers { guild_id } => {
                            match rest.guild_members(&guild_id, 100) {
                                Ok(members) => RestEvent::Members { guild_id, members },
                                Err(e) => RestEvent::Error(e),
                            }
                        }
                        RestCommand::LoadRoles { guild_id } => match rest.guild_roles(&guild_id) {
                            Ok(roles) => RestEvent::Roles { guild_id, roles },
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::LoadMessages { channel_id } => {
                            match rest.messages(&channel_id, 50) {
                                Ok(messages) => RestEvent::Messages {
                                    channel_id,
                                    messages,
                                },
                                Err(e) => RestEvent::Error(e),
                            }
                        }
                        RestCommand::SendMessage {
                            channel_id,
                            content,
                        } => match rest.send_message(&channel_id, &content) {
                            Ok(message) => RestEvent::MessageSent(message),
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::EditMessage {
                            channel_id,
                            message_id,
                            content,
                        } => match rest.edit_message(&channel_id, &message_id, &content) {
                            Ok(message) => RestEvent::MessageEdited(message),
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::DeleteMessage {
                            channel_id,
                            message_id,
                        } => match rest.delete_message(&channel_id, &message_id) {
                            Ok(()) => RestEvent::MessageDeleted {
                                channel_id,
                                message_id,
                            },
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::SendTyping { channel_id } => {
                            // Typing is best-effort; do not surface errors as toasts.
                            match rest.typing(&channel_id) {
                                Ok(()) => continue,
                                Err(_) => continue,
                            }
                        }
                        RestCommand::SendMessageWithFile {
                            channel_id,
                            content,
                            file_path,
                        } => match rest.send_message_with_file(&channel_id, &content, &file_path) {
                            Ok(message) => RestEvent::MessageSent(message),
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::RingCall { channel_id } => match rest.ring_call(&channel_id) {
                            Ok(()) => RestEvent::CallRang { channel_id },
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::StopRingingCall { channel_id } => {
                            match rest.stop_ringing_call(&channel_id) {
                                Ok(()) => RestEvent::CallRingStopped { channel_id },
                                Err(e) => RestEvent::Error(e),
                            }
                        }
                        RestCommand::LoadFriends => match rest.relationships() {
                            Ok(rels) => RestEvent::Friends(rels),
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::LoadDmChannels => match rest.user_dm_channels() {
                            Ok(channels) => RestEvent::DmChannels(channels),
                            Err(e) => RestEvent::Error(e),
                        },
                        RestCommand::SendFriendRequest { username } => {
                            match rest.send_friend_request(&username) {
                                Ok(()) => RestEvent::FriendRequestSent(username),
                                Err(e) => RestEvent::Error(e),
                            }
                        }
                        RestCommand::AcceptFriend { user_id } => {
                            match rest.accept_friend_request(&user_id) {
                                Ok(()) => RestEvent::RelationshipsChanged,
                                Err(e) => RestEvent::Error(e),
                            }
                        }
                        RestCommand::RemoveRelationship { user_id } => {
                            match rest.remove_relationship(&user_id) {
                                Ok(()) => RestEvent::RelationshipsChanged,
                                Err(e) => RestEvent::Error(e),
                            }
                        }
                        RestCommand::OpenDm { recipient_id } => match rest.create_dm(&recipient_id)
                        {
                            Ok(channel) => RestEvent::DmOpened(channel),
                            Err(e) => RestEvent::Error(e),
                        },
                    };
                    if event_tx.send(event).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("Failed to start REST worker: {e}"))?;

        Ok(Self {
            cmd_tx,
            event_rx,
            _handle: Some(handle),
        })
    }

    pub fn send(&self, cmd: RestCommand) -> Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| "REST worker stopped.".to_string())
    }

    pub fn try_recv(&self) -> Option<RestEvent> {
        self.event_rx.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_token() {
        assert!(DiscordRest::new("  ").is_err());
    }

    fn channel(id: &str, kind: u8, position: i32, parent: Option<&str>) -> DiscordChannel {
        DiscordChannel {
            id: id.into(),
            name: Some(format!("ch-{id}")),
            kind,
            position,
            parent_id: parent.map(|p| p.into()),
            topic: None,
            recipients: Vec::new(),
            last_message_id: None,
        }
    }

    #[test]
    fn channel_classification() {
        let text = channel("1", 0, 0, None);
        assert!(text.is_text());
        assert!(!text.is_voice());
        assert!(!text.is_category());
        assert_eq!(text.display_name(), "ch-1");
    }

    #[test]
    fn channels_grouped_by_category_position() {
        // Category B (pos 0) contains channel "b1" (pos 5); category A (pos 1)
        // contains "a1" (pos 0). Uncategorized "u" sits on top. The old sort
        // interleaved a1 before b1 because it ignored the parent category.
        let mut channels = vec![
            channel("a1", 0, 0, Some("catA")),
            channel("catA", 4, 1, None),
            channel("b1", 0, 5, Some("catB")),
            channel("catB", 4, 0, None),
            channel("u", 0, 9, None),
        ];
        sort_channels_discord_order(&mut channels);
        let ids: Vec<&str> = channels.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["u", "catB", "b1", "catA", "a1"]);
    }

    #[test]
    fn bucket_key_uses_major_parameter() {
        assert_eq!(
            DiscordRest::bucket_key("/channels/123/messages/456"),
            "channels/123"
        );
        assert_eq!(DiscordRest::bucket_key("/guilds/9/members"), "guilds/9");
    }
}

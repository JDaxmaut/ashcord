//! Minimal Discord REST client + background worker for the MVP.
//!
//! Scope: user identity (implicit via token), guilds, guild channels, recent
//! channel messages, and sending messages. Gateway/WebSocket real-time updates
//! and voice are the next step.
//!
//! Security: the token is held in memory and sent only to discord.com over TLS.
//! It is never logged by this module.

use crossbeam_channel::{Receiver, Sender};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::thread;
use std::time::Duration;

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
    pub author: DiscordUser,
    #[serde(default)]
    pub attachments: Vec<DiscordAttachment>,
}

pub struct DiscordRest {
    token: String,
    client: reqwest::blocking::Client,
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
        Ok(Self { token, client })
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let url = format!("{API_BASE}{path}");
        let resp = self
            .client
            .get(&url)
            .header(reqwest::header::AUTHORIZATION, &self.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .map_err(|e| format!("GET {path} failed: {e}"))?;
        parse_response(resp, path)
    }

    fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T, String> {
        let url = format!("{API_BASE}{path}");
        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, &self.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(body)
            .send()
            .map_err(|e| format!("POST {path} failed: {e}"))?;
        parse_response(resp, path)
    }

    /// POST a JSON body where Discord answers `204 No Content`.
    fn post_empty(&self, path: &str, body: &serde_json::Value) -> Result<(), String> {
        let url = format!("{API_BASE}{path}");
        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, &self.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(body)
            .send()
            .map_err(|e| format!("POST {path} failed: {e}"))?;
        empty_response(resp, path)
    }

    pub fn guilds(&self) -> Result<Vec<DiscordGuild>, String> {
        self.get_json("/users/@me/guilds")
    }

    pub fn channels(&self, guild_id: &str) -> Result<Vec<DiscordChannel>, String> {
        let mut channels: Vec<DiscordChannel> =
            self.get_json(&format!("/guilds/{guild_id}/channels"))?;
        channels.sort_by_key(|c| (c.kind == 4, c.position, c.id.clone()));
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
        let part = reqwest::blocking::multipart::Part::bytes(bytes).file_name(file_name);
        let form = reqwest::blocking::multipart::Form::new()
            .text(
                "payload_json",
                serde_json::json!({"content": content, "tts": false}).to_string(),
            )
            .part("files[0]", part);

        let url = format!("{API_BASE}/channels/{channel_id}/messages");
        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, &self.token)
            .multipart(form)
            .send()
            .map_err(|e| format!("POST /channels/{channel_id}/messages (upload) failed: {e}"))?;
        parse_response(resp, &format!("/channels/{channel_id}/messages"))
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
        self.delete_empty(&format!("/users/@me/relationships/{user_id}"))
    }

    fn put_empty(&self, path: &str) -> Result<(), String> {
        let url = format!("{API_BASE}{path}");
        let resp = self
            .client
            .put(&url)
            .header(reqwest::header::AUTHORIZATION, &self.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::CONTENT_LENGTH, "0")
            .send()
            .map_err(|e| format!("PUT {path} failed: {e}"))?;
        empty_response(resp, path)
    }

    fn delete_empty(&self, path: &str) -> Result<(), String> {
        let url = format!("{API_BASE}{path}");
        let resp = self
            .client
            .delete(&url)
            .header(reqwest::header::AUTHORIZATION, &self.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .map_err(|e| format!("DELETE {path} failed: {e}"))?;
        empty_response(resp, path)
    }

    pub fn create_dm(&self, recipient_id: &str) -> Result<DiscordChannel, String> {
        let body = serde_json::json!({ "recipient_id": recipient_id });
        self.post_json("/users/@me/channels", &body)
    }

    pub fn user_dm_channels(&self) -> Result<Vec<DiscordChannel>, String> {
        self.get_json("/users/@me/channels")
    }

    /// Send a friend request by Discord username (user accounts only).
    pub fn send_friend_request(&self, username: &str) -> Result<(), String> {
        let body = serde_json::json!({ "username": username });
        self.post_empty("/users/@me/relationships", &body)
    }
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
    SendMessageWithFile {
        channel_id: String,
        content: String,
        file_path: std::path::PathBuf,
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
    Friends(Vec<DiscordRelationship>),
    DmChannels(Vec<DiscordChannel>),
    DmOpened(DiscordChannel),
    FriendRequestSent(String),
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
                        RestCommand::SendMessageWithFile {
                            channel_id,
                            content,
                            file_path,
                        } => match rest.send_message_with_file(&channel_id, &content, &file_path) {
                            Ok(message) => RestEvent::MessageSent(message),
                            Err(e) => RestEvent::Error(e),
                        },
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

    #[test]
    fn channel_classification() {
        let text = DiscordChannel {
            id: "1".into(),
            name: Some("general".into()),
            kind: 0,
            position: 0,
            parent_id: None,
            recipients: Vec::new(),
            last_message_id: None,
        };
        assert!(text.is_text());
        assert!(!text.is_voice());
        assert!(!text.is_category());
        assert_eq!(text.display_name(), "general");
    }
}

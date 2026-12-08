//! Native Discord-like desktop UI (iced).
//!
//! Step A: Discord-style shell with mock data (server rail, channel sidebar,
//! chat feed, member list, user panel) plus working settings screens for
//! voice/noise suppression, appearance/themes, plugins, and account/token.
//!
//! Step B (in progress): real Discord text via REST; Gateway real-time is next.

use ashcord_core::gateway::{GatewayCommand, GatewayEvent, GatewayWorker};
use ashcord_core::rest::{RestCommand, RestEvent, RestWorker};
use ashcord_core::settings::{AppSettings, Density};
use ashcord_core::theme::{load_themes_dir, Theme};
use ashcord_core::AppPaths;
use ashcord_media::{AudioEngine, AudioLevel, MediaCommand, MediaEvent, NoiseSuppressionConfig};
use ashcord_plugins::PluginManager;
use iced::widget::{
    button, checkbox, column, container, pick_list, row, scrollable, slider, text, text_input,
    Space,
};
use iced::{Alignment, Border, Color, Element, Length, Padding, Subscription, Task};
use std::collections::HashMap;
use std::time::Duration;

// Palette aligned to ref.html (neutral dark + amber accent). Keep English UI.
const BG_RAIL: Color = Color::from_rgb(0.094, 0.094, 0.106); // rail
const BG_SIDEBAR: Color = Color::from_rgb(0.110, 0.110, 0.125); // channels/members
const BG_CHAT: Color = Color::from_rgb(0.125, 0.125, 0.141); // main
const BG_HEADER: Color = Color::from_rgb(0.110, 0.110, 0.125);
const BG_PANEL: Color = Color::from_rgb(0.102, 0.102, 0.114);
const BG_CARD: Color = Color::from_rgb(0.141, 0.141, 0.157);
const TEXT: Color = Color::from_rgb(0.929, 0.929, 0.937);
const MUTED: Color = Color::from_rgb(0.588, 0.588, 0.616);
const GREEN: Color = Color::from_rgb(0.290, 0.871, 0.502);
const BORDER: Color = Color::from_rgb(0.188, 0.188, 0.212);
const ACCENT: Color = Color::from_rgb(0.851, 0.467, 0.024); // amber accent from ref

pub struct AshcordApp {
    paths: AppPaths,
    settings: AppSettings,
    themes: Vec<Theme>,
    selected_theme: Option<String>,
    plugin_manager: PluginManager,
    audio: AudioEngine,
    level: AudioLevel,
    audio_status: String,
    screen: Screen,
    plugin_status: String,
    last_error: Option<String>,
    discord_status: String,

    themes_mtime: Option<std::time::SystemTime>,

    // Mock Discord state (step A).
    guilds: Vec<Guild>,
    selected_guild: usize,
    selected_channel: usize,
    draft: String,
    chat: Vec<ChatMessage>,
    members: Vec<Member>,
    friends: Vec<Friend>,
    dm_channels: Vec<Channel>,
    selected_dm_channel: Option<String>,
    mic_muted: bool,
    deafened: bool,
    home_selected: bool,

    // Account/login form (password never persisted).
    login_email: String,
    login_password: String,
    login_mfa: String,
    login_mfa_ticket: Option<String>,
    login_status: String,
    login_result_rx:
        Option<std::sync::mpsc::Receiver<Result<ashcord_core::discord::LoginResult, String>>>,

    // Real Discord REST/Gateway state (step B).
    rest: Option<RestWorker>,
    gateway: Option<GatewayWorker>,
    gateway_status: String,
    current_user_id: Option<String>,
    rest_status: String,
    real_mode: bool,
    channel_cache: HashMap<String, Vec<Channel>>,
    member_cache: HashMap<String, Vec<Member>>,

    // Simple image cache (avatars/icons/attachments). Downloaded in background.
    image_cache: HashMap<String, std::path::PathBuf>,
    image_inflight: std::collections::HashSet<String>,
    image_rx: std::sync::mpsc::Receiver<(String, Result<std::path::PathBuf, String>)>,
    image_tx: std::sync::mpsc::Sender<(String, Result<std::path::PathBuf, String>)>,

    // Local voice UI state (real Discord voice transport is next).
    active_voice_channel: Option<String>,
}

#[derive(Debug, Clone)]
struct Guild {
    id: String,
    tag: String,
    name: String,
    icon_url: Option<String>,
}

#[derive(Debug, Clone)]
struct Channel {
    id: String,
    name: String,
    topic: String,
    kind: ChannelKind,
}

#[derive(Debug, Clone, Copy)]
enum ChannelKind {
    Text,
    Voice,
}

#[derive(Debug, Clone)]
struct ChatAttachment {
    name: String,
    url: Option<String>,
    local_path: Option<std::path::PathBuf>,
    is_image: bool,
}

#[derive(Debug, Clone)]
struct ChatMessage {
    author: String,
    author_avatar_url: Option<String>,
    color: Color,
    text: String,
    time: String,
    attachments: Vec<ChatAttachment>,
}

#[derive(Debug, Clone)]
struct Member {
    name: String,
    status: &'static str,
    color: Color,
    avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
struct Friend {
    id: String,
    name: String,
    avatar_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Chat,
    VoiceSettings,
    Appearance,
    Plugins,
    Account,
}

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    SwitchScreen(Screen),
    // Chat shell.
    SelectHome,
    SelectGuild(usize),
    SelectChannel(usize),
    SelectDmChannel(String),
    OpenFriendDm(String),
    DraftChanged(String),
    SendDraft,
    AttachFile,
    RefreshDiscord,
    ToggleMicMute,
    ToggleDeafen,
    // Voice / noise.
    ToggleNoiseSuppression(bool),
    NoiseStrengthChanged(f32),
    GateChanged(f32),
    VadChanged(f32),
    ToggleMicTest(bool),
    // Appearance.
    ThemeSelected(String),
    DensitySelected(Density),
    ToggleHideNitro(bool),
    ToggleHideGifts(bool),
    ReloadThemes,
    // Plugins.
    ScanPlugins,
    TogglePlugin(String, bool),
    ReloadPlugin(String),
    SaveSettings,
    // Account.
    TokenChanged(String),
    SaveToken,
    ClearToken,
    ConnectDiscord,
    LoginEmailChanged(String),
    LoginPasswordChanged(String),
    LoginMfaChanged(String),
    DoPasswordLogin,
}

impl AshcordApp {
    pub fn new() -> (Self, Task<Message>) {
        let paths = AppPaths::discover().unwrap_or_else(|_| AppPaths {
            root: ".".into(),
            settings_file: "./settings.json".into(),
            themes_dir: "./themes".into(),
            plugins_dir: "./plugins".into(),
            logs_dir: "./logs".into(),
            cache_dir: "./cache".into(),
            images_cache_dir: "./cache/images".into(),
        });
        let settings = AppSettings::load(&paths.settings_file).unwrap_or_default();
        let mut themes = load_themes_dir(&paths.themes_dir);
        let default_path = paths.themes_dir.join("ashcord-dark.json");
        if !default_path.exists() {
            let _ = Theme::default().save_to_path(&default_path);
            themes = load_themes_dir(&paths.themes_dir);
        }
        let selected_theme = Some(settings.appearance.theme_name.clone());
        let plugin_manager = PluginManager::new(paths.plugins_dir.clone());
        let _ = plugin_manager.scan();

        let audio = AudioEngine::spawn(NoiseSuppressionConfig {
            enabled: settings.audio.noise_suppression_enabled,
            strength: settings.audio.noise_suppression_strength,
            gate_dbfs: settings.audio.noise_gate_dbfs,
            vad_threshold: settings.audio.vad_threshold,
        });

        let guilds = vec![
            Guild {
                id: "mock-0".to_string(),
                tag: "A".to_string(),
                name: "Ashcord".to_string(),
                icon_url: None,
            },
            Guild {
                id: "mock-1".to_string(),
                tag: "R".to_string(),
                name: "Rust".to_string(),
                icon_url: None,
            },
            Guild {
                id: "mock-2".to_string(),
                tag: "D".to_string(),
                name: "Dev".to_string(),
                icon_url: None,
            },
        ];
        let chat = vec![
            ChatMessage {
                author: "spikehd".into(),
                author_avatar_url: None,
                color: Color::from_rgb(0.35, 0.68, 1.0),
                text: "Dorion is a useful reference for plugin/theme/settings flows.".into(),
                time: "Today at 12:01".into(),
                attachments: Vec::new(),
            },
            ChatMessage {
                author: "ashcord".into(),
                author_avatar_url: None,
                color: Color::from_rgb(0.55, 0.86, 0.55),
                text: "Native Rust desktop shell (no Electron/WebView) with RNNoise noise suppression.".into(),
                time: "Today at 12:02".into(),
                attachments: Vec::new(),
            },
            ChatMessage {
                author: "you".into(),
                author_avatar_url: None,
                color: Color::from_rgb(0.96, 0.78, 0.45),
                text: "start".into(),
                time: "Today at 12:03".into(),
                attachments: Vec::new(),
            },
        ];
        let members = vec![
            Member {
                name: "ashcord".to_string(),
                status: "online",
                color: Color::from_rgb(0.55, 0.86, 0.55),
                avatar_url: None,
            },
            Member {
                name: "spikehd".to_string(),
                status: "online",
                color: Color::from_rgb(0.35, 0.68, 1.0),
                avatar_url: None,
            },
            Member {
                name: "you".to_string(),
                status: "online",
                color: Color::from_rgb(0.96, 0.78, 0.45),
                avatar_url: None,
            },
            Member {
                name: "NoiseBot".to_string(),
                status: "idle",
                color: Color::from_rgb(0.8, 0.8, 0.8),
                avatar_url: None,
            },
        ];

        let friends = vec![
            Friend {
                id: "mock-f1".to_string(),
                name: "spikehd".to_string(),
                avatar_url: None,
            },
            Friend {
                id: "mock-f2".to_string(),
                name: "friend.dev".to_string(),
                avatar_url: None,
            },
        ];

        let mtime = std::fs::metadata(&paths.themes_dir)
            .and_then(|m| m.modified())
            .ok();
        let token_present = settings.discord.token_present;

        let mut app = Self {
            paths,
            settings,
            themes,
            selected_theme,
            plugin_manager,
            audio,
            level: AudioLevel::default(),
            audio_status: "Mic test idle".to_string(),
            screen: Screen::Chat,
            plugin_status: String::new(),
            last_error: None,
            discord_status: if token_present {
                "Token saved locally; connecting to Discord...".to_string()
            } else {
                "Not logged in. Paste your token in Account.".to_string()
            },
            themes_mtime: mtime,
            guilds,
            selected_guild: 0,
            selected_channel: 0,
            draft: String::new(),
            chat,
            members,
            friends,
            dm_channels: Vec::new(),
            selected_dm_channel: None,
            mic_muted: false,
            deafened: false,
            home_selected: false,
            login_email: String::new(),
            login_password: String::new(),
            login_mfa: String::new(),
            login_mfa_ticket: None,
            login_status: "Not logged in. Use email/password or a token.".to_string(),
            login_result_rx: None,
            rest: None,
            gateway: None,
            gateway_status: "Gateway: not connected.".to_string(),
            current_user_id: None,
            rest_status: "Not connected.".to_string(),
            real_mode: false,
            channel_cache: HashMap::new(),
            member_cache: HashMap::new(),
            image_cache: HashMap::new(),
            image_inflight: std::collections::HashSet::new(),
            image_rx: {
                let (_tx, rx) = std::sync::mpsc::channel();
                rx
            },
            image_tx: {
                let (tx, _rx) = std::sync::mpsc::channel();
                tx
            },
            active_voice_channel: None,
        };
        // Fix image channel pair.
        let (img_tx, img_rx) = std::sync::mpsc::channel();
        app.image_tx = img_tx;
        app.image_rx = img_rx;
        app.restart_rest();
        (app, Task::none())
    }

    pub fn title(&self) -> String {
        "Ashcord".to_string()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        iced::time::every(Duration::from_millis(50)).map(|_| Message::Tick)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Tick => {
                while let Some(event) = self.audio.try_recv() {
                    match event {
                        MediaEvent::InputStarted {
                            device,
                            sample_rate,
                        } => {
                            self.audio_status = format!("Input: {device} @ {sample_rate} Hz");
                        }
                        MediaEvent::InputStopped => {
                            self.audio_status = "Mic test stopped".to_string();
                            self.level = AudioLevel::default();
                        }
                        MediaEvent::InputError(e) => {
                            self.audio_status = format!("Audio error: {e}");
                            self.last_error = Some(e);
                        }
                        MediaEvent::Level(level) => {
                            self.level = level;
                        }
                        MediaEvent::MicTestChunk { .. } => {}
                    }
                }

                // Theme hot-reload: poll the themes directory mtime and reload files.
                let current = std::fs::metadata(&self.paths.themes_dir)
                    .and_then(|m| m.modified())
                    .ok();
                if current != self.themes_mtime {
                    self.themes_mtime = current;
                    self.themes = load_themes_dir(&self.paths.themes_dir);
                }

                // Poll real Discord REST events (guilds/channels/messages).
                let events: Vec<RestEvent> = self
                    .rest
                    .as_ref()
                    .map(|worker| std::iter::from_fn(|| worker.try_recv()).collect())
                    .unwrap_or_default();
                for event in events {
                    self.handle_rest_event(event);
                }

                // Poll background password-login worker (keeps UI responsive).
                if let Some(rx) = self.login_result_rx.take() {
                    match rx.try_recv() {
                        Ok(result) => self.handle_login_result(result),
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            self.login_result_rx = Some(rx);
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            self.login_status = "Login worker stopped unexpectedly.".to_string();
                        }
                    }
                }

                // Poll Gateway events (real-time messages / voice state).
                let gw_events: Vec<GatewayEvent> = self
                    .gateway
                    .as_ref()
                    .map(|gw| std::iter::from_fn(|| gw.try_recv()).collect())
                    .unwrap_or_default();
                for ev in gw_events {
                    self.handle_gateway_event(ev);
                }

                // Download/cache avatars, guild icons and image attachments.
                self.poll_image_downloads();
                self.warm_message_images();
            }
            Message::SwitchScreen(screen) => self.screen = screen,
            Message::ToggleNoiseSuppression(enabled) => {
                self.settings.audio.noise_suppression_enabled = enabled;
                self.push_audio_config();
            }
            Message::NoiseStrengthChanged(v) => {
                self.settings.audio.noise_suppression_strength = v;
                self.push_audio_config();
            }
            Message::GateChanged(v) => {
                self.settings.audio.noise_gate_dbfs = v;
                self.push_audio_config();
            }
            Message::VadChanged(v) => {
                self.settings.audio.vad_threshold = v;
                self.push_audio_config();
            }
            Message::ToggleMicTest(enabled) => {
                self.settings.audio.mic_test_enabled = enabled;
                if let Err(e) = self.audio.send(MediaCommand::SetMicTest(enabled)) {
                    self.last_error = Some(e.to_string());
                }
                if enabled {
                    self.audio_status = "Starting mic test...".to_string();
                } else {
                    self.audio_status = "Mic test idle".to_string();
                    self.level = AudioLevel::default();
                }
            }
            Message::ThemeSelected(name) => {
                self.settings.appearance.theme_name = name.clone();
                self.selected_theme = Some(name);
                let _ = self.save_settings();
            }
            Message::DensitySelected(d) => {
                self.settings.appearance.density = d;
                let _ = self.save_settings();
            }
            Message::ToggleHideNitro(v) => {
                self.settings.appearance.hide_nitro_ads = v;
                let _ = self.save_settings();
            }
            Message::ToggleHideGifts(v) => {
                self.settings.appearance.hide_gift_button = v;
                let _ = self.save_settings();
            }
            Message::ReloadThemes => {
                self.themes = load_themes_dir(&self.paths.themes_dir);
                self.themes_mtime = std::fs::metadata(&self.paths.themes_dir)
                    .and_then(|m| m.modified())
                    .ok();
            }
            Message::ScanPlugins => match self.plugin_manager.scan() {
                Ok(n) => self.plugin_status = format!("Scanned {n} plugin(s)"),
                Err(e) => self.plugin_status = format!("Scan error: {e}"),
            },
            Message::TogglePlugin(id, enabled) => {
                match self.plugin_manager.set_enabled(&id, enabled) {
                    Ok(p) => self.plugin_status = format!("{}: {:?}", p.manifest.name, p.state),
                    Err(e) => self.plugin_status = format!("Plugin error: {e}"),
                }
            }
            Message::ReloadPlugin(id) => match self.plugin_manager.reload(&id) {
                Ok(p) => self.plugin_status = format!("Reloaded {}", p.manifest.name),
                Err(e) => self.plugin_status = format!("Reload error: {e}"),
            },
            Message::SaveSettings => {
                if let Err(e) = self.save_settings() {
                    self.last_error = Some(e.to_string());
                }
            }
            Message::TokenChanged(v) => {
                let trimmed = v.trim().to_string();
                self.settings.discord.token = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                };
                self.settings.discord.token_present = self.settings.discord.token.is_some();
                self.discord_status = if self.settings.discord.token_present {
                    "Token entered. Press Save to connect.".to_string()
                } else {
                    "No token saved.".to_string()
                };
            }
            Message::SaveToken => {
                self.settings.discord.token_present = self.settings.discord.token.is_some();
                match self.save_settings() {
                    Ok(()) => {
                        self.discord_status = if self.settings.discord.token_present {
                            "Token saved locally. Connecting to Discord...".to_string()
                        } else {
                            "No token saved.".to_string()
                        };
                        self.restart_rest();
                    }
                    Err(e) => self.last_error = Some(e.to_string()),
                }
            }
            Message::ClearToken => {
                self.settings.discord.token = None;
                self.settings.discord.token_present = false;
                self.discord_status = "Token cleared.".to_string();
                let _ = self.save_settings();
                self.restart_rest();
            }
            Message::ConnectDiscord => {
                if self.settings.discord.token_present {
                    self.discord_status = "Reconnecting to Discord...".to_string();
                    self.restart_rest();
                } else {
                    self.discord_status = "No token saved. Log in or paste a token.".to_string();
                }
            }
            Message::LoginEmailChanged(v) => self.login_email = v,
            Message::LoginPasswordChanged(v) => self.login_password = v,
            Message::LoginMfaChanged(v) => self.login_mfa = v,
            Message::DoPasswordLogin => {
                if self.login_result_rx.is_some() {
                    self.login_status = "Login already in progress...".to_string();
                } else {
                    let email = self.login_email.clone();
                    let password = self.login_password.clone();
                    let mfa = self.login_mfa.trim().to_string();
                    let ticket = self.login_mfa_ticket.clone();
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let mfa_arg = if mfa.is_empty() {
                            None
                        } else {
                            Some(mfa.as_str())
                        };
                        let result = ashcord_core::discord::DiscordClient::login_with_password(
                            &email,
                            &password,
                            mfa_arg,
                            ticket.as_deref(),
                        );
                        let _ = tx.send(result);
                    });
                    self.login_result_rx = Some(rx);
                    self.login_status = "Contacting Discord...".to_string();
                }
            }
            Message::SelectHome => {
                self.home_selected = true;
                if let Some(worker) = &self.rest {
                    let _ = worker.send(RestCommand::LoadFriends);
                    let _ = worker.send(RestCommand::LoadDmChannels);
                    self.rest_status = "Loading friends and DMs...".to_string();
                } else {
                    self.rest_status =
                        "Friends/DMs are available after Discord login (token).".to_string();
                }
            }
            Message::SelectGuild(i) => {
                self.home_selected = false;
                self.open_guild(i);
            }
            Message::SelectChannel(i) => self.open_channel(i),
            Message::SelectDmChannel(channel_id) => {
                self.home_selected = true;
                self.selected_dm_channel = Some(channel_id.clone());
                self.request_messages(&channel_id);
            }
            Message::OpenFriendDm(user_id) => {
                if let Some(worker) = &self.rest {
                    match worker.send(RestCommand::OpenDm {
                        recipient_id: user_id,
                    }) {
                        Ok(()) => self.rest_status = "Opening DM...".to_string(),
                        Err(e) => self.rest_status = e,
                    }
                } else {
                    self.rest_status = "Not connected to Discord REST.".to_string();
                }
            }
            Message::DraftChanged(s) => self.draft = s,
            Message::SendDraft => {
                let text = self.draft.trim().to_string();
                if text.is_empty() {
                    return Task::none();
                }
                if self.real_mode {
                    self.send_discord_message(text);
                } else {
                    self.chat.push(ChatMessage {
                        author: "you".into(),
                        author_avatar_url: None,
                        color: Color::from_rgb(0.96, 0.78, 0.45),
                        text,
                        time: "now".into(),
                        attachments: Vec::new(),
                    });
                    self.draft.clear();
                }
            }
            Message::AttachFile => {
                if let Some(path) = rfd::FileDialog::new().pick_file() {
                    if self.real_mode {
                        self.send_discord_file(path);
                    } else {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("file")
                            .to_string();
                        let is_image = is_image_path(&path);
                        self.chat.push(ChatMessage {
                            author: "you".into(),
                            author_avatar_url: None,
                            color: Color::from_rgb(0.96, 0.78, 0.45),
                            text: format!("Attached file: {name}"),
                            time: "now".into(),
                            attachments: vec![ChatAttachment {
                                name,
                                url: None,
                                local_path: Some(path),
                                is_image,
                            }],
                        });
                    }
                }
            }
            Message::RefreshDiscord => {
                if let Some(worker) = &self.rest {
                    if self.home_selected {
                        let _ = worker.send(RestCommand::LoadFriends);
                        self.rest_status = "Refreshing friends...".to_string();
                    } else if worker.send(RestCommand::LoadGuilds).is_ok() {
                        self.rest_status = "Refreshing servers...".to_string();
                    }
                } else {
                    self.restart_rest();
                }
            }
            Message::ToggleMicMute => self.mic_muted = !self.mic_muted,
            Message::ToggleDeafen => {
                self.deafened = !self.deafened;
                if self.deafened {
                    self.mic_muted = true;
                }
            }
        }
        Task::none()
    }

    fn handle_login_result(&mut self, result: Result<ashcord_core::discord::LoginResult, String>) {
        match result {
            Ok(outcome) => {
                if let Some(token) = outcome.token {
                    self.settings.discord.token = Some(token);
                    self.settings.discord.token_present = true;
                    self.login_password.clear();
                    self.login_mfa.clear();
                    self.login_mfa_ticket = None;
                    let _ = self.save_settings();
                    self.login_status = "Login successful. Loading Discord servers...".to_string();
                    self.discord_status = "Logged in (token saved, not connected).".to_string();
                    self.restart_rest();
                } else if outcome.mfa_required {
                    self.login_mfa_ticket = outcome.mfa_ticket.clone();
                    self.login_status = outcome.message;
                } else {
                    self.login_status = outcome.message;
                }
            }
            Err(e) => self.login_status = e,
        }
    }

    fn restart_rest(&mut self) {
        self.rest = None;
        self.gateway = None;
        self.real_mode = false;
        self.member_cache.clear();
        self.friends.clear();
        self.dm_channels.clear();
        self.selected_dm_channel = None;
        self.channel_cache.clear();
        self.current_user_id = None;

        let token = self
            .settings
            .discord
            .token
            .clone()
            .filter(|t| !t.trim().is_empty());
        let Some(token) = token else {
            self.rest_status = "No token: showing mock data.".to_string();
            self.gateway_status = "Gateway: not connected.".to_string();
            return;
        };

        match RestWorker::spawn(token.clone()) {
            Ok(worker) => {
                if worker.send(RestCommand::LoadGuilds).is_ok() {
                    self.rest_status = "Loading Discord servers...".to_string();
                }
                self.rest = Some(worker);
                self.discord_status = "Connecting to Discord REST...".to_string();
            }
            Err(e) => {
                self.rest_status = e.clone();
                self.last_error = Some(e);
            }
        }

        // Start Gateway for real-time messages/presence/voice state signaling.
        self.gateway = Some(GatewayWorker::spawn(token));
        self.gateway_status = "Gateway: connecting...".to_string();
    }

    fn open_guild(&mut self, index: usize) {
        if self.guilds.is_empty() {
            return;
        }
        let index = index.min(self.guilds.len() - 1);
        self.selected_guild = index;
        self.selected_channel = 0;
        if !self.real_mode {
            return;
        }

        let guild_id = self.guilds[index].id.clone();
        self.load_members(&guild_id);
        if let Some(channels) = self.channel_cache.get(&guild_id).cloned() {
            if let Some(pos) = channels
                .iter()
                .position(|c| matches!(c.kind, ChannelKind::Text))
            {
                self.selected_channel = pos;
                self.request_messages(&channels[pos].id);
            }
        } else {
            self.load_channels(&guild_id);
        }
    }

    fn open_channel(&mut self, index: usize) {
        self.selected_channel = index;
        if let Some(channel) = self.channels_for_guild().get(index).cloned() {
            match channel.kind {
                ChannelKind::Text => {
                    if self.real_mode {
                        self.request_messages(&channel.id);
                    }
                }
                ChannelKind::Voice => {
                    let was_same =
                        self.active_voice_channel.as_deref() == Some(channel.id.as_str());
                    if was_same {
                        let gid = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                        if let (Some(gw), Some(guild_id)) = (&self.gateway, gid) {
                            let _ = gw.send(GatewayCommand::LeaveVoice { guild_id });
                        }
                        self.active_voice_channel = None;
                        let _ = self.audio.send(MediaCommand::SetMicTest(false));
                        let _ = self.audio.send(MediaCommand::StopInput);
                        self.rest_status = format!("Left voice channel: #{}", channel.name);
                        self.audio_status = "Voice left (local).".to_string();
                    } else {
                        self.active_voice_channel = Some(channel.id.clone());
                        // Send Discord voice state update over Gateway (required for real join/signaling).
                        let gid = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                        if let (Some(gw), Some(guild_id)) = (&self.gateway, gid) {
                            let _ = gw.send(GatewayCommand::JoinVoice {
                                guild_id,
                                channel_id: channel.id.clone(),
                                self_mute: self.mic_muted,
                                self_deaf: self.deafened,
                            });
                            self.rest_status = format!("Joining voice channel: #{} (signaling sent; media transport pending)", channel.name);
                        } else {
                            self.rest_status = format!(
                                "Joined voice channel (local UI): #{} — Gateway not connected",
                                channel.name
                            );
                        }
                        // Start local mic capture/test so user can verify mic/noise suppression in a voice context.
                        if let Err(e) = self.audio.send(MediaCommand::StartInput) {
                            self.last_error = Some(e.to_string());
                        } else if let Err(e) = self.audio.send(MediaCommand::SetMicTest(true)) {
                            self.last_error = Some(e.to_string());
                        } else {
                            self.audio_status = "Voice (local): mic capture active".to_string();
                        }
                    }
                }
            }
        }
    }

    fn load_channels(&self, guild_id: &str) {
        if let Some(worker) = &self.rest {
            let _ = worker.send(RestCommand::LoadChannels {
                guild_id: guild_id.to_string(),
            });
        }
    }

    fn load_members(&mut self, guild_id: &str) {
        if let Some(cached) = self.member_cache.get(guild_id) {
            self.members = cached.clone();
        }
        if let Some(worker) = &self.rest {
            let _ = worker.send(RestCommand::LoadMembers {
                guild_id: guild_id.to_string(),
            });
        }
    }

    fn request_messages(&self, channel_id: &str) {
        if let Some(worker) = &self.rest {
            let _ = worker.send(RestCommand::LoadMessages {
                channel_id: channel_id.to_string(),
            });
        }
    }

    fn selected_text_channel_id(&self) -> Option<String> {
        if self.home_selected {
            return self.selected_dm_channel.clone();
        }
        let channel = self
            .channels_for_guild()
            .get(self.selected_channel)
            .cloned()?;
        if matches!(channel.kind, ChannelKind::Text) {
            Some(channel.id)
        } else {
            None
        }
    }

    fn send_discord_message(&mut self, content: String) {
        let Some(channel_id) = self.selected_text_channel_id() else {
            self.rest_status = if self.home_selected {
                "Select a DM first.".to_string()
            } else {
                "Select a text channel first.".to_string()
            };
            return;
        };
        let Some(worker) = &self.rest else {
            self.rest_status = "Not connected to Discord REST.".to_string();
            return;
        };
        match worker.send(RestCommand::SendMessage {
            channel_id,
            content,
        }) {
            Ok(()) => {
                self.draft.clear();
                self.rest_status = "Sending message...".to_string();
            }
            Err(e) => self.rest_status = e,
        }
    }

    fn send_discord_file(&mut self, path: std::path::PathBuf) {
        let Some(channel_id) = self.selected_text_channel_id() else {
            self.rest_status = if self.home_selected {
                "Select a DM first.".to_string()
            } else {
                "Select a text channel first.".to_string()
            };
            return;
        };
        let Some(worker) = &self.rest else {
            self.rest_status = "Not connected to Discord REST.".to_string();
            return;
        };
        let content = self.draft.trim().to_string();
        match worker.send(RestCommand::SendMessageWithFile {
            channel_id,
            content,
            file_path: path,
        }) {
            Ok(()) => {
                self.draft.clear();
                self.rest_status = "Uploading file...".to_string();
            }
            Err(e) => self.rest_status = e,
        }
    }

    fn handle_gateway_event(&mut self, event: GatewayEvent) {
        match event {
            GatewayEvent::Connected => {
                self.gateway_status = "Gateway: connected (waiting for READY)...".to_string();
            }
            GatewayEvent::Ready { user_id } => {
                self.current_user_id = user_id;
                self.gateway_status = "Gateway: ready (real-time on)".to_string();
            }
            GatewayEvent::Disconnected(e) => {
                self.gateway_status = format!("Gateway disconnected: {e}");
            }
            GatewayEvent::Error(e) => {
                self.gateway_status = format!("Gateway error: {e}");
            }
            GatewayEvent::MessageCreate {
                channel_id,
                message,
            } => {
                let selected_id = if self.home_selected {
                    self.selected_dm_channel.clone()
                } else {
                    self.channels_for_guild()
                        .get(self.selected_channel)
                        .map(|c| c.id.clone())
                };
                if selected_id.as_deref() == Some(channel_id.as_str()) {
                    self.chat.push(ChatMessage {
                        author: message.author.display_name().to_string(),
                        author_avatar_url: message.author.avatar_url(),
                        color: user_color(&message.author.id),
                        text: message.content,
                        time: message_time(&message.timestamp),
                        attachments: message
                            .attachments
                            .into_iter()
                            .map(|a| ChatAttachment {
                                name: a.filename.clone(),
                                is_image: a.is_image(),
                                url: a.download_url().map(|s| s.to_string()),
                                local_path: None,
                            })
                            .collect(),
                    });
                }
            }
            GatewayEvent::VoiceStateUpdate {
                guild_id,
                channel_id,
                user_id,
            } => {
                // If we joined/left, keep local indicator roughly in sync.
                if let (Some(me), Some(uid)) = (self.current_user_id.as_deref(), user_id.as_deref())
                {
                    if me == uid {
                        if let Some(gid) = guild_id {
                            let selected_guild_id =
                                self.guilds.get(self.selected_guild).map(|g| g.id.as_str());
                            if selected_guild_id == Some(gid.as_str()) {
                                self.active_voice_channel = channel_id;
                            }
                        }
                    }
                }
            }
            GatewayEvent::VoiceServerUpdate {
                guild_id, endpoint, ..
            } => {
                let selected_guild_id = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                if selected_guild_id.as_deref() == Some(guild_id.as_str()) {
                    self.rest_status = match endpoint {
                        Some(ep) => format!("Voice server update received ({ep}). Media transport not implemented yet."),
                        None => "Voice server update received (no endpoint).".to_string(),
                    };
                }
            }
        }
    }

    fn handle_rest_event(&mut self, event: RestEvent) {
        match event {
            RestEvent::Guilds(guilds) => {
                self.real_mode = true;
                self.channel_cache.clear();
                self.member_cache.clear();
                self.guilds = guilds
                    .into_iter()
                    .map(|g| {
                        let tag = g
                            .name
                            .chars()
                            .next()
                            .map(|c| c.to_uppercase().to_string())
                            .unwrap_or_else(|| "?".to_string());
                        Guild {
                            icon_url: g.icon_url(),
                            id: g.id,
                            tag,
                            name: g.name,
                        }
                    })
                    .collect();
                let count = self.guilds.len();
                self.rest_status = format!("Connected: {count} server(s)");
                self.discord_status = format!("Discord REST connected ({count} servers).");
                if let Some(worker) = &self.rest {
                    let _ = worker.send(RestCommand::LoadFriends);
                }
                if !self.home_selected {
                    self.open_guild(0);
                }
            }
            RestEvent::Channels { guild_id, channels } => {
                let ui_channels: Vec<Channel> = channels
                    .into_iter()
                    .filter(|c| c.is_text() || c.is_voice())
                    .map(|c| {
                        let name = c.display_name().to_string();
                        let kind = if c.is_text() {
                            ChannelKind::Text
                        } else {
                            ChannelKind::Voice
                        };
                        Channel {
                            id: c.id,
                            name,
                            topic: String::new(),
                            kind,
                        }
                    })
                    .collect();
                self.channel_cache
                    .insert(guild_id.clone(), ui_channels.clone());

                let selected_id = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                if selected_id.as_deref() == Some(guild_id.as_str()) {
                    if let Some(pos) = ui_channels
                        .iter()
                        .position(|c| matches!(c.kind, ChannelKind::Text))
                    {
                        self.selected_channel = pos;
                        self.request_messages(&ui_channels[pos].id);
                    }
                }
            }
            RestEvent::Members { guild_id, members } => {
                let ui_members: Vec<Member> = members
                    .into_iter()
                    .map(|m| {
                        let name = m.display_name();
                        let color = user_color(&m.id());
                        Member {
                            name,
                            status: "member",
                            color,
                            avatar_url: m.user.as_ref().and_then(|u| u.avatar_url()),
                        }
                    })
                    .collect();
                self.member_cache
                    .insert(guild_id.clone(), ui_members.clone());
                let selected_id = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                if selected_id.as_deref() == Some(guild_id.as_str()) {
                    self.members = ui_members;
                }
            }
            RestEvent::Friends(friends) => {
                self.friends = friends
                    .into_iter()
                    .map(|f| Friend {
                        id: f.user.as_ref().map(|u| u.id.clone()).unwrap_or_default(),
                        name: f.display_name(),
                        avatar_url: f.user.as_ref().and_then(|u| u.avatar_url()),
                    })
                    .collect();
                if self.home_selected {
                    self.rest_status = format!("Loaded {} friend(s)", self.friends.len());
                    if let Some(worker) = &self.rest {
                        let _ = worker.send(RestCommand::LoadDmChannels);
                    }
                }
            }
            RestEvent::DmChannels(channels) => {
                self.dm_channels = channels
                    .into_iter()
                    .filter(|c| c.is_dm())
                    .map(|c| Channel {
                        name: c.display_name().to_string(),
                        id: c.id,
                        topic: "Direct message".to_string(),
                        kind: ChannelKind::Text,
                    })
                    .collect();
                if self.home_selected && self.selected_dm_channel.is_none() {
                    if let Some(first) = self.dm_channels.first() {
                        self.selected_dm_channel = Some(first.id.clone());
                        self.request_messages(&first.id);
                    }
                }
            }
            RestEvent::DmOpened(channel) => {
                let ch = Channel {
                    id: channel.id.clone(),
                    name: channel.display_name().to_string(),
                    topic: "Direct message".to_string(),
                    kind: ChannelKind::Text,
                };
                if !self.dm_channels.iter().any(|c| c.id == ch.id) {
                    self.dm_channels.insert(0, ch.clone());
                }
                self.home_selected = true;
                self.selected_dm_channel = Some(ch.id.clone());
                self.request_messages(&ch.id);
                self.rest_status = format!("Opened DM: {}", ch.name);
            }
            RestEvent::Messages {
                channel_id,
                messages,
            } => {
                let selected_id = if self.home_selected {
                    self.selected_dm_channel.clone()
                } else {
                    self.channels_for_guild()
                        .get(self.selected_channel)
                        .map(|c| c.id.clone())
                };
                if selected_id.as_deref() == Some(channel_id.as_str()) {
                    self.chat = messages
                        .into_iter()
                        .map(|m| ChatMessage {
                            author: m.author.display_name().to_string(),
                            author_avatar_url: m.author.avatar_url(),
                            color: user_color(&m.author.id),
                            text: m.content,
                            time: message_time(&m.timestamp),
                            attachments: m
                                .attachments
                                .into_iter()
                                .map(|a| ChatAttachment {
                                    name: a.filename.clone(),
                                    is_image: a.is_image(),
                                    url: a.download_url().map(|s| s.to_string()),
                                    local_path: None,
                                })
                                .collect(),
                        })
                        .collect();
                    self.rest_status = format!("Loaded {} message(s)", self.chat.len());
                }
            }
            RestEvent::MessageSent(message) => {
                let selected_id = if self.home_selected {
                    self.selected_dm_channel.clone()
                } else {
                    self.channels_for_guild()
                        .get(self.selected_channel)
                        .map(|c| c.id.clone())
                };
                if selected_id.as_deref() == Some(message.channel_id.as_str()) {
                    self.chat.push(ChatMessage {
                        author: message.author.display_name().to_string(),
                        author_avatar_url: message.author.avatar_url(),
                        color: user_color(&message.author.id),
                        text: message.content,
                        time: message_time(&message.timestamp),
                        attachments: message
                            .attachments
                            .into_iter()
                            .map(|a| ChatAttachment {
                                name: a.filename.clone(),
                                is_image: a.is_image(),
                                url: a.download_url().map(|s| s.to_string()),
                                local_path: None,
                            })
                            .collect(),
                    });
                }
                self.rest_status = "Message sent.".to_string();
            }
            RestEvent::Error(e) => {
                if e.contains("401") || e.contains("Unauthorized") {
                    self.real_mode = false;
                    self.member_cache.clear();
                    self.friends.clear();
                    self.discord_status =
                        "Token rejected by Discord (401). Log in again or paste a fresh token."
                            .to_string();
                    self.rest_status = self.discord_status.clone();
                } else {
                    self.rest_status = e.clone();
                }
                self.last_error = Some(e);
            }
        }
    }

    fn push_audio_config(&mut self) {
        let cfg = NoiseSuppressionConfig {
            enabled: self.settings.audio.noise_suppression_enabled,
            strength: self.settings.audio.noise_suppression_strength,
            gate_dbfs: self.settings.audio.noise_gate_dbfs,
            vad_threshold: self.settings.audio.vad_threshold,
        };
        if let Err(e) = self.audio.send(MediaCommand::SetConfig(cfg)) {
            self.last_error = Some(e.to_string());
        }
        let _ = self.save_settings();
    }

    fn save_settings(&self) -> ashcord_core::Result<()> {
        self.settings.save(&self.paths.settings_file)
    }

    fn poll_image_downloads(&mut self) {
        while let Ok((url, result)) = self.image_rx.try_recv() {
            self.image_inflight.remove(&url);
            if let Ok(path) = result {
                self.image_cache.insert(url, path);
            }
        }
    }

    fn ensure_image_cached(&mut self, url: &str) {
        if url.is_empty() || self.image_cache.contains_key(url) || self.image_inflight.contains(url)
        {
            return;
        }
        // Check disk cache first.
        let file_name = format!("{:016x}", fnv1a64(url));
        let ext = image_ext_from_url(url).unwrap_or("bin");
        let path = self
            .paths
            .images_cache_dir
            .join(format!("{file_name}.{ext}"));
        if path.exists() {
            self.image_cache.insert(url.to_string(), path);
            return;
        }

        self.image_inflight.insert(url.to_string());
        let tx = self.image_tx.clone();
        let url_owned = url.to_string();
        std::thread::spawn(move || {
            let result = (|| -> Result<std::path::PathBuf, String> {
                let client = reqwest::blocking::Client::builder()
                    .user_agent("Ashcord/0.1")
                    .timeout(std::time::Duration::from_secs(20))
                    .build()
                    .map_err(|e| e.to_string())?;
                let resp = client.get(&url_owned).send().map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status()));
                }
                let bytes = resp.bytes().map_err(|e| e.to_string())?;
                std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
                Ok(path)
            })();
            let _ = tx.send((url_owned, result));
        });
    }

    fn cached_image_path(&self, url: &str) -> Option<std::path::PathBuf> {
        self.image_cache.get(url).cloned()
    }

    fn warm_message_images(&mut self) {
        let urls: Vec<String> = self
            .chat
            .iter()
            .flat_map(|m| {
                let mut v = Vec::new();
                if let Some(u) = &m.author_avatar_url {
                    v.push(u.clone());
                }
                for a in &m.attachments {
                    if a.is_image {
                        if let Some(u) = &a.url {
                            v.push(u.clone());
                        }
                    }
                }
                v
            })
            .collect();
        for url in urls {
            self.ensure_image_cached(&url);
        }
        // guild icons / member avatars / friend avatars
        let mut more = Vec::new();
        for g in &self.guilds {
            if let Some(u) = &g.icon_url {
                more.push(u.clone());
            }
        }
        for m in &self.members {
            if let Some(u) = &m.avatar_url {
                more.push(u.clone());
            }
        }
        for f in &self.friends {
            if let Some(u) = &f.avatar_url {
                more.push(u.clone());
            }
        }
        for url in more {
            self.ensure_image_cached(&url);
        }
    }

    fn avatar_view<'a>(
        &self,
        name: &str,
        url: Option<&str>,
        size: f32,
        color: Color,
    ) -> Element<'a, Message> {
        if let Some(u) = url {
            if let Some(path) = self.cached_image_path(u) {
                return container(
                    iced::widget::image(iced::widget::image::Handle::from_path(path))
                        .width(Length::Fixed(size))
                        .height(Length::Fixed(size)),
                )
                .width(Length::Fixed(size))
                .height(Length::Fixed(size))
                .style(move |_| container::Style {
                    border: Border {
                        radius: (size / 2.0).into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into();
            }
        }
        let initial = name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        container(
            text(initial)
                .size((size * 0.42).max(10.0))
                .color(Color::WHITE),
        )
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .center_x(Length::Fixed(size))
        .center_y(Length::Fixed(size))
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(Color { a: 1.0, ..color })),
            border: Border {
                radius: (size / 2.0).into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
    }

    fn channels_for_guild(&self) -> Vec<Channel> {
        if self.real_mode {
            return self
                .guilds
                .get(self.selected_guild)
                .and_then(|g| self.channel_cache.get(&g.id))
                .cloned()
                .unwrap_or_default();
        }
        match self.selected_guild {
            0 => vec![
                Channel {
                    id: "mock-0-general".into(),
                    name: "general".into(),
                    topic: "Project chat and general discussion".into(),
                    kind: ChannelKind::Text,
                },
                Channel {
                    id: "mock-0-dev".into(),
                    name: "dev".into(),
                    topic: "Native client development".into(),
                    kind: ChannelKind::Text,
                },
                Channel {
                    id: "mock-0-voice".into(),
                    name: "voice".into(),
                    topic: "Voice lounge".into(),
                    kind: ChannelKind::Voice,
                },
            ],
            1 => vec![
                Channel {
                    id: "mock-1-help".into(),
                    name: "rust-help".into(),
                    topic: "Ask Rust questions".into(),
                    kind: ChannelKind::Text,
                },
                Channel {
                    id: "mock-1-showcase".into(),
                    name: "showcase".into(),
                    topic: "Show what you built".into(),
                    kind: ChannelKind::Text,
                },
            ],
            _ => vec![Channel {
                id: "mock-2-random".into(),
                name: "random".into(),
                topic: "Off-topic".into(),
                kind: ChannelKind::Text,
            }],
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        if self.screen == Screen::Chat {
            self.view_discord_shell()
        } else {
            self.view_settings_shell()
        }
    }

    // ----- Discord-like shell -------------------------------------------------

    fn view_discord_shell(&self) -> Element<'_, Message> {
        let tab = |label: &'static str, active: bool, target: Screen| {
            button(
                text(label)
                    .size(12)
                    .color(if active { Color::WHITE } else { MUTED }),
            )
            .on_press(Message::SwitchScreen(target))
            .padding([6, 12])
            .style(if active {
                button::primary
            } else {
                button::secondary
            })
        };

        let topbar = container(
            row![
                row![text("ASHCORD").size(11).color(ACCENT),],
                Space::with_width(Length::Fill),
                row![
                    tab("Chat", true, Screen::Chat),
                    tab("Sound", false, Screen::VoiceSettings),
                    tab("Plugins", false, Screen::Plugins),
                ]
                .spacing(4),
                Space::with_width(Length::Fill),
                text(self.gateway_status.clone()).size(10).color(MUTED),
                Space::with_width(8),
                button(text("Friends").size(12).color(TEXT))
                    .on_press(Message::SelectHome)
                    .padding([6, 12])
                    .style(button::secondary),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_RAIL)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        });

        let layout = row![
            self.view_server_rail(),
            self.view_channel_sidebar(),
            self.view_main_chat(),
            self.view_members(),
        ]
        .spacing(0);

        container(column![topbar, layout].spacing(0))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_CHAT)),
                ..Default::default()
            })
            .into()
    }

    fn view_server_rail(&self) -> Element<'_, Message> {
        let mut col = column![].spacing(8).padding(8).align_x(Alignment::Center);
        col = col.push(
            button(text("DM").size(12).color(if self.home_selected {
                Color::WHITE
            } else {
                TEXT
            }))
            .on_press(Message::SelectHome)
            .width(44)
            .height(44)
            .style(if self.home_selected {
                button::primary
            } else {
                button::secondary
            }),
        );
        col = col.push(
            container(Space::with_height(1))
                .width(32)
                .height(1)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(BORDER)),
                    ..Default::default()
                }),
        );

        for (i, g) in self.guilds.iter().enumerate() {
            let selected = !self.home_selected && i == self.selected_guild;
            let content: Element<'_, Message> = if let Some(url) = &g.icon_url {
                if let Some(path) = self.cached_image_path(url) {
                    container(
                        iced::widget::image(iced::widget::image::Handle::from_path(path))
                            .width(Length::Fixed(40.0))
                            .height(Length::Fixed(40.0)),
                    )
                    .width(Length::Fixed(40.0))
                    .height(Length::Fixed(40.0))
                    .into()
                } else {
                    text(g.tag.clone())
                        .size(16)
                        .color(if selected { Color::WHITE } else { TEXT })
                        .into()
                }
            } else {
                text(g.tag.clone())
                    .size(16)
                    .color(if selected { Color::WHITE } else { TEXT })
                    .into()
            };
            let btn = button(
                container(content)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill),
            )
            .on_press(Message::SelectGuild(i))
            .width(44)
            .height(44)
            .style(if selected {
                button::primary
            } else {
                button::secondary
            });
            col = col.push(btn);
        }

        let top = scrollable(col).height(Length::Fill);

        let bottom = column![
            button(text("+").size(20).color(TEXT))
                .on_press(Message::ScanPlugins)
                .width(44)
                .height(44)
                .style(button::secondary),
            button(text("?").size(18).color(TEXT))
                .on_press(Message::SwitchScreen(Screen::Account))
                .width(44)
                .height(44)
                .style(button::secondary),
        ]
        .spacing(8)
        .padding(8)
        .align_x(Alignment::Center);

        container(column![top, bottom].spacing(0))
            .width(64)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_RAIL)),
                ..Default::default()
            })
            .into()
    }

    fn view_channel_sidebar(&self) -> Element<'_, Message> {
        if self.home_selected {
            return self.view_friends_sidebar();
        }

        let guild_name = self
            .guilds
            .get(self.selected_guild)
            .map(|g| g.name.as_str())
            .unwrap_or("Ashcord");

        let mut channels_col = column![
            row![
                self.avatar_view(
                    guild_name,
                    self.guilds
                        .get(self.selected_guild)
                        .and_then(|g| g.icon_url.as_deref()),
                    22.0,
                    ACCENT
                ),
                text(guild_name).size(16).color(TEXT),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            Space::with_height(4),
            text("CHANNELS").size(11).color(MUTED),
        ]
        .spacing(4)
        .padding(10);

        let channels = self.channels_for_guild();
        for (i, ch) in channels.iter().enumerate() {
            let selected = i == self.selected_channel;
            let is_voice = matches!(ch.kind, ChannelKind::Voice);
            let is_active_voice =
                is_voice && self.active_voice_channel.as_deref() == Some(ch.id.as_str());
            let prefix = if is_voice { "~" } else { "#" };
            let label = format!("{prefix} {}", ch.name);
            let row_content = if is_voice {
                row![
                    text(label).size(14).color(if selected || is_active_voice {
                        Color::WHITE
                    } else {
                        TEXT
                    }),
                    Space::with_width(Length::Fill),
                    text(if is_active_voice { "leave" } else { "join" })
                        .size(10)
                        .color(if is_active_voice { GREEN } else { MUTED }),
                ]
                .align_y(Alignment::Center)
            } else {
                row![text(label)
                    .size(14)
                    .color(if selected { Color::WHITE } else { TEXT })]
                .align_y(Alignment::Center)
            };
            channels_col = channels_col.push(
                button(row_content)
                    .on_press(Message::SelectChannel(i))
                    .width(Length::Fill)
                    .padding([6, 8])
                    .style(if selected || is_active_voice {
                        button::primary
                    } else {
                        button::secondary
                    }),
            );
        }

        let ns = if self.settings.audio.noise_suppression_enabled {
            "NS ON"
        } else {
            "NS OFF"
        };
        let mic_label = if self.mic_muted { "Unmute" } else { "Mute" };
        let def_label = if self.deafened { "Undeafen" } else { "Deafen" };

        let user_panel = container(
            column![
                row![
                    text("you").size(14).color(TEXT),
                    Space::with_width(Length::Fill),
                    text(ns)
                        .size(11)
                        .color(if self.settings.audio.noise_suppression_enabled {
                            GREEN
                        } else {
                            MUTED
                        }),
                ]
                .align_y(Alignment::Center),
                text("online").size(11).color(MUTED),
                row![
                    button(text(mic_label).size(11).color(TEXT))
                        .on_press(Message::ToggleMicMute)
                        .padding([4, 6])
                        .style(button::secondary),
                    button(text(def_label).size(11).color(TEXT))
                        .on_press(Message::ToggleDeafen)
                        .padding([4, 6])
                        .style(button::secondary),
                    button(text("Settings").size(11).color(TEXT))
                        .on_press(Message::SwitchScreen(Screen::VoiceSettings))
                        .padding([4, 6])
                        .style(button::secondary),
                ]
                .spacing(4),
            ]
            .spacing(4),
        )
        .padding(8)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_PANEL)),
            ..Default::default()
        });

        let body = scrollable(channels_col).height(Length::Fill);
        container(column![body, user_panel].spacing(0))
            .width(232)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_SIDEBAR)),
                ..Default::default()
            })
            .into()
    }

    fn view_friends_sidebar(&self) -> Element<'_, Message> {
        let mut col = column![
            text("Direct Messages").size(16).color(TEXT),
            Space::with_height(6)
        ]
        .spacing(6)
        .padding(10);

        if !self.dm_channels.is_empty() {
            col = col.push(text("DM CHANNELS").size(11).color(MUTED));
            for dm in &self.dm_channels {
                let selected = self.selected_dm_channel.as_deref() == Some(dm.id.as_str());
                col = col.push(
                    button(text(dm.name.clone()).size(13).color(if selected {
                        Color::WHITE
                    } else {
                        TEXT
                    }))
                    .on_press(Message::SelectDmChannel(dm.id.clone()))
                    .width(Length::Fill)
                    .padding([6, 8])
                    .style(if selected {
                        button::primary
                    } else {
                        button::secondary
                    }),
                );
            }
            col = col.push(Space::with_height(8));
        }

        col = col.push(text("FRIENDS").size(11).color(MUTED));
        if self.friends.is_empty() {
            col = col.push(text("No friends loaded.").size(12).color(MUTED));
            col = col.push(
                text("Log in with a Discord user token, then press DM.")
                    .size(11)
                    .color(MUTED),
            );
        } else {
            for f in &self.friends {
                let avatar = self.avatar_view(
                    &f.name,
                    f.avatar_url.as_deref(),
                    24.0,
                    Color::from_rgb(0.45, 0.55, 0.75),
                );
                col = col.push(
                    button(
                        row![avatar, text(f.name.clone()).size(13).color(TEXT)]
                            .spacing(8)
                            .align_y(Alignment::Center),
                    )
                    .on_press(Message::OpenFriendDm(f.id.clone()))
                    .width(Length::Fill)
                    .padding([6, 8])
                    .style(button::secondary),
                );
            }
        }

        let user_panel = container(
            column![
                row![
                    text("you").size(14).color(TEXT),
                    Space::with_width(Length::Fill),
                    text(if self.settings.audio.noise_suppression_enabled {
                        "NS ON"
                    } else {
                        "NS OFF"
                    })
                    .size(11)
                    .color(if self.settings.audio.noise_suppression_enabled {
                        GREEN
                    } else {
                        MUTED
                    }),
                ]
                .align_y(Alignment::Center),
                button(text("Settings").size(11).color(TEXT))
                    .on_press(Message::SwitchScreen(Screen::VoiceSettings))
                    .padding([4, 6])
                    .style(button::secondary),
            ]
            .spacing(4),
        )
        .padding(8)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_PANEL)),
            ..Default::default()
        });

        container(column![scrollable(col).height(Length::Fill), user_panel].spacing(0))
            .width(232)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_SIDEBAR)),
                ..Default::default()
            })
            .into()
    }

    fn view_main_chat(&self) -> Element<'_, Message> {
        if self.home_selected && self.selected_dm_channel.is_none() {
            return self.view_friends_home();
        }
        let (title_prefix, ch_name, subtitle) = if self.home_selected {
            let dm_name = self
                .selected_dm_channel
                .as_ref()
                .and_then(|id| self.dm_channels.iter().find(|c| &c.id == id))
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Direct Message".to_string());
            ("@".to_string(), dm_name, self.rest_status.clone())
        } else {
            let channels = self.channels_for_guild();
            let current = channels.get(self.selected_channel);
            let ch_name = current
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "general".to_string());
            let subtitle = current
                .map(|c| c.topic.clone())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| self.rest_status.clone());
            ("#".to_string(), ch_name, subtitle)
        };

        let header = container(
            row![
                text(title_prefix).size(16).color(MUTED),
                text(ch_name.clone()).size(15).color(TEXT),
                text(subtitle).size(11).color(MUTED),
                Space::with_width(Length::Fill),
                text(self.discord_status.clone()).size(10).color(MUTED),
                button(text("Refresh").size(12).color(TEXT))
                    .on_press(Message::RefreshDiscord)
                    .padding([5, 10])
                    .style(button::secondary),
                button(text("Voice/NS").size(12).color(TEXT))
                    .on_press(Message::SwitchScreen(Screen::VoiceSettings))
                    .padding([5, 10])
                    .style(button::secondary),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([8, 16])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_HEADER)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        });

        let mut msgs = column![].spacing(14).padding(20);
        for m in &self.chat {
            let avatar = self.avatar_view(&m.author, m.author_avatar_url.as_deref(), 36.0, m.color);

            let mut body_col = column![row![
                text(m.author.clone()).size(14).color(m.color),
                text(m.time.clone()).size(11).color(MUTED),
            ]
            .spacing(8)
            .align_y(Alignment::Center),]
            .spacing(4);

            if !m.text.trim().is_empty() {
                body_col = body_col.push(text(m.text.clone()).size(14).color(TEXT));
            }

            for att in &m.attachments {
                if att.is_image {
                    let local = att
                        .local_path
                        .clone()
                        .or_else(|| att.url.as_deref().and_then(|u| self.cached_image_path(u)));
                    if let Some(path) = local {
                        body_col = body_col.push(
                            iced::widget::image(iced::widget::image::Handle::from_path(path))
                                .width(Length::Fixed(360.0))
                                .height(Length::Shrink),
                        );
                        body_col = body_col.push(text(att.name.clone()).size(11).color(MUTED));
                    } else {
                        let label = match &att.url {
                            Some(_) => format!("Loading image: {}", att.name),
                            None => format!("Image: {}", att.name),
                        };
                        body_col = body_col.push(text(label).size(12).color(ACCENT));
                    }
                } else {
                    let label = match (&att.url, &att.local_path) {
                        (Some(url), _) => format!("📎 {} ({})", att.name, url),
                        (None, Some(p)) => format!("📎 {} ({})", att.name, p.display()),
                        (None, None) => format!("📎 {}", att.name),
                    };
                    body_col = body_col.push(text(label).size(12).color(MUTED));
                }
            }

            msgs = msgs.push(row![avatar, body_col].spacing(10).align_y(Alignment::Start));
        }

        let msg_list = scrollable(container(msgs).width(Length::Fill)).height(Length::Fill);

        let composer_hint = format!("Message #{ch_name}");
        let mut composer_row = row![
            button(text("+").size(14).color(TEXT))
                .on_press(Message::AttachFile)
                .padding([10, 12])
                .style(button::secondary),
            text_input(&composer_hint, &self.draft)
                .on_input(Message::DraftChanged)
                .on_submit(Message::SendDraft)
                .padding(10),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if !self.settings.appearance.hide_gift_button {
            composer_row = composer_row.push(
                button(text("Gift").size(12).color(TEXT))
                    .padding([10, 12])
                    .style(button::secondary),
            );
        }
        composer_row = composer_row.push(
            button(text("Send").size(13).color(Color::WHITE))
                .on_press(Message::SendDraft)
                .padding([10, 14])
                .style(button::primary),
        );

        let composer = container(
            container(composer_row)
                .padding([4, 6])
                .width(Length::Fill)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(BG_RAIL)),
                    border: Border {
                        color: BORDER,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
        )
        .padding(Padding {
            top: 0.0,
            right: 20.0,
            bottom: 14.0,
            left: 20.0,
        })
        .width(Length::Fill);

        container(column![header, msg_list, composer].spacing(0))
            .width(Length::FillPortion(5))
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_CHAT)),
                ..Default::default()
            })
            .into()
    }

    fn view_members(&self) -> Element<'_, Message> {
        let title = if self.home_selected {
            "FRIENDS"
        } else {
            "MEMBERS"
        };

        let mut col = column![text(format!(
            "{title} - {}",
            if self.home_selected {
                self.friends.len()
            } else {
                self.members.len()
            }
        ))
        .size(11)
        .color(MUTED)]
        .spacing(8)
        .padding(12);

        if self.home_selected {
            if self.friends.is_empty() {
                col = col.push(
                    text("No friends loaded. Log in with a Discord user token and open DM.")
                        .size(12)
                        .color(MUTED),
                );
            }
            for f in &self.friends {
                let avatar = self.avatar_view(
                    &f.name,
                    f.avatar_url.as_deref(),
                    28.0,
                    Color::from_rgb(0.45, 0.55, 0.75),
                );
                col = col.push(
                    row![
                        avatar,
                        column![
                            text(f.name.clone()).size(14).color(TEXT),
                            text("Friend").size(10).color(MUTED),
                        ]
                        .spacing(1)
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
            }
        } else {
            if self.members.is_empty() {
                col = col.push(
                    text("No members loaded for this server.")
                        .size(12)
                        .color(MUTED),
                );
            }
            for m in &self.members {
                let avatar = self.avatar_view(&m.name, m.avatar_url.as_deref(), 28.0, m.color);
                let dot_color = if m.status == "online" { GREEN } else { MUTED };
                col = col.push(
                    row![
                        avatar,
                        column![
                            row![
                                text(m.name.clone()).size(14).color(m.color),
                                container(Space::with_width(6)).width(6).height(6).style(
                                    move |_| container::Style {
                                        background: Some(iced::Background::Color(dot_color)),
                                        border: Border {
                                            radius: 3.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }
                                ),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                            text(m.status).size(10).color(MUTED),
                        ]
                        .spacing(1)
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
            }
        }

        col = col.push(Space::with_height(16));
        col = col.push(text("NOISE SUPPRESSION").size(11).color(MUTED));
        col = col.push(
            text(if self.settings.audio.noise_suppression_enabled {
                "RNNoise: ON"
            } else {
                "RNNoise: OFF"
            })
            .size(12)
            .color(TEXT),
        );
        col = col.push(
            text(format!(
                "Gate: {:.0} dBFS",
                self.settings.audio.noise_gate_dbfs
            ))
            .size(11)
            .color(MUTED),
        );
        col = col.push(
            text(format!(
                "Mic: {}",
                if self.mic_muted { "muted" } else { "open" }
            ))
            .size(11)
            .color(MUTED),
        );

        if self.settings.appearance.hide_nitro_ads {
            col = col.push(text("Nitro upsells hidden").size(10).color(MUTED));
        }

        container(scrollable(col))
            .width(220)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_SIDEBAR)),
                ..Default::default()
            })
            .into()
    }

    fn view_friends_home(&self) -> Element<'_, Message> {
        let header = container(
            row![
                column![
                    text("Friends").size(20).color(TEXT),
                    text(self.rest_status.clone()).size(12).color(MUTED),
                    text(self.gateway_status.clone()).size(11).color(MUTED),
                ]
                .spacing(2),
                Space::with_width(Length::Fill),
                button(text("Refresh").size(12).color(TEXT))
                    .on_press(Message::RefreshDiscord)
                    .padding([6, 10])
                    .style(button::secondary),
                button(text("Account").size(12).color(TEXT))
                    .on_press(Message::SwitchScreen(Screen::Account))
                    .padding([6, 10])
                    .style(button::secondary),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_CHAT)),
            border: Border {
                color: BORDER,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        });

        let mut list = column![].spacing(8).padding(16);

        if !self.dm_channels.is_empty() {
            list = list.push(text("DIRECT MESSAGES").size(11).color(MUTED));
            for dm in &self.dm_channels {
                let selected = self.selected_dm_channel.as_deref() == Some(dm.id.as_str());
                let avatar =
                    self.avatar_view(&dm.name, None, 34.0, Color::from_rgb(0.45, 0.55, 0.75));
                let label = column![
                    text(dm.name.clone()).size(14).color(TEXT),
                    text("Direct message").size(11).color(MUTED),
                ]
                .spacing(1);
                list = list.push(
                    button(row![avatar, label].spacing(10).align_y(Alignment::Center))
                        .on_press(Message::SelectDmChannel(dm.id.clone()))
                        .width(Length::Fill)
                        .padding([8, 10])
                        .style(move |_, status| {
                            let background = if selected {
                                Some(iced::Background::Color(BG_CARD))
                            } else if status == button::Status::Hovered {
                                Some(iced::Background::Color(BG_PANEL))
                            } else {
                                Some(iced::Background::Color(BG_CHAT))
                            };
                            button::Style {
                                background,
                                border: Border {
                                    radius: 8.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }
                        }),
                );
            }
            list = list.push(Space::with_height(10));
        }

        list = list.push(text("FRIENDS").size(11).color(MUTED));
        if self.friends.is_empty() {
            list = list.push(text("No friends loaded.").size(16).color(TEXT));
            list = list.push(text("This uses Discord's user-only relationships endpoint. Log in with your user token, then press Refresh.").size(12).color(MUTED));
        } else {
            for f in &self.friends {
                let avatar = self.avatar_view(
                    &f.name,
                    f.avatar_url.as_deref(),
                    34.0,
                    Color::from_rgb(0.45, 0.55, 0.75),
                );
                let label = column![
                    text(f.name.clone()).size(15).color(TEXT),
                    text("Friend - click to open DM").size(11).color(MUTED),
                ]
                .spacing(1);
                list = list.push(
                    button(
                        row![
                            container(Space::with_width(10))
                                .width(10)
                                .height(10)
                                .style(|_| container::Style {
                                    background: Some(iced::Background::Color(GREEN)),
                                    border: Border {
                                        radius: 5.0.into(),
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                }),
                            avatar,
                            label,
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::OpenFriendDm(f.id.clone()))
                    .width(Length::Fill)
                    .padding([8, 10])
                    .style(|_, status| {
                        let background = if status == button::Status::Hovered {
                            Some(iced::Background::Color(BG_CARD))
                        } else {
                            Some(iced::Background::Color(BG_PANEL))
                        };
                        button::Style {
                            background,
                            border: Border {
                                radius: 8.0.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        }
                    }),
                );
            }
        }
        list = list.push(Space::with_height(10));
        list = list.push(text("Real-time messages arrive over the Gateway. Press Refresh to reload friends and DM channels.").size(11).color(MUTED));

        let body = scrollable(list).height(Length::Fill);
        column![header, body]
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    // ----- Settings shell -----------------------------------------------------

    fn view_settings_shell(&self) -> Element<'_, Message> {
        let content = match self.screen {
            Screen::VoiceSettings => self.view_voice(),
            Screen::Appearance => self.view_appearance(),
            Screen::Plugins => self.view_plugins(),
            Screen::Account => self.view_account(),
            Screen::Chat => self.view_voice(),
        };

        let top = container(
            row![
                button(text("<- Back to chat").size(13).color(TEXT))
                    .on_press(Message::SwitchScreen(Screen::Chat))
                    .padding([8, 12])
                    .style(button::secondary),
                Space::with_width(16),
                text("Ashcord Settings").size(20).color(TEXT),
                Space::with_width(Length::Fill),
                text(self.discord_status.clone()).size(11).color(MUTED),
            ]
            .align_y(Alignment::Center),
        )
        .padding(12)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_HEADER)),
            border: Border {
                color: BG_RAIL,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        });

        let body = row![self.view_settings_sidebar(), content].spacing(0);

        container(column![top, body].spacing(0))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_CHAT)),
                ..Default::default()
            })
            .into()
    }

    fn view_settings_sidebar(&self) -> Element<'_, Message> {
        let nav_button = |label: &'static str, screen: Screen| {
            let active = self.screen == screen;
            button(
                text(label)
                    .size(13)
                    .color(if active { Color::WHITE } else { TEXT }),
            )
            .on_press(Message::SwitchScreen(screen))
            .width(Length::Fill)
            .padding(10)
            .style(if active {
                button::primary
            } else {
                button::secondary
            })
        };

        container(
            column![
                nav_button("Voice / Noise", Screen::VoiceSettings),
                nav_button("Appearance", Screen::Appearance),
                nav_button("Plugins", Screen::Plugins),
                nav_button("Account / Discord", Screen::Account),
                Space::with_height(Length::Fill),
                text("Step B next:").size(12).color(MUTED),
                text("Discord Gateway + REST").size(11).color(MUTED),
                text(format!("Settings: {}", self.paths.settings_file.display()))
                    .size(10)
                    .color(MUTED),
            ]
            .spacing(6)
            .padding(12)
            .width(240),
        )
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_SIDEBAR)),
            ..Default::default()
        })
        .into()
    }

    fn view_voice(&self) -> Element<'_, Message> {
        let level_pct = ((self.level.rms_dbfs + 90.0) / 90.0).clamp(0.0, 1.0);
        let vad_pct = self.level.vad_probability.clamp(0.0, 1.0);
        let gate_label = if self.level.gate_open {
            "OPEN"
        } else {
            "CLOSED"
        };

        let panel = column![
            text("Voice / Noise suppression").size(22).color(TEXT),
            text("Capture -> gate -> RNNoise (nnnoiseless) -> VAD/level meter.")
                .size(13)
                .color(MUTED),
            card(column![
                checkbox(
                    "Enable noise suppression (RNNoise)",
                    self.settings.audio.noise_suppression_enabled
                )
                .on_toggle(Message::ToggleNoiseSuppression),
                text(format!(
                    "Suppression strength: {:.0}%",
                    self.settings.audio.noise_suppression_strength * 100.0
                ))
                .size(13)
                .color(TEXT),
                slider(
                    0.0..=1.0,
                    self.settings.audio.noise_suppression_strength,
                    Message::NoiseStrengthChanged
                )
                .step(0.01),
                text(format!(
                    "Noise gate threshold: {:.0} dBFS",
                    self.settings.audio.noise_gate_dbfs
                ))
                .size(13)
                .color(TEXT),
                slider(
                    -90.0..=0.0,
                    self.settings.audio.noise_gate_dbfs,
                    Message::GateChanged
                )
                .step(1.0),
                text(format!(
                    "VAD threshold: {:.2}",
                    self.settings.audio.vad_threshold
                ))
                .size(13)
                .color(TEXT),
                slider(
                    0.0..=1.0,
                    self.settings.audio.vad_threshold,
                    Message::VadChanged
                )
                .step(0.01),
                checkbox(
                    "Mic test (local loopback + live meter)",
                    self.settings.audio.mic_test_enabled
                )
                .on_toggle(Message::ToggleMicTest),
            ]),
            card(column![
                text("Live meter").size(14).color(TEXT),
                text(self.audio_status.clone()).size(12).color(MUTED),
                text(format!(
                    "Input level: {:.1} dBFS (peak {:.1} dBFS)",
                    self.level.rms_dbfs, self.level.peak_dbfs
                ))
                .size(12)
                .color(TEXT),
                iced::widget::progress_bar(0.0..=1.0, level_pct),
                text(format!(
                    "VAD probability: {:.2} (threshold {:.2})",
                    self.level.vad_probability, self.settings.audio.vad_threshold
                ))
                .size(12)
                .color(TEXT),
                iced::widget::progress_bar(0.0..=1.0, vad_pct),
                text(format!("Gate: {gate_label}"))
                    .size(13)
                    .color(if self.level.gate_open { GREEN } else { MUTED }),
            ]),
            text("MVP uses the default input/output device. Device picker is next.")
                .size(11)
                .color(MUTED),
        ]
        .spacing(14)
        .padding(20)
        .max_width(900);

        scrollable(container(panel).width(Length::Fill)).into()
    }

    fn view_appearance(&self) -> Element<'_, Message> {
        let theme_names: Vec<String> = self.themes.iter().map(|t| t.name.clone()).collect();
        let selected = self
            .selected_theme
            .clone()
            .or_else(|| Some(self.settings.appearance.theme_name.clone()));
        let density_pick = pick_list(
            &Density::ALL[..],
            Some(self.settings.appearance.density),
            Message::DensitySelected,
        );
        let theme_pick = pick_list(theme_names, selected, Message::ThemeSelected);

        let panel = column![
            text("Appearance / Customization").size(22).color(TEXT),
            text("Local theme tokens (JSON/TOML), density, and UI declutter toggles. No Nitro required.").size(13).color(MUTED),
            card(column![
                row![
                    text("Theme:").size(13).color(TEXT),
                    theme_pick,
                    button(text("Reload themes").size(12).color(TEXT))
                        .on_press(Message::ReloadThemes)
                        .padding([6, 10])
                        .style(button::secondary),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                row![
                    text("Density:").size(13).color(TEXT),
                    density_pick,
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                text(format!("Themes dir: {}", self.paths.themes_dir.display())).size(11).color(MUTED),
                text("Hot-reload: editing a theme file in this folder is picked up automatically.").size(11).color(MUTED),
            ]),
            card(column![
                text("UI declutter").size(14).color(TEXT),
                checkbox(
                    "Hide Nitro ads/upsells",
                    self.settings.appearance.hide_nitro_ads
                )
                .on_toggle(Message::ToggleHideNitro),
                checkbox(
                    "Hide gift button",
                    self.settings.appearance.hide_gift_button
                )
                .on_toggle(Message::ToggleHideGifts),
                text("Local profile/banner preview and custom emoji packs use the same settings pipeline (next).").size(11).color(MUTED),
            ]),
        ]
        .spacing(14)
        .padding(20)
        .max_width(900);

        scrollable(container(panel).width(Length::Fill)).into()
    }

    fn view_plugins(&self) -> Element<'_, Message> {
        let mut list = column![
            text("Plugins / Extensions").size(22).color(TEXT),
            text("Manifest-based manager: scan, enable/disable, reload, per-plugin logs/errors.").size(13).color(MUTED),
            row![
                button(text("Scan plugins").size(12).color(TEXT))
                    .on_press(Message::ScanPlugins)
                    .padding([6, 10])
                    .style(button::secondary),
                button(text("Save settings").size(12).color(TEXT))
                    .on_press(Message::SaveSettings)
                    .padding([6, 10])
                    .style(button::secondary),
            ]
            .spacing(8),
            text(format!("Plugins dir: {}", self.paths.plugins_dir.display())).size(11).color(MUTED),
            text(self.plugin_status.clone()).size(12).color(TEXT),
            text("Runtime execution (WASM/native) is the next step; today plugins are declarative manifests.").size(11).color(MUTED),
        ]
        .spacing(10);

        let plugins = self.plugin_manager.list();
        if plugins.is_empty() {
            list = list.push(
                text("No plugins found. Add a folder with plugin.json/plugin.toml.")
                    .size(13)
                    .color(MUTED),
            );
        }

        for p in plugins {
            let enabled = matches!(p.state, ashcord_plugins::PluginState::Enabled);
            let id = p.manifest.id.clone();
            let id2 = p.manifest.id.clone();
            let err = p.last_error.clone().unwrap_or_default();
            let log_tail = p.log.last().cloned().unwrap_or_default();

            let card = container(
                column![
                    row![
                        text(format!("{} ({})", p.manifest.name, p.manifest.id))
                            .size(16)
                            .color(TEXT),
                        text(format!("v{}", p.manifest.version))
                            .size(12)
                            .color(MUTED),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                    text(p.manifest.description).size(12).color(MUTED),
                    text(format!(
                        "kind: {:?} | api: {} | state: {:?}",
                        p.manifest.kind, p.manifest.api_version, p.state
                    ))
                    .size(11)
                    .color(MUTED),
                    text(format!(
                        "perms: read={} modify={} ui={} commands={} net={} fs={}",
                        p.manifest.permissions.read_messages,
                        p.manifest.permissions.modify_messages,
                        p.manifest.permissions.ui_panels,
                        p.manifest.permissions.commands,
                        p.manifest.permissions.network,
                        p.manifest.permissions.filesystem,
                    ))
                    .size(11)
                    .color(MUTED),
                    row![
                        checkbox("Enabled", enabled)
                            .on_toggle(move |v| Message::TogglePlugin(id.clone(), v)),
                        button(text("Reload").size(12).color(TEXT))
                            .on_press(Message::ReloadPlugin(id2.clone()))
                            .padding([6, 10])
                            .style(button::secondary),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                    if !err.is_empty() {
                        text(format!("Error: {err}"))
                            .size(11)
                            .color(Color::from_rgb(0.95, 0.45, 0.45))
                    } else {
                        text("").size(11)
                    },
                    if !log_tail.is_empty() {
                        text(format!("Last log: {log_tail}")).size(11).color(MUTED)
                    } else {
                        text("").size(11)
                    },
                ]
                .spacing(6),
            )
            .padding(12)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_CARD)),
                border: Border {
                    color: BG_RAIL,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            });

            list = list.push(card);
        }

        if let Some(err) = &self.last_error {
            list = list.push(
                text(format!("Last error: {err}"))
                    .size(11)
                    .color(Color::from_rgb(0.95, 0.45, 0.45)),
            );
        }

        scrollable(container(list.padding(20)).width(Length::Fill)).into()
    }

    fn view_account(&self) -> Element<'_, Message> {
        let token_value = self.settings.discord.token.clone().unwrap_or_default();
        let status = if self.settings.discord.token_present {
            "Token saved locally."
        } else {
            "No token saved."
        };
        let mfa_hint = if self.login_mfa_ticket.is_some() {
            "MFA ticket received. Enter your 2FA code and press Login again."
        } else {
            "2FA code (only if Discord asks for MFA)."
        };

        let panel = column![
            text("Account / Discord").size(22).color(TEXT),
            text("Log in with your Discord account (email + password) or paste an existing token. Ashcord asks Discord directly; the password is used once for the login request and is never saved.").size(12).color(MUTED),
            card(column![
                text("Email / password login").size(15).color(TEXT),
                text_input("Email or phone number", &self.login_email)
                    .on_input(Message::LoginEmailChanged)
                    .padding(10),
                text_input("Password", &self.login_password)
                    .secure(true)
                    .on_input(Message::LoginPasswordChanged)
                    .on_submit(Message::DoPasswordLogin)
                    .padding(10),
                text_input("2FA code (if required)", &self.login_mfa)
                    .on_input(Message::LoginMfaChanged)
                    .on_submit(Message::DoPasswordLogin)
                    .padding(10),
                text(mfa_hint).size(11).color(MUTED),
                row![
                    button(text("Login").size(12).color(Color::WHITE))
                        .on_press(Message::DoPasswordLogin)
                        .padding([6, 14])
                        .style(button::primary),
                    text(self.login_status.clone()).size(11).color(MUTED),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                text("Caveat: Discord may block password logins with captcha/hCaptcha or unusual-activity challenges. If that happens, use the token option below. Real clients should use OAuth2.").size(10).color(MUTED),
            ]),
            card(column![
                text("Existing token (fallback)").size(15).color(TEXT),
                text(status).size(13).color(TEXT),
                text(format!("Status: {}", self.discord_status)).size(12).color(MUTED),
                text_input("Paste Discord token (local only)", &token_value)
                    .on_input(Message::TokenChanged)
                    .padding(10),
                row![
                    button(text("Save token").size(12).color(Color::WHITE))
                        .on_press(Message::SaveToken)
                        .padding([6, 12])
                        .style(button::primary),
                    button(text("Reconnect").size(12).color(TEXT))
                        .on_press(Message::ConnectDiscord)
                        .padding([6, 12])
                        .style(button::secondary),
                    button(text("Clear token").size(12).color(TEXT))
                        .on_press(Message::ClearToken)
                        .padding([6, 12])
                        .style(button::secondary),
                ]
                .spacing(8),
                text(format!("Settings file: {}", self.paths.settings_file.display())).size(11).color(MUTED),
            ]),
            text("Step B (in progress): REST text (servers, channels, history, send) is live. Gateway identify/resume for live updates, presence and typing is next.").size(11).color(MUTED),
        ]
        .spacing(14)
        .padding(20)
        .max_width(900);

        scrollable(container(panel).width(Length::Fill)).into()
    }
}

fn user_color(id: &str) -> Color {
    let mut hash: u32 = 2_166_136_261;
    for byte in id.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    let channel = |shift: u32| {
        let v = ((hash >> shift) & 0xFF) as f32 / 255.0;
        0.45 + v * 0.5
    };
    Color::from_rgb(channel(0), channel(8), channel(16))
}

fn message_time(timestamp: &str) -> String {
    timestamp
        .get(11..16)
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn is_image_path(path: &std::path::Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
    )
}

fn image_ext_from_url(url: &str) -> Option<&'static str> {
    let lower = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    for ext in ["png", "jpg", "jpeg", "gif", "webp", "bmp"] {
        if lower.ends_with(&format!(".{ext}")) {
            return Some(if ext == "jpeg" { "jpg" } else { ext });
        }
    }
    if lower.contains(".gif") {
        return Some("gif");
    }
    None
}

fn fnv1a64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in input.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn card<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(14)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_CARD)),
            border: Border {
                color: BG_RAIL,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .into()
}

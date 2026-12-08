//! Native Discord-like desktop UI (iced).
//!
//! Step A: Discord-style shell with real Discord data (server rail, channel
//! sidebar, chat feed, member list, user panel) plus working settings screens
//! for voice/noise suppression, appearance/themes, plugins, and account/token.
//!
//! Step B (in progress): real Discord text via REST; Gateway real-time is next.

use ashcord_core::gateway::{GatewayCommand, GatewayEvent, GatewayWorker};
use ashcord_core::rest::{RestCommand, RestEvent, RestWorker};
use ashcord_core::settings::{AppSettings, Density};
use ashcord_core::theme::{load_themes_dir, Theme};
use ashcord_core::AppPaths;
use ashcord_media::{
    AudioEngine, AudioLevel, MediaCommand, MediaEvent, NoiseSuppressionConfig, DEFAULT_DEVICE_LABEL,
};
use ashcord_plugins::PluginManager;
use iced::widget::{
    button, checkbox, column, container, pick_list, row, scrollable, slider, text, text_input,
    Space,
};
use iced::{Alignment, Border, Color, Element, Length, Padding, Subscription, Task};
use std::collections::HashMap;
use std::time::Duration;

use crate::icons::icon;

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
const FAINT: Color = Color::from_rgb(0.416, 0.416, 0.447);
const RED: Color = Color::from_rgb(0.937, 0.267, 0.267);
const OK: Color = Color::from_rgb(0.290, 0.871, 0.502);

fn alpha(color: Color, a: f32) -> Color {
    Color { a, ..color }
}

/// Flat, reference-style pill button used by the top bar and settings nav.
fn pill_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(iced::Background::Color(if active {
                alpha(TEXT, 0.09)
            } else if hovered {
                alpha(TEXT, 0.05)
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active { TEXT } else { MUTED },
            border: Border {
                radius: 7.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

/// Solid accent button for primary actions (send, add friend).
fn accent_style() -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(iced::Background::Color(if hovered {
                Color::from_rgb(0.937, 0.549, 0.098)
            } else {
                ACCENT
            })),
            text_color: Color::WHITE,
            border: Border {
                radius: 7.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

/// Outlined neutral button used for secondary call actions.
fn outline_style() -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(iced::Background::Color(if hovered {
                alpha(TEXT, 0.08)
            } else {
                BG_CARD
            })),
            text_color: TEXT,
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }
}

/// Square, subtle icon button used in headers and the server rail.
fn square_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(iced::Background::Color(if active {
                alpha(ACCENT, 0.14)
            } else if hovered {
                alpha(TEXT, 0.06)
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active { ACCENT } else { MUTED },
            border: Border {
                radius: 9.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

fn icon_button<'a>(
    name: &str,
    color: Color,
    size: f32,
    msg: Message,
    active: bool,
) -> iced::widget::Button<'a, Message> {
    button(icon(name, color, size))
        .on_press(msg)
        .padding(6)
        .style(square_style(active))
}

/// Rounded tile used by the guild rail.
fn rail_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(iced::Background::Color(if active {
                alpha(ACCENT, 0.18)
            } else if hovered {
                alpha(TEXT, 0.07)
            } else {
                BG_CARD
            })),
            text_color: if active { ACCENT } else { TEXT },
            border: Border {
                radius: 12.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

pub struct AshcordApp {
    paths: AppPaths,
    settings: AppSettings,
    themes: Vec<Theme>,
    selected_theme: Option<String>,
    plugin_manager: PluginManager,
    audio: AudioEngine,
    level: AudioLevel,
    audio_status: String,
    input_devices: Vec<String>,
    output_devices: Vec<String>,
    screen: Screen,
    plugin_status: String,
    last_error: Option<String>,
    discord_status: String,

    themes_mtime: Option<std::time::SystemTime>,

    // Live Discord state (servers, channels, messages, members, friends).
    guilds: Vec<Guild>,
    selected_guild: usize,
    selected_channel: usize,
    draft: String,
    chat: Vec<ChatMessage>,
    members: Vec<Member>,
    friends: Vec<Friend>,
    dm_channels: Vec<Channel>,
    selected_dm_channel: Option<String>,
    friends_tab: FriendsTab,
    friend_search: String,
    friend_query: String,
    friends_status: String,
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
    role_cache: HashMap<String, Vec<RoleInfo>>,
    presence: HashMap<String, String>,
    show_members: bool,
    members_status: String,

    // Simple image cache (avatars/icons/attachments). Downloaded in background.
    image_cache: HashMap<String, std::path::PathBuf>,
    image_inflight: std::collections::HashSet<String>,
    image_rx: std::sync::mpsc::Receiver<(String, Result<std::path::PathBuf, String>)>,
    image_tx: std::sync::mpsc::Sender<(String, Result<std::path::PathBuf, String>)>,

    // Local voice UI state (real Discord voice transport is next).
    active_voice_channel: Option<String>,
    call: Option<CallState>,
    screen_sharing: bool,
    camera_on: bool,
    voice_states: HashMap<String, VoiceParticipant>,
}

#[derive(Debug, Clone)]
struct CallState {
    title: String,
    guild_id: Option<String>,
    channel_id: String,
    started: std::time::Instant,
    is_dm: bool,
}

#[derive(Debug, Clone)]
struct VoiceParticipant {
    id: String,
    name: String,
    channel_id: String,
    self_mute: bool,
    self_deaf: bool,
    self_stream: bool,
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
    id: String,
    name: String,
    status: String,
    role_ids: Vec<String>,
    color: Color,
    avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
struct RoleInfo {
    id: String,
    name: String,
    color: Option<Color>,
    position: i32,
}

#[derive(Debug, Clone)]
struct Friend {
    id: String,
    name: String,
    avatar_url: Option<String>,
    /// Discord relationship type: 1 friend, 2 blocked, 3 incoming, 4 outgoing.
    kind: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FriendsTab {
    Friends,
    Online,
    All,
    Pending,
    Blocked,
    AddFriend,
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
    FriendsTabSelected(FriendsTab),
    FriendSearchChanged(String),
    FriendQueryChanged(String),
    SendFriendRequest,
    AcceptFriend(String),
    RemoveRelationship(String),
    StartDmCall(String),
    EndCall,
    ToggleScreenShare,
    ToggleCamera,
    ToggleSoundboard,
    InviteToVoice,
    ChooseActivity,
    DraftChanged(String),
    SendDraft,
    AttachFile,
    RefreshDiscord,
    ToggleMicMute,
    ToggleDeafen,
    ToggleMembers,
    // Voice / noise.
    ToggleNoiseSuppression(bool),
    NoiseStrengthChanged(f32),
    GateChanged(f32),
    VadChanged(f32),
    ToggleMicTest(bool),
    SelectInputDevice(String),
    SelectOutputDevice(String),
    RefreshAudioDevices,
    InputVolumeChanged(f32),
    OutputVolumeChanged(f32),
    AttenuationChanged(f32),
    ToggleEchoCancellation(bool),
    ToggleAutoGain(bool),
    ToggleVadEnabled(bool),
    ToggleQosPriority(bool),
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

        // The shell starts empty. Real Discord data (servers, channels, members,
        // messages, friends) is loaded from REST/Gateway after login.
        let guilds: Vec<Guild> = Vec::new();
        let chat: Vec<ChatMessage> = Vec::new();
        let members: Vec<Member> = Vec::new();
        let friends: Vec<Friend> = Vec::new();

        let mtime = std::fs::metadata(&paths.themes_dir)
            .and_then(|m| m.modified())
            .ok();
        let token_present = settings.discord.token_present;

        let role_cache: HashMap<String, Vec<RoleInfo>> = HashMap::new();

        let mut app = Self {
            paths,
            settings,
            themes,
            selected_theme,
            plugin_manager,
            audio,
            level: AudioLevel::default(),
            audio_status: "Mic test idle".to_string(),
            input_devices: Vec::new(),
            output_devices: Vec::new(),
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
            friends_tab: FriendsTab::Friends,
            friend_search: String::new(),
            friend_query: String::new(),
            friends_status: String::new(),
            mic_muted: false,
            deafened: false,
            home_selected: true,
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
            role_cache,
            presence: HashMap::new(),
            show_members: true,
            members_status: String::new(),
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
            call: None,
            screen_sharing: false,
            camera_on: false,
            voice_states: HashMap::new(),
        };
        // Fix image channel pair.
        let (img_tx, img_rx) = std::sync::mpsc::channel();
        app.image_tx = img_tx;
        app.image_rx = img_rx;
        // Restore saved audio devices and ask the audio thread for the device list.
        let _ = app.audio.send(MediaCommand::SetInputDevice(
            app.settings.audio.input_device.clone(),
        ));
        let _ = app.audio.send(MediaCommand::SetOutputDevice(
            app.settings.audio.output_device.clone(),
        ));
        let _ = app.audio.send(MediaCommand::EnumerateDevices);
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
                        MediaEvent::Devices { inputs, outputs } => {
                            self.input_devices = inputs;
                            self.output_devices = outputs;
                            self.audio_status = format!(
                                "Devices: {} input / {} output",
                                self.input_devices.len(),
                                self.output_devices.len()
                            );
                        }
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
            Message::SelectInputDevice(label) => {
                let device = (label != DEFAULT_DEVICE_LABEL).then_some(label);
                self.settings.audio.input_device = device.clone();
                if let Err(e) = self.audio.send(MediaCommand::SetInputDevice(device)) {
                    self.last_error = Some(e.to_string());
                }
                let _ = self.save_settings();
            }
            Message::SelectOutputDevice(label) => {
                let device = (label != DEFAULT_DEVICE_LABEL).then_some(label);
                self.settings.audio.output_device = device.clone();
                if let Err(e) = self.audio.send(MediaCommand::SetOutputDevice(device)) {
                    self.last_error = Some(e.to_string());
                }
                let _ = self.save_settings();
            }
            Message::RefreshAudioDevices => {
                if let Err(e) = self.audio.send(MediaCommand::EnumerateDevices) {
                    self.last_error = Some(e.to_string());
                }
            }
            Message::InputVolumeChanged(v) => {
                self.settings.audio.input_volume = v.round().clamp(0.0, 200.0) as u8;
                let _ = self.save_settings();
            }
            Message::OutputVolumeChanged(v) => {
                self.settings.audio.output_volume = v.round().clamp(0.0, 100.0) as u8;
                let _ = self.save_settings();
            }
            Message::AttenuationChanged(v) => {
                self.settings.audio.attenuation = v.round().clamp(0.0, 100.0) as u8;
                let _ = self.save_settings();
            }
            Message::ToggleEchoCancellation(enabled) => {
                self.settings.audio.echo_cancellation = enabled;
                let _ = self.save_settings();
            }
            Message::ToggleAutoGain(enabled) => {
                self.settings.audio.auto_gain = enabled;
                let _ = self.save_settings();
            }
            Message::ToggleVadEnabled(enabled) => {
                self.settings.audio.vad_enabled = enabled;
                let _ = self.save_settings();
            }
            Message::ToggleQosPriority(enabled) => {
                self.settings.audio.qos_priority = enabled;
                let _ = self.save_settings();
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
                self.selected_dm_channel = None;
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
            Message::StartDmCall(channel_id) => self.start_dm_call(channel_id),
            Message::FriendsTabSelected(tab) => {
                self.friends_tab = tab;
                self.selected_dm_channel = None;
                self.home_selected = true;
            }
            Message::FriendSearchChanged(query) => self.friend_search = query,
            Message::FriendQueryChanged(query) => self.friend_query = query,
            Message::SendFriendRequest => {
                let username = self.friend_query.trim().to_string();
                if username.is_empty() {
                    self.friends_status = "Enter a Discord username first.".to_string();
                } else if let Some(worker) = &self.rest {
                    match worker.send(RestCommand::SendFriendRequest {
                        username: username.clone(),
                    }) {
                        Ok(()) => {
                            self.friends_status = format!("Sending friend request to {username}...")
                        }
                        Err(e) => self.friends_status = e,
                    }
                } else {
                    self.friends_status = "Not connected to Discord REST.".to_string();
                }
            }
            Message::AcceptFriend(user_id) => {
                if let Some(worker) = &self.rest {
                    match worker.send(RestCommand::AcceptFriend { user_id }) {
                        Ok(()) => {
                            self.friends_status = "Accepting friend request...".to_string();
                        }
                        Err(e) => self.friends_status = e,
                    }
                } else {
                    self.friends_status = "Not connected to Discord REST.".to_string();
                }
            }
            Message::RemoveRelationship(user_id) => {
                if let Some(worker) = &self.rest {
                    match worker.send(RestCommand::RemoveRelationship { user_id }) {
                        Ok(()) => {
                            self.friends_status = "Updating relationship...".to_string();
                        }
                        Err(e) => self.friends_status = e,
                    }
                } else {
                    self.friends_status = "Not connected to Discord REST.".to_string();
                }
            }
            Message::EndCall => self.leave_call(),
            Message::ToggleScreenShare => {
                self.screen_sharing = !self.screen_sharing;
                self.audio_status = if self.screen_sharing {
                    "Screen share armed (capture transport pending)".to_string()
                } else {
                    "Screen share stopped".to_string()
                };
            }
            Message::ToggleCamera => {
                self.camera_on = !self.camera_on;
                self.audio_status = if self.camera_on {
                    "Camera on (capture transport pending)".to_string()
                } else {
                    "Camera off".to_string()
                };
            }
            Message::ToggleSoundboard => {
                self.audio_status = "Soundboard is not available yet.".to_string();
            }
            Message::InviteToVoice => {
                self.audio_status = "Share the channel with friends to invite them.".to_string();
            }
            Message::ChooseActivity => {
                self.audio_status = "Activities are not available yet.".to_string();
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
            Message::ToggleMicMute => {
                self.mic_muted = !self.mic_muted;
                self.sync_voice_state();
            }
            Message::ToggleMembers => {
                self.show_members = !self.show_members;
            }
            Message::ToggleDeafen => {
                self.deafened = !self.deafened;
                if self.deafened {
                    self.mic_muted = true;
                }
                self.sync_voice_state();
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
        self.role_cache.clear();
        self.presence.clear();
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
                        self.leave_call();
                        self.rest_status = format!("Left voice channel: #{}", channel.name);
                    } else {
                        let gid = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                        self.join_voice(
                            gid,
                            channel.id.clone(),
                            format!("#{}", channel.name),
                            false,
                        );
                        self.rest_status = format!("Joining voice channel: #{}", channel.name);
                    }
                }
            }
        }
    }

    fn join_voice(
        &mut self,
        guild_id: Option<String>,
        channel_id: String,
        title: String,
        is_dm: bool,
    ) {
        self.active_voice_channel = Some(channel_id.clone());
        self.screen_sharing = false;
        self.camera_on = false;
        self.call = Some(CallState {
            title,
            guild_id: guild_id.clone(),
            channel_id: channel_id.clone(),
            started: std::time::Instant::now(),
            is_dm,
        });
        if let Some(gw) = &self.gateway {
            if is_dm {
                // DMs are not guild voice channels: use CALL_CONNECT (op 13).
                let _ = gw.send(GatewayCommand::CallConnect {
                    channel_id: Some(channel_id.clone()),
                });
            } else {
                let _ = gw.send(GatewayCommand::JoinVoice {
                    guild_id,
                    channel_id,
                    self_mute: self.mic_muted,
                    self_deaf: self.deafened,
                });
            }
        }
        // Capture mic for metering/voice activity, but never loop it back to the
        // speakers: hearing yourself in a call is wrong and causes distortion.
        let _ = self.audio.send(MediaCommand::SetMicTest(false));
        if let Err(e) = self.audio.send(MediaCommand::StartInput) {
            self.last_error = Some(e.to_string());
        } else {
            self.audio_status = "Call: mic capture active".to_string();
        }
    }

    fn leave_call(&mut self) {
        if let Some(call) = self.call.take() {
            if let Some(gw) = &self.gateway {
                if call.is_dm {
                    let _ = gw.send(GatewayCommand::CallConnect { channel_id: None });
                } else {
                    let _ = gw.send(GatewayCommand::LeaveVoice {
                        guild_id: call.guild_id,
                    });
                }
            }
            self.rest_status = format!("Left call: {}", call.title);
        }
        self.active_voice_channel = None;
        self.screen_sharing = false;
        self.camera_on = false;
        let _ = self.audio.send(MediaCommand::SetMicTest(false));
        let _ = self.audio.send(MediaCommand::StopInput);
        self.audio_status = "Call ended.".to_string();
    }

    fn start_dm_call(&mut self, id: String) {
        if id.is_empty() {
            self.rest_status = "Open a direct message first to start a call.".to_string();
            return;
        }
        let name = self
            .dm_channels
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "Direct call".to_string());
        self.join_voice(None, id, name, true);
        self.rest_status = "Starting direct call...".to_string();
    }

    /// Push the current mute/deafen flags to Discord so other clients see them.
    fn sync_voice_state(&self) {
        let Some(call) = &self.call else {
            return;
        };
        if call.is_dm {
            return;
        }
        if let Some(gw) = &self.gateway {
            let _ = gw.send(GatewayCommand::JoinVoice {
                guild_id: call.guild_id.clone(),
                channel_id: call.channel_id.clone(),
                self_mute: self.mic_muted,
                self_deaf: self.deafened,
            });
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
        // User tokens cannot use the bot REST member endpoint (403). Ask the
        // gateway for a member chunk (op 8) instead.
        self.members_status = "Loading members from gateway...".to_string();
        if let Some(gw) = &self.gateway {
            if gw
                .send(GatewayCommand::RequestGuildMembers {
                    guild_id: guild_id.to_string(),
                    query: String::new(),
                    limit: 0,
                })
                .is_ok()
            {
                return;
            }
        }
        self.members_status = "Member list unavailable until the gateway is connected.".to_string();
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
                        author: clean_name(message.author.display_name()),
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
                name,
                self_mute,
                self_deaf,
                self_stream,
            } => {
                if let Some(uid) = user_id.clone() {
                    let is_me = self.current_user_id.as_deref() == Some(uid.as_str());
                    match channel_id.clone() {
                        Some(channel) => {
                            let display = if is_me {
                                "You".to_string()
                            } else {
                                name.clone()
                                    .map(|n| clean_name(&n))
                                    .unwrap_or_else(|| "User".to_string())
                            };
                            self.voice_states.insert(
                                uid.clone(),
                                VoiceParticipant {
                                    id: uid.clone(),
                                    name: display,
                                    channel_id: channel.clone(),
                                    self_mute,
                                    self_deaf,
                                    self_stream,
                                },
                            );
                            if is_me {
                                if let Some(gid) = guild_id.as_deref() {
                                    let selected_guild_id =
                                        self.guilds.get(self.selected_guild).map(|g| g.id.as_str());
                                    if selected_guild_id == Some(gid) {
                                        self.active_voice_channel = Some(channel);
                                    }
                                }
                            }
                        }
                        None => {
                            self.voice_states.remove(&uid);
                            if is_me {
                                self.active_voice_channel = None;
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
            GatewayEvent::PresenceUpdate {
                guild_id,
                user_id,
                status,
            } => {
                let selected_guild_id = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                let relevant = match (&guild_id, &selected_guild_id) {
                    (Some(gid), Some(sel)) => gid == sel,
                    (None, _) | (_, None) => true,
                };
                if relevant {
                    self.presence.insert(user_id, status);
                }
            }
            GatewayEvent::GuildSnapshot {
                guild_id,
                roles,
                members,
            } => {
                let ui_roles: Vec<RoleInfo> = roles
                    .into_iter()
                    .map(|r| RoleInfo {
                        id: r.id,
                        name: r.name,
                        color: (r.color != 0).then(|| {
                            Color::from_rgb8(
                                ((r.color >> 16) & 0xFF) as u8,
                                ((r.color >> 8) & 0xFF) as u8,
                                (r.color & 0xFF) as u8,
                            )
                        }),
                        position: r.position,
                    })
                    .collect();
                self.role_cache.insert(guild_id.clone(), ui_roles);

                let ui_members: Vec<Member> = members
                    .into_iter()
                    .map(|m| {
                        let name = clean_name(&m.display_name());
                        let color = user_color(&m.id());
                        Member {
                            id: m.id(),
                            name,
                            status: "unknown".to_string(),
                            role_ids: m.roles.clone(),
                            color,
                            avatar_url: m.user.as_ref().and_then(|u| u.avatar_url()),
                        }
                    })
                    .collect();
                let count = ui_members.len();
                self.member_cache
                    .insert(guild_id.clone(), ui_members.clone());
                let selected_id = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                if selected_id.as_deref() == Some(guild_id.as_str()) {
                    self.members = ui_members;
                    self.members_status = format!("{count} member(s) from gateway");
                }
            }
            GatewayEvent::MemberChunk { guild_id, members } => {
                let incoming: Vec<Member> = members
                    .into_iter()
                    .map(|m| {
                        let name = clean_name(&m.display_name());
                        let color = user_color(&m.id());
                        Member {
                            id: m.id(),
                            name,
                            status: "unknown".to_string(),
                            role_ids: m.roles.clone(),
                            color,
                            avatar_url: m.user.as_ref().and_then(|u| u.avatar_url()),
                        }
                    })
                    .collect();
                let mut merged = self
                    .member_cache
                    .get(&guild_id)
                    .cloned()
                    .unwrap_or_default();
                for m in incoming {
                    if let Some(existing) = merged.iter_mut().find(|e| e.id == m.id) {
                        *existing = m;
                    } else {
                        merged.push(m);
                    }
                }
                let count = merged.len();
                self.member_cache.insert(guild_id.clone(), merged.clone());
                let selected_id = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                if selected_id.as_deref() == Some(guild_id.as_str()) {
                    self.members = merged;
                    self.members_status = format!("{count} member(s) from gateway");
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
                self.role_cache.clear();
                self.presence.clear();
                self.members.clear();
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
                            name: clean_name(&g.name),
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
                        let name = clean_name(c.display_name());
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
                        let name = clean_name(&m.display_name());
                        let color = user_color(&m.id());
                        Member {
                            id: m.id(),
                            name,
                            status: "unknown".to_string(),
                            role_ids: m.roles.clone(),
                            color,
                            avatar_url: m.user.as_ref().and_then(|u| u.avatar_url()),
                        }
                    })
                    .collect();
                self.member_cache
                    .insert(guild_id.clone(), ui_members.clone());
                let count = ui_members.len();
                let selected_id = self.guilds.get(self.selected_guild).map(|g| g.id.clone());
                if selected_id.as_deref() == Some(guild_id.as_str()) {
                    self.members = ui_members;
                    self.members_status = format!("{count} member(s) loaded");
                }
            }
            RestEvent::Roles { guild_id, roles } => {
                let ui_roles: Vec<RoleInfo> = roles
                    .into_iter()
                    .map(|r| RoleInfo {
                        id: r.id,
                        name: r.name,
                        color: (r.color != 0).then(|| {
                            Color::from_rgb8(
                                ((r.color >> 16) & 0xFF) as u8,
                                ((r.color >> 8) & 0xFF) as u8,
                                (r.color & 0xFF) as u8,
                            )
                        }),
                        position: r.position,
                    })
                    .collect();
                self.role_cache.insert(guild_id, ui_roles);
            }
            RestEvent::Friends(friends) => {
                self.friends = friends
                    .into_iter()
                    .map(|f| Friend {
                        id: f.user.as_ref().map(|u| u.id.clone()).unwrap_or_default(),
                        name: clean_name(&f.display_name()),
                        avatar_url: f.user.as_ref().and_then(|u| u.avatar_url()),
                        kind: f.kind,
                    })
                    .collect();
                if self.home_selected {
                    let accepted = self.friends.iter().filter(|f| f.kind == 1).count();
                    self.rest_status = format!("Loaded {} friend(s)", accepted);
                    if let Some(worker) = &self.rest {
                        let _ = worker.send(RestCommand::LoadDmChannels);
                    }
                }
            }
            RestEvent::FriendRequestSent(username) => {
                self.friends_status = format!("Friend request sent to {username}.");
                self.friend_query.clear();
            }
            RestEvent::RelationshipsChanged => {
                self.friends_status = "Relationship updated.".to_string();
                if let Some(worker) = &self.rest {
                    let _ = worker.send(RestCommand::LoadFriends);
                }
            }
            RestEvent::DmChannels(channels) => {
                self.dm_channels = channels
                    .into_iter()
                    .filter(|c| c.is_dm())
                    .map(|c| Channel {
                        name: clean_name(c.display_name()),
                        id: c.id,
                        topic: "Direct message".to_string(),
                        kind: ChannelKind::Text,
                    })
                    .collect();
            }
            RestEvent::DmOpened(channel) => {
                let ch = Channel {
                    id: channel.id.clone(),
                    name: clean_name(channel.display_name()),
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
                            author: clean_name(m.author.display_name()),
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
                        author: clean_name(message.author.display_name()),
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
                    self.role_cache.clear();
                    self.presence.clear();
                    self.friends.clear();
                    self.discord_status =
                        "Token rejected by Discord (401). Log in again or paste a fresh token."
                            .to_string();
                    self.rest_status = self.discord_status.clone();
                } else {
                    if e.contains("/members") || e.contains("/roles") {
                        self.members_status = format!("Member list unavailable: {e}");
                    }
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

    /// Resolve an avatar for any known user (guild member or friend).
    fn avatar_url_for(&self, user_id: &str) -> Option<String> {
        self.members
            .iter()
            .find(|m| m.id == user_id)
            .and_then(|m| m.avatar_url.clone())
            .or_else(|| {
                self.friends
                    .iter()
                    .find(|f| f.id == user_id)
                    .and_then(|f| f.avatar_url.clone())
            })
    }

    fn self_member(&self) -> Option<&Member> {
        self.current_user_id
            .as_ref()
            .and_then(|id| self.members.iter().find(|m| &m.id == id))
    }

    fn self_name(&self) -> String {
        self.self_member()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "You".to_string())
    }

    fn user_panel(&self) -> Element<'_, Message> {
        let name = self.self_name();
        let avatar_url = self.self_member().and_then(|m| m.avatar_url.clone());
        let status = self
            .current_user_id
            .as_ref()
            .and_then(|id| self.presence.get(id))
            .map(|s| s.as_str())
            .unwrap_or("online");
        let speaking = self.speaking();
        let avatar = self.avatar_view(&name, avatar_url.as_deref(), 32.0, ACCENT);
        let avatar = container(avatar)
            .padding(2)
            .style(move |_| container::Style {
                border: Border {
                    color: if speaking { GREEN } else { Color::TRANSPARENT },
                    width: 2.0,
                    radius: 20.0.into(),
                },
                ..Default::default()
            });
        let state = if self.mic_muted {
            ("Muted".to_string(), MUTED)
        } else if speaking {
            ("Speaking".to_string(), GREEN)
        } else {
            (friend_status_label(status).to_string(), MUTED)
        };

        let mut col = column![].spacing(6);
        if let Some(card) = self.connected_card() {
            col = col.push(card);
        }
        col = col.push(
            row![
                avatar,
                column![
                    text(name).size(13).color(TEXT),
                    text(state.0).size(11).color(state.1),
                ]
                .spacing(1)
                .width(Length::Fill),
                icon_button(
                    if self.mic_muted { "mic_off" } else { "mic" },
                    if self.mic_muted { RED } else { MUTED },
                    15.0,
                    Message::ToggleMicMute,
                    self.mic_muted,
                ),
                icon_button(
                    if self.deafened {
                        "headphone_off"
                    } else {
                        "headphones"
                    },
                    if self.deafened { RED } else { MUTED },
                    15.0,
                    Message::ToggleDeafen,
                    self.deafened,
                ),
                icon_button(
                    "settings",
                    MUTED,
                    15.0,
                    Message::SwitchScreen(Screen::VoiceSettings),
                    false,
                ),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        );
        container(col)
            .padding(8)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_PANEL)),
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
        // No demo/offline channels: the UI only shows real Discord data.
        Vec::new()
    }

    pub fn view(&self) -> Element<'_, Message> {
        column![self.view_topbar(), self.view_content()]
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_content(&self) -> Element<'_, Message> {
        if self.screen == Screen::Chat {
            self.view_discord_shell()
        } else {
            self.view_settings_shell()
        }
    }

    // ----- Top bar (always visible, ref.html style) --------------------------

    fn view_topbar(&self) -> Element<'_, Message> {
        let tab = |label: &'static str, icon_name: &'static str, active: bool, target: Screen| {
            button(
                row![
                    icon(icon_name, if active { TEXT } else { FAINT }, 14.0),
                    text(label)
                        .size(12)
                        .color(if active { TEXT } else { MUTED }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SwitchScreen(target))
            .padding(Padding {
                top: 5.0,
                bottom: 5.0,
                left: 10.0,
                right: 10.0,
            })
            .style(pill_style(active))
        };

        container(
            row![
                text("ASHCORD")
                    .size(11)
                    .color(ACCENT)
                    .font(iced::Font::MONOSPACE),
                Space::with_width(Length::Fill),
                row![
                    tab("Chat", "message", self.screen == Screen::Chat, Screen::Chat),
                    tab(
                        "Sound",
                        "sliders",
                        self.screen == Screen::VoiceSettings,
                        Screen::VoiceSettings
                    ),
                    tab(
                        "Plugins",
                        "puzzle",
                        self.screen == Screen::Plugins,
                        Screen::Plugins
                    ),
                ]
                .spacing(4),
                Space::with_width(Length::Fill),
                row![
                    icon(
                        if self.gateway_status.starts_with("Gateway: ready") {
                            "signal"
                        } else {
                            "radio"
                        },
                        if self.gateway_status.starts_with("Gateway: ready") {
                            OK
                        } else {
                            FAINT
                        },
                        12.0
                    ),
                    text(self.gateway_status.clone()).size(10).color(MUTED),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
                Space::with_width(8),
                button(
                    row![
                        icon("users", TEXT, 14.0),
                        text("Friends").size(12).color(TEXT)
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::SelectHome)
                .padding(Padding {
                    top: 5.0,
                    bottom: 5.0,
                    left: 10.0,
                    right: 10.0,
                })
                .style(pill_style(self.home_selected)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 6.0,
            bottom: 6.0,
            left: 12.0,
            right: 12.0,
        })
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_RAIL)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .into()
    }

    // ----- Discord-like shell -------------------------------------------------

    fn view_discord_shell(&self) -> Element<'_, Message> {
        let mut layout = row![
            self.view_server_rail(),
            self.view_channel_sidebar(),
            self.view_main_chat(),
        ]
        .spacing(0);
        if self.show_members && !(self.home_selected && self.selected_dm_channel.is_none()) {
            layout = layout.push(self.view_members());
        }
        layout.width(Length::Fill).height(Length::Fill).into()
    }

    fn view_server_rail(&self) -> Element<'_, Message> {
        let mut col = column![].spacing(8).padding(8).align_x(Alignment::Center);
        col = col.push(
            button(icon(
                "message",
                if self.home_selected { ACCENT } else { TEXT },
                19.0,
            ))
            .on_press(Message::SelectHome)
            .width(44)
            .height(44)
            .style(rail_style(self.home_selected)),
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
                            .width(Length::Fixed(32.0))
                            .height(Length::Fixed(32.0)),
                    )
                    .width(Length::Fixed(32.0))
                    .height(Length::Fixed(32.0))
                    .into()
                } else {
                    text(g.tag.clone())
                        .size(16)
                        .color(if selected { ACCENT } else { TEXT })
                        .into()
                }
            } else {
                text(g.tag.clone())
                    .size(16)
                    .color(if selected { ACCENT } else { TEXT })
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
            .style(rail_style(selected));
            col = col.push(btn);
        }

        let top = scrollable(col).height(Length::Fill);

        let bottom = column![
            button(icon("plus", TEXT, 20.0))
                .on_press(Message::ScanPlugins)
                .width(44)
                .height(44)
                .style(rail_style(false)),
            button(icon("settings", TEXT, 18.0))
                .on_press(Message::SwitchScreen(Screen::Account))
                .width(44)
                .height(44)
                .style(rail_style(false)),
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

    /// True when local mic input is above the speaking threshold.
    fn speaking(&self) -> bool {
        !self.mic_muted && !self.deafened && (self.level.gate_open || self.level.rms_dbfs > -45.0)
    }

    /// 0..1 meter from the current input level.
    fn level_pct(&self) -> f32 {
        if self.mic_muted || self.deafened {
            return 0.0;
        }
        ((self.level.rms_dbfs + 60.0) / 60.0).clamp(0.0, 1.0)
    }

    fn connected_card(&self) -> Option<Element<'_, Message>> {
        let call = self.call.as_ref()?;
        let secs = call.started.elapsed().as_secs();
        let speaking = self.speaking();
        Some(
            container(
                column![
                    row![
                        icon("signal", GREEN, 14.0),
                        column![
                            text("Voice connected").size(11).color(if speaking {
                                GREEN
                            } else {
                                MUTED
                            }),
                            text(format!(
                                "{} · {:02}:{:02}",
                                call.title,
                                secs / 60,
                                secs % 60
                            ))
                            .size(10)
                            .color(MUTED),
                        ]
                        .spacing(1)
                        .width(Length::Fill),
                        icon("audio", MUTED, 13.0),
                        icon_button("phone_off", RED, 14.0, Message::EndCall, false),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    row![
                        icon_button("camera_off", MUTED, 14.0, Message::ToggleCamera, false),
                        icon_button("screen", MUTED, 14.0, Message::ToggleScreenShare, false),
                        icon_button("sparkles", MUTED, 14.0, Message::ChooseActivity, false),
                        icon_button("audio", MUTED, 14.0, Message::ToggleSoundboard, false),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                ]
                .spacing(8),
            )
            .padding(8)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(alpha(ACCENT, 0.12))),
                border: Border {
                    color: alpha(ACCENT, 0.32),
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            })
            .into(),
        )
    }

    fn view_channel_sidebar(&self) -> Element<'_, Message> {
        if self.home_selected {
            return self.view_friends_sidebar();
        }

        let guild_name = self
            .guilds
            .get(self.selected_guild)
            .map(|g| g.name.as_str())
            .unwrap_or("No server");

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
        if channels.is_empty() {
            channels_col = channels_col.push(
                text("No channels loaded. Log in to load your servers.")
                    .size(12)
                    .color(MUTED),
            );
        }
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

            if is_voice {
                let mut members: Vec<VoiceParticipant> = self
                    .voice_states
                    .values()
                    .filter(|p| p.channel_id == ch.id)
                    .cloned()
                    .collect();
                if members.is_empty() && is_active_voice {
                    members = self.call_participants();
                }
                members.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                let speaking = self.speaking();
                for p in members {
                    let is_self =
                        self.current_user_id.as_deref() == Some(p.id.as_str()) || p.name == "You";
                    let is_speaking = is_self && speaking;
                    let avatar_url = self.avatar_url_for(&p.id);
                    let avatar = self.avatar_view(
                        &p.name,
                        avatar_url.as_deref(),
                        22.0,
                        if is_self {
                            ACCENT
                        } else {
                            Color::from_rgb(0.35, 0.52, 0.78)
                        },
                    );
                    let avatar = container(avatar)
                        .padding(2)
                        .style(move |_| container::Style {
                            border: Border {
                                color: if is_speaking {
                                    GREEN
                                } else {
                                    Color::TRANSPARENT
                                },
                                width: 2.0,
                                radius: 15.0.into(),
                            },
                            ..Default::default()
                        });
                    channels_col = channels_col.push(
                        row![
                            Space::with_width(22),
                            avatar,
                            text(p.name.clone()).size(12).color(if is_speaking {
                                GREEN
                            } else {
                                MUTED
                            }),
                            Space::with_width(Length::Fill),
                            if p.self_deaf {
                                icon("headphone_off", RED, 12.0)
                            } else if p.self_mute {
                                icon("mic_off", RED, 12.0)
                            } else if p.self_stream {
                                icon("screen", GREEN, 12.0)
                            } else {
                                icon("signal", alpha(GREEN, 0.5), 12.0)
                            },
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .padding(Padding {
                            top: 2.0,
                            right: 8.0,
                            bottom: 2.0,
                            left: 4.0,
                        }),
                    );
                }
            }
        }

        let user_panel = self.user_panel();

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
        let nav = |icon_name: &'static str, label: &'static str, tab: FriendsTab| {
            let active = self.friends_tab == tab;
            button(
                row![
                    icon(icon_name, if active { TEXT } else { MUTED }, 15.0),
                    text(label)
                        .size(13)
                        .color(if active { TEXT } else { MUTED }),
                ]
                .spacing(9)
                .align_y(Alignment::Center),
            )
            .on_press(Message::FriendsTabSelected(tab))
            .width(Length::Fill)
            .padding(Padding {
                top: 7.0,
                right: 8.0,
                bottom: 7.0,
                left: 8.0,
            })
            .style(pill_style(active))
        };

        let search = container(
            row![
                icon("search", FAINT, 13.0),
                text_input("Find or start a conversation", &self.friend_search)
                    .on_input(Message::FriendSearchChanged)
                    .size(12)
                    .padding(0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 6.0,
            right: 8.0,
            bottom: 6.0,
            left: 8.0,
        })
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_RAIL)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        });

        let mut col = column![
            search,
            nav("users", "Friends", FriendsTab::Friends),
            nav("timer", "Pending", FriendsTab::Pending),
            nav("lock", "Blocked", FriendsTab::Blocked),
            container(Space::with_height(1))
                .width(Length::Fill)
                .height(1)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(BORDER)),
                    ..Default::default()
                }),
            row![
                text("DIRECT MESSAGES").size(10).color(FAINT),
                Space::with_width(Length::Fill),
                icon_button("plus", MUTED, 12.0, Message::RefreshDiscord, false),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(2)
        .padding(Padding {
            top: 8.0,
            right: 8.0,
            bottom: 8.0,
            left: 8.0,
        });

        if self.dm_channels.is_empty() {
            col = col.push(text("No direct messages yet.").size(12).color(MUTED));
        }
        for dm in &self.dm_channels {
            let selected = self.selected_dm_channel.as_deref() == Some(dm.id.as_str());
            let avatar = self.avatar_view(&dm.name, None, 28.0, Color::from_rgb(0.35, 0.42, 0.55));
            col = col.push(
                button(
                    row![avatar, text(dm.name.clone()).size(13).color(TEXT)]
                        .spacing(8)
                        .align_y(Alignment::Center),
                )
                .on_press(Message::SelectDmChannel(dm.id.clone()))
                .width(Length::Fill)
                .padding(Padding {
                    top: 5.0,
                    right: 6.0,
                    bottom: 5.0,
                    left: 6.0,
                })
                .style(pill_style(selected)),
            );
        }

        let user_panel = self.user_panel();

        container(column![scrollable(col).height(Length::Fill), user_panel].spacing(0))
            .width(232)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_SIDEBAR)),
                ..Default::default()
            })
            .into()
    }

    fn call_participants(&self) -> Vec<VoiceParticipant> {
        let Some(call) = &self.call else {
            return Vec::new();
        };
        let me = self.current_user_id.clone();
        let mut list: Vec<VoiceParticipant> = self
            .voice_states
            .values()
            .filter(|p| p.channel_id == call.channel_id)
            .cloned()
            .collect();
        if let Some(me_id) = &me {
            if !list.iter().any(|p| &p.id == me_id) {
                list.push(VoiceParticipant {
                    id: me_id.clone(),
                    name: "You".to_string(),
                    channel_id: call.channel_id.clone(),
                    self_mute: self.mic_muted,
                    self_deaf: self.deafened,
                    self_stream: self.screen_sharing,
                });
            }
        }
        if call.is_dm && list.len() < 2 {
            let peer_id = format!("peer:{}", call.channel_id);
            if !list.iter().any(|p| p.id == peer_id) {
                list.push(VoiceParticipant {
                    id: peer_id,
                    name: call.title.clone(),
                    channel_id: call.channel_id.clone(),
                    self_mute: false,
                    self_deaf: false,
                    self_stream: false,
                });
            }
        }
        if list.is_empty() {
            list.push(VoiceParticipant {
                id: "you".to_string(),
                name: "You".to_string(),
                channel_id: call.channel_id.clone(),
                self_mute: self.mic_muted,
                self_deaf: self.deafened,
                self_stream: self.screen_sharing,
            });
        }
        list.sort_by(|a, b| {
            let a_self = me.as_deref() == Some(a.id.as_str()) || a.name == "You";
            let b_self = me.as_deref() == Some(b.id.as_str()) || b.name == "You";
            b_self
                .cmp(&a_self)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        list
    }

    fn participant_tile<'a>(
        &'a self,
        p: &VoiceParticipant,
        speaking: bool,
    ) -> Element<'a, Message> {
        let is_self = self.current_user_id.as_deref() == Some(p.id.as_str()) || p.name == "You";
        let avatar_url = self.avatar_url_for(&p.id);
        let avatar = self.avatar_view(
            &p.name,
            avatar_url.as_deref(),
            84.0,
            if is_self {
                ACCENT
            } else {
                Color::from_rgb(0.35, 0.52, 0.78)
            },
        );
        let avatar = container(avatar)
            .padding(3)
            .style(move |_| container::Style {
                border: Border {
                    color: if speaking { GREEN } else { Color::TRANSPARENT },
                    width: 3.0,
                    radius: 51.0.into(),
                },
                ..Default::default()
            });

        let muted = p.self_mute || p.self_deaf;
        let sub = if speaking {
            "Speaking".to_string()
        } else if p.self_deaf {
            "Deafened".to_string()
        } else if p.self_mute {
            "Muted".to_string()
        } else if p.self_stream {
            "Screen sharing".to_string()
        } else {
            "Connected".to_string()
        };
        let mut body = column![
            avatar,
            text(p.name.clone()).size(14).color(TEXT),
            row![
                icon(
                    if muted { "mic_off" } else { "mic" },
                    if muted { RED } else { FAINT },
                    12.0
                ),
                text(sub).size(11).color(if muted {
                    RED
                } else if speaking {
                    GREEN
                } else {
                    MUTED
                }),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        ]
        .spacing(10)
        .align_x(Alignment::Center);

        if is_self && !muted {
            let pct = self.level_pct();
            body = body.push(
                container(Space::with_width(Length::Fixed(160.0 * pct)))
                    .width(160.0)
                    .height(4)
                    .style(move |_| container::Style {
                        background: Some(iced::Background::Color(if speaking {
                            GREEN
                        } else {
                            alpha(GREEN, 0.35)
                        })),
                        border: Border {
                            radius: 2.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
            );
        }

        container(body)
            .padding(22)
            .width(Length::FillPortion(1))
            .style(move |_| container::Style {
                background: Some(iced::Background::Color(BG_CARD)),
                border: Border {
                    color: if speaking { alpha(GREEN, 0.6) } else { BORDER },
                    width: if speaking { 1.5 } else { 1.0 },
                    radius: 12.0.into(),
                },
                ..Default::default()
            })
            .into()
    }

    fn view_call_screen(&self) -> Element<'_, Message> {
        let Some(call) = &self.call else {
            return Space::with_height(0).into();
        };
        let secs = call.started.elapsed().as_secs();
        let duration = format!("{:02}:{:02}", secs / 60, secs % 60);

        let header = container(
            row![
                icon("phone", GREEN, 15.0),
                text("VOICE CONNECTED")
                    .size(10)
                    .color(GREEN)
                    .font(iced::Font::MONOSPACE),
                Space::with_width(8),
                text(duration.clone()).size(11).color(MUTED),
                Space::with_width(Length::Fill),
                text(self.audio_status.clone()).size(10).color(FAINT),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 10.0,
            right: 16.0,
            bottom: 10.0,
            left: 16.0,
        })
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

        let ns = if self.settings.audio.noise_suppression_enabled {
            "noise suppression on"
        } else {
            "noise suppression off"
        };
        let participants = self.call_participants();
        let speaking = self.speaking();

        let mut grid = column![].spacing(12).align_x(Alignment::Center);
        for chunk in participants.chunks(2) {
            let mut r = row![].spacing(12).width(Length::Fill);
            for p in chunk {
                let self_tile =
                    self.current_user_id.as_deref() == Some(p.id.as_str()) || p.name == "You";
                r = r.push(self.participant_tile(p, self_tile && speaking));
            }
            if chunk.len() == 1 {
                r = r.push(container(Space::with_width(0)).width(Length::FillPortion(1)));
            }
            grid = grid.push(r);
        }

        let stage = container(
            container(
                column![
                    column![
                        text(call.title.clone()).size(20).color(TEXT),
                        row![
                            icon("signal", GREEN, 13.0),
                            text(format!(
                                "{} participant(s) · {duration} · {ns}",
                                participants.len()
                            ))
                            .size(11)
                            .color(FAINT),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(6)
                    .align_x(Alignment::Center),
                    Space::with_height(6),
                    scrollable(grid).height(Length::Fill),
                ]
                .spacing(8),
            )
            .max_width(760.0)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(18)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_CARD)),
                border: Border {
                    color: BORDER,
                    width: 1.0,
                    radius: 12.0.into(),
                },
                ..Default::default()
            }),
        )
        .padding(Padding {
            top: 16.0,
            right: 20.0,
            bottom: 8.0,
            left: 20.0,
        })
        .width(Length::Fill)
        .height(Length::Fill);

        let invite_row = container(
            row![
                button(
                    row![
                        icon("plus", MUTED, 14.0),
                        text("Invite to voice").size(12).color(TEXT),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::InviteToVoice)
                .padding(Padding {
                    top: 8.0,
                    right: 14.0,
                    bottom: 8.0,
                    left: 14.0,
                })
                .style(outline_style()),
                button(
                    row![
                        icon("sparkles", MUTED, 14.0),
                        text("Choose activity").size(12).color(TEXT),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::ChooseActivity)
                .padding(Padding {
                    top: 8.0,
                    right: 14.0,
                    bottom: 8.0,
                    left: 14.0,
                })
                .style(outline_style()),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .center_x(Length::Fill);

        let controls = container(
            row![
                self.call_control(
                    if self.mic_muted { "mic_off" } else { "mic" },
                    if self.mic_muted { "Unmute" } else { "Mute" },
                    self.mic_muted,
                    Message::ToggleMicMute
                ),
                self.call_control(
                    if self.deafened {
                        "headphone_off"
                    } else {
                        "headphones"
                    },
                    if self.deafened { "Undeafen" } else { "Deafen" },
                    self.deafened,
                    Message::ToggleDeafen
                ),
                self.call_control(
                    if self.camera_on {
                        "camera"
                    } else {
                        "camera_off"
                    },
                    if self.camera_on {
                        "Stop video"
                    } else {
                        "Video"
                    },
                    self.camera_on,
                    Message::ToggleCamera
                ),
                self.call_control(
                    "screen",
                    if self.screen_sharing {
                        "Stop share"
                    } else {
                        "Share"
                    },
                    self.screen_sharing,
                    Message::ToggleScreenShare
                ),
                self.call_control("phone_off", "Leave", true, Message::EndCall),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 8.0,
            right: 16.0,
            bottom: 16.0,
            left: 16.0,
        })
        .width(Length::Fill)
        .center_x(Length::Fill);

        container(column![header, stage, invite_row, controls])
            .width(Length::FillPortion(5))
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_CHAT)),
                ..Default::default()
            })
            .into()
    }

    fn call_control<'a>(
        &self,
        icon_name: &str,
        label: &str,
        danger: bool,
        msg: Message,
    ) -> Element<'a, Message> {
        let tint = if danger {
            Color::from_rgb(0.937, 0.42, 0.42)
        } else {
            TEXT
        };
        button(
            row![
                icon(icon_name, tint, 15.0),
                text(label.to_string()).size(12).color(tint),
            ]
            .spacing(7)
            .align_y(Alignment::Center),
        )
        .on_press(msg)
        .padding(Padding {
            top: 9.0,
            right: 16.0,
            bottom: 9.0,
            left: 16.0,
        })
        .style(move |_, status| {
            let hovered = status == button::Status::Hovered;
            button::Style {
                background: Some(iced::Background::Color(if danger {
                    RED
                } else if hovered {
                    alpha(TEXT, 0.08)
                } else {
                    BG_CARD
                })),
                text_color: if danger { Color::WHITE } else { tint },
                border: Border {
                    color: if danger { RED } else { BORDER },
                    width: 1.0,
                    radius: 9.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
    }

    fn view_main_chat(&self) -> Element<'_, Message> {
        // A DM call takes over the chat column; a guild voice channel shows the
        // same call surface while that voice channel is the active one.
        if let Some(call) = &self.call {
            let voice_selected = !self.home_selected
                && self
                    .channels_for_guild()
                    .get(self.selected_channel)
                    .map(|c| c.id == call.channel_id)
                    .unwrap_or(false);
            if call.is_dm || voice_selected {
                return self.view_call_screen();
            }
        }
        if self.home_selected && self.selected_dm_channel.is_none() {
            return self.view_friends_home();
        }
        let (ch_name, subtitle) = if self.home_selected {
            let dm_name = self
                .selected_dm_channel
                .as_ref()
                .and_then(|id| self.dm_channels.iter().find(|c| &c.id == id))
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Direct Message".to_string());
            (dm_name, self.rest_status.clone())
        } else {
            let channels = self.channels_for_guild();
            let current = channels.get(self.selected_channel);
            let ch_name = current
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "No channel".to_string());
            let subtitle = current
                .map(|c| c.topic.clone())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| self.rest_status.clone());
            (ch_name, subtitle)
        };

        let mut header_row = row![
            icon(
                if self.home_selected { "user" } else { "hash" },
                FAINT,
                17.0
            ),
            text(ch_name.clone()).size(15).color(TEXT),
            container(Space::with_height(12))
                .width(1)
                .height(12)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(BORDER)),
                    ..Default::default()
                }),
            text(subtitle).size(11).color(MUTED),
            Space::with_width(Length::Fill),
            text(self.discord_status.clone()).size(10).color(FAINT),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if self.home_selected {
            let dm_call_id = self.selected_dm_channel.clone().unwrap_or_default();
            header_row = header_row.push(icon_button(
                "phone",
                GREEN,
                16.0,
                Message::StartDmCall(dm_call_id),
                false,
            ));
        }
        header_row = header_row.push(icon_button(
            "refresh",
            MUTED,
            15.0,
            Message::RefreshDiscord,
            false,
        ));
        header_row = header_row.push(icon_button(
            "users",
            if self.show_members { ACCENT } else { MUTED },
            16.0,
            Message::ToggleMembers,
            self.show_members,
        ));

        let header = container(header_row)
            .padding(Padding {
                top: 8.0,
                right: 12.0,
                bottom: 8.0,
                left: 16.0,
            })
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
                        (Some(url), _) => format!("[file] {} ({})", att.name, url),
                        (None, Some(p)) => format!("[file] {} ({})", att.name, p.display()),
                        (None, None) => format!("[file] {}", att.name),
                    };
                    body_col = body_col.push(text(label).size(12).color(MUTED));
                }
            }

            msgs = msgs.push(row![avatar, body_col].spacing(10).align_y(Alignment::Start));
        }
        if self.chat.is_empty() {
            msgs = msgs.push(
                text("No messages yet. Log in and pick a channel, or say hello.")
                    .size(13)
                    .color(MUTED),
            );
        }

        let msg_list = scrollable(container(msgs).width(Length::Fill)).height(Length::Fill);

        let composer_hint = format!("Message {ch_name}");
        let mut composer_row = row![
            icon_button("paperclip", MUTED, 16.0, Message::AttachFile, false),
            text_input(&composer_hint, &self.draft)
                .on_input(Message::DraftChanged)
                .on_submit(Message::SendDraft)
                .padding(Padding {
                    top: 8.0,
                    right: 6.0,
                    bottom: 8.0,
                    left: 4.0,
                }),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if !self.settings.appearance.hide_gift_button {
            composer_row = composer_row.push(icon_button(
                "sparkles",
                MUTED,
                15.0,
                Message::RefreshDiscord,
                false,
            ));
        }
        composer_row = composer_row.push(
            button(icon("send", Color::WHITE, 15.0))
                .on_press(Message::SendDraft)
                .padding(8)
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
        let status_dot = |status: &str| {
            let color = match status {
                "online" => GREEN,
                "idle" => ACCENT,
                "dnd" => Color::from_rgb(0.937, 0.267, 0.267),
                _ => MUTED,
            };
            container(Space::with_width(8))
                .width(8)
                .height(8)
                .style(move |_| container::Style {
                    background: Some(iced::Background::Color(color)),
                    border: Border {
                        radius: 4.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
        };
        let roles = self
            .guilds
            .get(self.selected_guild)
            .and_then(|g| self.role_cache.get(&g.id));
        let role_for = |m: &Member| -> Option<&RoleInfo> {
            roles.and_then(|roles| {
                m.role_ids
                    .iter()
                    .filter_map(|id| roles.iter().find(|r| &r.id == id))
                    .max_by_key(|r| r.position)
            })
        };
        let effective_status = |m: &Member| -> String {
            let status = self
                .presence
                .get(&m.id)
                .cloned()
                .unwrap_or_else(|| m.status.clone());
            match status.as_str() {
                "online" | "idle" | "dnd" | "offline" => status,
                // REST-only members have no presence yet. Once the Gateway has a
                // presence snapshot, show them as offline; otherwise keep them in
                // a generic MEMBERS group so the sidebar is never empty.
                _ => {
                    if self.gateway_status.starts_with("Gateway: ready") {
                        "offline".to_string()
                    } else {
                        "unknown".to_string()
                    }
                }
            }
        };
        let group_label = |status: &str| match status {
            "online" => "ONLINE",
            "idle" => "IDLE",
            "dnd" => "DO NOT DISTURB",
            "unknown" => "MEMBERS",
            _ => "OFFLINE",
        };
        let groups: &[&str] = &["online", "idle", "dnd", "unknown", "offline"];

        let title = if self.home_selected {
            "FRIENDS"
        } else {
            "MEMBERS"
        };
        let count = if self.home_selected {
            self.friends.len()
        } else {
            self.members.len()
        };

        let mut col = column![].spacing(2).padding(8);

        if self.home_selected {
            let mut online: Vec<&Friend> = Vec::new();
            let mut offline: Vec<&Friend> = Vec::new();
            for f in &self.friends {
                let status = self
                    .presence
                    .get(&f.id)
                    .map(String::as_str)
                    .unwrap_or("offline");
                if status == "offline" {
                    offline.push(f);
                } else {
                    online.push(f);
                }
            }
            if self.friends.is_empty() {
                col = col.push(text("No friends loaded.").size(12).color(MUTED));
                col = col.push(
                    text("Log in with a Discord user token and press Refresh.")
                        .size(11)
                        .color(MUTED),
                );
            }
            for (label, list) in [("ONLINE", online), ("OFFLINE", offline)] {
                if list.is_empty() {
                    continue;
                }
                col = col.push(
                    container(
                        text(format!("{label} - {}", list.len()))
                            .size(9)
                            .color(MUTED),
                    )
                    .padding([8, 6]),
                );
                for f in list {
                    let avatar = self.avatar_view(
                        &f.name,
                        f.avatar_url.as_deref(),
                        30.0,
                        Color::from_rgb(0.45, 0.55, 0.75),
                    );
                    let status = self
                        .presence
                        .get(&f.id)
                        .map(String::as_str)
                        .unwrap_or("offline");
                    col =
                        col.push(
                            container(
                                row![
                                    avatar,
                                    column![
                                        text(f.name.clone())
                                            .size(13)
                                            .color(if status == "offline" { MUTED } else { TEXT }),
                                        text("Friend").size(10).color(MUTED),
                                    ]
                                    .spacing(1),
                                    Space::with_width(Length::Fill),
                                    status_dot(status),
                                ]
                                .spacing(8)
                                .align_y(Alignment::Center),
                            )
                            .padding([4, 6])
                            .width(Length::Fill),
                        );
                }
            }
        } else {
            if self.members.is_empty() {
                col = col.push(text("No members loaded.").size(12).color(MUTED));
                let hint = if self.members_status.is_empty() {
                    "Log in with a user token to load the real member list.".to_string()
                } else {
                    self.members_status.clone()
                };
                col = col.push(text(hint).size(11).color(MUTED));
            }
            for &group in groups {
                let group_members: Vec<&Member> = self
                    .members
                    .iter()
                    .filter(|m| effective_status(m) == group)
                    .collect();
                if group_members.is_empty() {
                    continue;
                }
                col = col.push(
                    container(
                        text(format!("{} - {}", group_label(group), group_members.len()))
                            .size(9)
                            .color(MUTED),
                    )
                    .padding([10, 6]),
                );
                for m in group_members {
                    let role = role_for(m);
                    let name_color = role.and_then(|r| r.color).unwrap_or_else(|| {
                        if group == "offline" {
                            MUTED
                        } else {
                            m.color
                        }
                    });
                    let subtitle = role.map(|r| r.name.clone()).unwrap_or_else(|| {
                        if group == "offline" {
                            "Offline".to_string()
                        } else {
                            group_label(group).to_string()
                        }
                    });
                    let avatar = self.avatar_view(&m.name, m.avatar_url.as_deref(), 30.0, m.color);
                    col = col.push(
                        container(
                            row![
                                avatar,
                                column![
                                    text(m.name.clone()).size(13).color(name_color),
                                    text(subtitle).size(10).color(MUTED),
                                ]
                                .spacing(1),
                                Space::with_width(Length::Fill),
                                status_dot(group),
                            ]
                            .spacing(8)
                            .align_y(Alignment::Center),
                        )
                        .padding([4, 6])
                        .width(Length::Fill),
                    );
                }
            }
            col = col.push(Space::with_height(8));
        }

        let header = container(
            row![
                text(format!("{title} - {count}")).size(10).color(MUTED),
                Space::with_width(Length::Fill),
                button(text(">>").size(12).color(MUTED))
                    .on_press(Message::ToggleMembers)
                    .padding([2, 6])
                    .style(button::secondary),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([10, 10])
        .width(Length::Fill)
        .style(|_| container::Style {
            border: Border {
                color: BORDER,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        });

        container(column![header, scrollable(col).height(Length::Fill)].spacing(0))
            .width(216)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_SIDEBAR)),
                border: Border {
                    color: BORDER,
                    width: 1.0,
                    radius: 0.0.into(),
                },
                ..Default::default()
            })
            .into()
    }

    fn friend_row<'a>(&'a self, f: &Friend, status_label: &str) -> Element<'a, Message> {
        let avatar = self.avatar_view(
            &f.name,
            f.avatar_url.as_deref(),
            36.0,
            Color::from_rgb(0.45, 0.55, 0.75),
        );
        container(
            row![
                avatar,
                column![
                    text(f.name.clone()).size(14).color(TEXT),
                    text(status_label.to_string()).size(11).color(MUTED),
                ]
                .spacing(2)
                .width(Length::Fill),
                friend_row_actions(f),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 8.0,
            right: 12.0,
            bottom: 8.0,
            left: 12.0,
        })
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_CHAT)),
            border: Border {
                color: BORDER,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        })
        .into()
    }

    fn view_friends_home(&self) -> Element<'_, Message> {
        let tab_btn = |label: &'static str, tab: FriendsTab| {
            let active = self.friends_tab == tab;
            button(
                text(label)
                    .size(13)
                    .color(if active { TEXT } else { MUTED }),
            )
            .on_press(Message::FriendsTabSelected(tab))
            .padding(Padding {
                top: 6.0,
                right: 12.0,
                bottom: 6.0,
                left: 12.0,
            })
            .style(pill_style(active))
        };

        let header = container(
            row![
                tab_btn("Friends", FriendsTab::Friends),
                tab_btn("Online", FriendsTab::Online),
                tab_btn("All", FriendsTab::All),
                tab_btn("Add Friend", FriendsTab::AddFriend),
                Space::with_width(Length::Fill),
                icon_button("refresh", MUTED, 15.0, Message::RefreshDiscord, false),
                icon_button(
                    "user",
                    MUTED,
                    15.0,
                    Message::SwitchScreen(Screen::Account),
                    false
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 8.0,
            right: 12.0,
            bottom: 8.0,
            left: 16.0,
        })
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_CHAT)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        });

        let search = container(
            row![
                icon("search", FAINT, 13.0),
                text_input("Search", &self.friend_search)
                    .on_input(Message::FriendSearchChanged)
                    .size(12)
                    .padding(2),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 8.0,
            right: 10.0,
            bottom: 8.0,
            left: 10.0,
        })
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_RAIL)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        });

        let mut list = column![].spacing(2);
        let mut content = column![].spacing(0);

        if self.friends_tab == FriendsTab::AddFriend {
            let card = container(
                column![
                    text("ADD FRIEND")
                        .size(10)
                        .color(FAINT)
                        .font(iced::Font::MONOSPACE),
                    text("You can add friends with their Discord username.")
                        .size(13)
                        .color(TEXT),
                    row![
                        text_input("username", &self.friend_query)
                            .on_input(Message::FriendQueryChanged)
                            .on_submit(Message::SendFriendRequest)
                            .padding(10),
                        button(text("Send Friend Request").size(12).color(Color::WHITE))
                            .on_press(Message::SendFriendRequest)
                            .padding(Padding {
                                top: 9.0,
                                right: 14.0,
                                bottom: 9.0,
                                left: 14.0,
                            })
                            .style(accent_style()),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    text(self.friends_status.clone()).size(11).color(MUTED),
                ]
                .spacing(10),
            )
            .padding(16)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_CARD)),
                border: Border {
                    color: BORDER,
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            });
            list = list.push(card);
        } else {
            content = content.push(container(search).padding(Padding {
                top: 10.0,
                right: 12.0,
                bottom: 4.0,
                left: 12.0,
            }));

            let q = self.friend_search.trim().to_lowercase();
            let matches = |f: &Friend| q.is_empty() || f.name.to_lowercase().contains(&q);
            let status_of = |id: &str| {
                self.presence
                    .get(id)
                    .map(|s| s.as_str())
                    .unwrap_or("offline")
            };

            let mut sections: Vec<(String, Vec<(&Friend, String)>)> = Vec::new();
            match self.friends_tab {
                FriendsTab::Friends | FriendsTab::Online | FriendsTab::All => {
                    let mut online: Vec<(&Friend, String)> = Vec::new();
                    let mut offline: Vec<(&Friend, String)> = Vec::new();
                    for f in self.friends.iter().filter(|f| f.kind == 1 && matches(f)) {
                        let status = status_of(&f.id);
                        let label = friend_status_label(status).to_string();
                        if friend_is_online(status) {
                            online.push((f, label));
                        } else {
                            offline.push((f, label));
                        }
                    }
                    match self.friends_tab {
                        FriendsTab::Online => {
                            sections.push((format!("ONLINE — {}", online.len()), online));
                        }
                        FriendsTab::All => {
                            let n = online.len() + offline.len();
                            let mut all = online;
                            all.extend(offline);
                            sections.push((format!("ALL FRIENDS — {n}"), all));
                        }
                        _ => {
                            sections.push((format!("ONLINE — {}", online.len()), online));
                            sections.push((format!("OFFLINE — {}", offline.len()), offline));
                        }
                    }
                }
                FriendsTab::Pending => {
                    let items = self
                        .friends
                        .iter()
                        .filter(|f| (f.kind == 3 || f.kind == 4) && matches(f))
                        .map(|f| {
                            (
                                f,
                                if f.kind == 3 {
                                    "Incoming friend request".to_string()
                                } else {
                                    "Outgoing friend request".to_string()
                                },
                            )
                        })
                        .collect::<Vec<_>>();
                    sections.push((format!("PENDING — {}", items.len()), items));
                }
                FriendsTab::Blocked => {
                    let items = self
                        .friends
                        .iter()
                        .filter(|f| f.kind == 2 && matches(f))
                        .map(|f| (f, "Blocked".to_string()))
                        .collect::<Vec<_>>();
                    sections.push((format!("BLOCKED — {}", items.len()), items));
                }
                FriendsTab::AddFriend => {}
            }

            let total: usize = sections.iter().map(|(_, items)| items.len()).sum();
            if total == 0 {
                let empty = match self.friends_tab {
                    FriendsTab::Friends | FriendsTab::Online | FriendsTab::All => {
                        "No friends to show. Log in with a user token, or add a friend."
                    }
                    FriendsTab::Pending => "No pending friend requests.",
                    FriendsTab::Blocked => "No blocked users.",
                    FriendsTab::AddFriend => "",
                };
                list = list.push(
                    container(text(empty.to_string()).size(13).color(MUTED)).padding(Padding {
                        top: 16.0,
                        right: 16.0,
                        bottom: 16.0,
                        left: 16.0,
                    }),
                );
            }

            for (title, items) in sections {
                if items.is_empty() {
                    continue;
                }
                list = list.push(
                    container(
                        text(title)
                            .size(10)
                            .color(FAINT)
                            .font(iced::Font::MONOSPACE),
                    )
                    .padding(Padding {
                        top: 10.0,
                        right: 12.0,
                        bottom: 4.0,
                        left: 12.0,
                    })
                    .width(Length::Fill),
                );
                for (f, label) in items {
                    list = list.push(self.friend_row(f, label.as_str()));
                }
            }
        }

        content = content.push(
            scrollable(container(list).padding(Padding {
                top: 4.0,
                right: 12.0,
                bottom: 12.0,
                left: 12.0,
            }))
            .height(Length::Fill),
        );

        column![header, content]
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

        let close_bar = container(
            row![
                Space::with_width(Length::Fill),
                button(text("Close").size(12).color(TEXT))
                    .on_press(Message::SwitchScreen(Screen::Chat))
                    .padding([5, 12])
                    .style(button::secondary),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 24])
        .width(Length::Fill);

        let main = container(column![close_bar, content].spacing(0))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(BG_CHAT)),
                ..Default::default()
            });

        row![self.view_settings_sidebar(), main]
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_settings_sidebar(&self) -> Element<'_, Message> {
        let nav_button = |label: &'static str, screen: Screen| {
            let active = self.screen == screen;
            button(
                text(label)
                    .size(12.5)
                    .color(if active { Color::WHITE } else { MUTED }),
            )
            .on_press(Message::SwitchScreen(screen))
            .width(Length::Fill)
            .padding([7, 10])
            .style(if active {
                button::primary
            } else {
                button::secondary
            })
        };

        container(
            column![
                row![
                    text("ASHCORD").size(11).color(ACCENT),
                    Space::with_width(Length::Fill),
                    button(text("x").size(14).color(MUTED))
                        .on_press(Message::SwitchScreen(Screen::Chat))
                        .padding([2, 8])
                        .style(button::secondary),
                ]
                .align_y(Alignment::Center),
                Space::with_height(10),
                text("SOUND").size(9).color(MUTED),
                nav_button("Devices & DSP", Screen::VoiceSettings),
                nav_button("Appearance", Screen::Appearance),
                Space::with_height(8),
                text("EXTENSIONS").size(9).color(MUTED),
                nav_button("Plugins", Screen::Plugins),
                nav_button("Account", Screen::Account),
                Space::with_height(Length::Fill),
                text(format!(
                    "{} input / {} output devices",
                    self.input_devices.len(),
                    self.output_devices.len()
                ))
                .size(10)
                .color(MUTED),
                text(format!("Settings: {}", self.paths.settings_file.display()))
                    .size(9)
                    .color(MUTED),
            ]
            .spacing(3)
            .padding(12)
            .width(216),
        )
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(BG_RAIL)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 0.0.into(),
            },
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

        let mut input_options = vec![DEFAULT_DEVICE_LABEL.to_string()];
        input_options.extend(self.input_devices.iter().cloned());
        let mut output_options = vec![DEFAULT_DEVICE_LABEL.to_string()];
        output_options.extend(self.output_devices.iter().cloned());
        let input_selected = self
            .settings
            .audio
            .input_device
            .clone()
            .unwrap_or_else(|| DEFAULT_DEVICE_LABEL.to_string());
        let output_selected = self
            .settings
            .audio
            .output_device
            .clone()
            .unwrap_or_else(|| DEFAULT_DEVICE_LABEL.to_string());

        let label = |s: &'static str| text(s).size(10).color(MUTED);

        let devices_card = card(column![
            row![
                text("Devices").size(14).color(TEXT),
                Space::with_width(Length::Fill),
                button(text("Refresh").size(11).color(TEXT))
                    .on_press(Message::RefreshAudioDevices)
                    .padding([4, 9])
                    .style(button::secondary),
            ]
            .align_y(Alignment::Center),
            row![
                column![
                    label("INPUT"),
                    pick_list(
                        input_options,
                        Some(input_selected.clone()),
                        Message::SelectInputDevice
                    )
                    .width(Length::Fill),
                ]
                .spacing(4)
                .width(Length::Fill),
                column![
                    label("OUTPUT"),
                    pick_list(
                        output_options,
                        Some(output_selected.clone()),
                        Message::SelectOutputDevice
                    )
                    .width(Length::Fill),
                ]
                .spacing(4)
                .width(Length::Fill),
            ]
            .spacing(16),
            row![
                column![
                    row![
                        label("INPUT VOLUME"),
                        Space::with_width(Length::Fill),
                        text(format!("{}%", self.settings.audio.input_volume))
                            .size(11)
                            .color(TEXT),
                    ],
                    slider(
                        0.0..=200.0,
                        f32::from(self.settings.audio.input_volume),
                        Message::InputVolumeChanged
                    )
                    .step(1.0),
                ]
                .spacing(4)
                .width(Length::Fill),
                column![
                    row![
                        label("OUTPUT VOLUME"),
                        Space::with_width(Length::Fill),
                        text(format!("{}%", self.settings.audio.output_volume))
                            .size(11)
                            .color(TEXT),
                    ],
                    slider(
                        0.0..=100.0,
                        f32::from(self.settings.audio.output_volume),
                        Message::OutputVolumeChanged
                    )
                    .step(1.0),
                ]
                .spacing(4)
                .width(Length::Fill),
            ]
            .spacing(16),
            text(format!(
                "Active input: {} | output: {}",
                self.settings
                    .audio
                    .input_device
                    .as_deref()
                    .unwrap_or("system default"),
                self.settings
                    .audio
                    .output_device
                    .as_deref()
                    .unwrap_or("system default")
            ))
            .size(11)
            .color(MUTED),
        ]);

        let dsp_card = card(column![
            row![
                text("Noise suppression (RNNoise)").size(14).color(TEXT),
                Space::with_width(8),
                text("LOCAL").size(9).color(MUTED),
            ]
            .align_y(Alignment::Center),
            checkbox(
                "Enable noise suppression",
                self.settings.audio.noise_suppression_enabled
            )
            .on_toggle(Message::ToggleNoiseSuppression),
            text(format!(
                "Suppression strength: {:.0}%",
                self.settings.audio.noise_suppression_strength * 100.0
            ))
            .size(12)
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
            .size(12)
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
            .size(12)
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
        ]);

        let meter_card = card(column![
            row![
                text("Live meter").size(14).color(TEXT),
                Space::with_width(Length::Fill),
                text(gate_label)
                    .size(9)
                    .color(if self.level.gate_open { GREEN } else { MUTED }),
            ]
            .align_y(Alignment::Center),
            text(self.audio_status.clone()).size(11).color(MUTED),
            text(format!(
                "Input: {:.1} dBFS (peak {:.1} dBFS)",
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
        ]);

        let routing_card = card(column![
            text("Routing / processing").size(14).color(TEXT),
            checkbox("Echo cancellation", self.settings.audio.echo_cancellation)
                .on_toggle(Message::ToggleEchoCancellation),
            checkbox("Automatic gain control", self.settings.audio.auto_gain)
                .on_toggle(Message::ToggleAutoGain),
            checkbox("Voice activity detection", self.settings.audio.vad_enabled)
                .on_toggle(Message::ToggleVadEnabled),
            checkbox("Packet priority (QoS)", self.settings.audio.qos_priority)
                .on_toggle(Message::ToggleQosPriority),
            row![
                label("APP ATTENUATION WHILE SPEAKING"),
                Space::with_width(Length::Fill),
                text(format!("{}%", self.settings.audio.attenuation))
                    .size(11)
                    .color(TEXT),
            ],
            slider(
                0.0..=100.0,
                f32::from(self.settings.audio.attenuation),
                Message::AttenuationChanged
            )
            .step(1.0),
        ]);

        let panel = column![
            text("Sound").size(20).color(TEXT),
            text("Capture -> gate -> RNNoise (nnnoiseless) -> VAD/level meter.")
                .size(12)
                .color(MUTED),
            devices_card,
            dsp_card,
            meter_card,
            routing_card,
        ]
        .spacing(14)
        .padding([20, 28])
        .max_width(760);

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
            text("Appearance").size(20).color(TEXT),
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
        .padding([20, 28])
        .max_width(760);

        scrollable(container(panel).width(Length::Fill)).into()
    }

    fn view_plugins(&self) -> Element<'_, Message> {
        let mut list = column![
            text("Plugins").size(20).color(TEXT),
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

        scrollable(container(list.padding([20, 28])).width(Length::Fill)).into()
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
            text("Account").size(20).color(TEXT),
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
        .padding([20, 28])
        .max_width(760);

        scrollable(container(panel).width(Length::Fill)).into()
    }
}

fn friend_is_online(status: &str) -> bool {
    matches!(status, "online" | "idle" | "dnd")
}

fn friend_status_label(status: &str) -> &'static str {
    match status {
        "online" => "Online",
        "idle" => "Idle",
        "dnd" => "Do Not Disturb",
        _ => "Offline",
    }
}

/// Per-row actions depend on the relationship type: message/remove for friends,
/// accept/ignore for incoming, cancel for outgoing, unblock for blocked.
fn friend_row_actions<'a>(f: &Friend) -> Element<'a, Message> {
    let mut row = row![].spacing(2).align_y(Alignment::Center);
    match f.kind {
        3 => {
            row = row
                .push(icon_button(
                    "check",
                    GREEN,
                    16.0,
                    Message::AcceptFriend(f.id.clone()),
                    false,
                ))
                .push(icon_button(
                    "x",
                    RED,
                    16.0,
                    Message::RemoveRelationship(f.id.clone()),
                    false,
                ));
        }
        4 => {
            row = row.push(icon_button(
                "x",
                MUTED,
                16.0,
                Message::RemoveRelationship(f.id.clone()),
                false,
            ));
        }
        2 => {
            row = row.push(icon_button(
                "x",
                MUTED,
                16.0,
                Message::RemoveRelationship(f.id.clone()),
                false,
            ));
        }
        _ => {
            row = row
                .push(icon_button(
                    "message",
                    MUTED,
                    16.0,
                    Message::OpenFriendDm(f.id.clone()),
                    false,
                ))
                .push(icon_button(
                    "x",
                    MUTED,
                    16.0,
                    Message::RemoveRelationship(f.id.clone()),
                    false,
                ));
        }
    }
    row.into()
}

fn clean_name(input: &str) -> String {
    // iced's default font has no emoji glyphs; strip them so names don't render
    // as tofu boxes (e.g. "👋welcome" -> "welcome").
    let mut out = String::with_capacity(input.len());
    let mut last_space = false;
    for ch in input.chars() {
        let cp = ch as u32;
        let is_emoji = (0x1F000..=0x1FAFF).contains(&cp)
            || (0x2600..=0x27BF).contains(&cp)
            || (0xFE00..=0xFE0F).contains(&cp)
            || (0x1F1E6..=0x1F1FF).contains(&cp)
            || cp == 0x200D
            || cp == 0x20E3;
        if is_emoji {
            continue;
        }
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        input.trim().to_string()
    } else {
        trimmed.to_string()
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

//! Real Discord voice transport.
//!
//! The UI used to only signal voice state over the main gateway, which is why
//! other users never heard anything: no voice websocket, no UDP/RTP, no Opus.
//! This module runs Songbird on a dedicated thread and wires it to:
//!
//! * the main gateway (to send op 4 voice-state updates),
//! * the audio engine (48 kHz mono mic in, decoded call audio out),
//! * the UI (connection lifecycle events).
//!
//! Songbird also negotiates Discord's mandatory DAVE end-to-end encryption.

use ashcord_core::gateway::GatewayCommand;
use ashcord_media::{MediaCommand, VOICE_SAMPLE_RATE};
use crossbeam_channel::{Receiver, Sender};
use songbird::{
    driver::{DecodeConfig, DecodeMode},
    events::{CoreEvent, Event, EventContext, EventHandler},
    id::{ChannelId, GuildId, UserId},
    input::{core::io::MediaSource, Input, RawAdapter},
    shards::{Shard, VoiceUpdate},
    Call, Config,
};
use std::io::{self, Read, Seek, SeekFrom};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Commands sent from the UI thread into the voice runtime.
pub enum VoiceCommand {
    /// Join a voice channel. `channel_id`/`guild_id`/`user_id` are
    /// Discord snowflakes as strings. For DM calls `guild_id` is the DM channel
    /// id (that is how Discord addresses the voice server for a private call).
    Join {
        guild_id: String,
        channel_id: String,
        user_id: String,
        self_mute: bool,
        self_deaf: bool,
        is_dm: bool,
    },
    /// `VOICE_STATE_UPDATE` for our own user (session id + current channel).
    SelfState {
        session_id: String,
        channel_id: Option<String>,
    },
    /// `VOICE_SERVER_UPDATE` (voice server endpoint + token).
    ServerUpdate { endpoint: String, token: String },
    /// Stop the current call and send op 4 with `channel_id: null`.
    Leave,
    /// Push self-mute/self-deafen to Discord.
    SetMute { mute: bool, deafen: bool },
}

/// Events reported back to the UI.
#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Connected,
    Disconnected(String),
    Error(String),
}

/// Handle owned by the UI thread.
pub struct VoiceEngine {
    cmd_tx: Sender<VoiceCommand>,
    event_rx: Receiver<VoiceEvent>,
    _thread: Option<thread::JoinHandle<()>>,
}

impl VoiceEngine {
    /// Spawn the voice runtime.
    ///
    /// `mic_rx` carries processed 48 kHz mono microphone frames; `audio_tx`
    /// accepts decoded remote audio for playback; `gateway_tx` is used to send
    /// op 4 voice-state updates through the app's own gateway connection.
    pub fn spawn(
        mic_rx: Receiver<Vec<f32>>,
        audio_tx: Sender<MediaCommand>,
        gateway_tx: Sender<GatewayCommand>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let handle = thread::Builder::new()
            .name("ashcord-voice".into())
            .spawn(move || {
                let panic_events = event_tx.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_voice_loop(mic_rx, audio_tx, gateway_tx, cmd_rx, event_tx);
                }));
                if outcome.is_err() {
                    // A dead voice thread must not look like a healthy call.
                    let _ = panic_events.send(VoiceEvent::Error(
                        "voice runtime crashed; see logs".to_string(),
                    ));
                }
            })
            .ok();
        Self {
            cmd_tx,
            event_rx,
            _thread: handle,
        }
    }

    pub fn send(&self, cmd: VoiceCommand) -> Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| "voice runtime is not running".to_string())
    }

    pub fn try_recv(&self) -> Option<VoiceEvent> {
        self.event_rx.try_recv().ok()
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(VoiceCommand::Leave);
    }
}

/// Sends voice-state updates over the app's main gateway connection.
struct GatewayShard {
    tx: Sender<GatewayCommand>,
    /// DM calls are joined with op 4 and no guild id; guild calls name the
    /// guild. Both go through the same connection.
    dm: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl VoiceUpdate for GatewayShard {
    async fn update_voice_state(
        &self,
        guild_id: GuildId,
        channel_id: Option<ChannelId>,
        self_deaf: bool,
        self_mute: bool,
    ) -> songbird::error::JoinResult<()> {
        let cmd = if self.dm.load(Ordering::SeqCst) {
            // Private calls: op 4 with `guild_id: null` and the DM channel.
            match channel_id {
                Some(channel) => GatewayCommand::JoinVoice {
                    guild_id: None,
                    channel_id: channel.to_string(),
                    self_mute,
                    self_deaf,
                },
                None => GatewayCommand::LeaveVoice { guild_id: None },
            }
        } else {
            match channel_id {
                Some(channel) => GatewayCommand::JoinVoice {
                    guild_id: Some(guild_id.to_string()),
                    channel_id: channel.to_string(),
                    self_mute,
                    self_deaf,
                },
                None => GatewayCommand::LeaveVoice {
                    guild_id: Some(guild_id.to_string()),
                },
            }
        };
        self.tx
            .send(cmd)
            .map_err(|_| songbird::error::JoinError::NoSender)
    }
}

/// Live microphone byte source for Songbird's raw PCM adapter.
struct MicSource {
    rx: Receiver<Vec<f32>>,
    pending: Vec<u8>,
    offset: usize,
}

impl MicSource {
    fn new(rx: Receiver<Vec<f32>>) -> Self {
        Self {
            rx,
            pending: Vec::new(),
            offset: 0,
        }
    }
}

impl Read for MicSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }

        if self.offset >= self.pending.len() {
            self.pending.clear();
            self.offset = 0;
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(chunk) if !chunk.is_empty() => {
                    self.pending.reserve(chunk.len() * 4);
                    for sample in chunk {
                        self.pending.extend_from_slice(&sample.to_le_bytes());
                    }
                }
                _ => {
                    // No capture data (muted, no device, or the engine is
                    // restarting). Return one frame of silence rather than 0,
                    // which symphonia would read as end-of-stream. Keep the
                    // byte count a whole number of f32 samples so the PCM
                    // reader never sees a torn sample.
                    let mut silence = out.len().min(960 * 4);
                    if silence >= 4 {
                        silence &= !3;
                    }
                    for byte in &mut out[..silence] {
                        *byte = 0;
                    }
                    return Ok(silence);
                }
            }
        }

        let available = self.pending.len() - self.offset;
        let take = available.min(out.len());
        out[..take].copy_from_slice(&self.pending[self.offset..self.offset + take]);
        self.offset += take;
        // Return as soon as one capture chunk is drained so microphone latency
        // stays at ~one callback instead of accumulating into a full read size.
        Ok(take)
    }
}

impl MediaSource for MicSource {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

impl Seek for MicSource {
    fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "live microphone stream is not seekable",
        ))
    }
}

/// Mixes every user's decoded 20 ms frame into one stereo buffer for playback.
struct AudioSink {
    audio: Sender<MediaCommand>,
}

#[async_trait::async_trait]
impl EventHandler for AudioSink {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        if let EventContext::VoiceTick(tick) = ctx {
            let mut mixed: Vec<i32> = Vec::new();
            for data in tick.speaking.values() {
                let Some(pcm) = &data.decoded_voice else {
                    continue;
                };
                if mixed.len() < pcm.len() {
                    mixed.resize(pcm.len(), 0);
                }
                for (slot, sample) in mixed.iter_mut().zip(pcm.iter()) {
                    *slot += i32::from(*sample);
                }
            }

            if !mixed.is_empty() {
                let samples = mixed
                    .into_iter()
                    .map(|sample| {
                        let clamped = sample.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                        clamped as f32 / 32768.0
                    })
                    .collect();
                let _ = self.audio.try_send(MediaCommand::PlayRemoteAudio {
                    samples,
                    sample_rate: VOICE_SAMPLE_RATE,
                });
            }
        }
        None
    }
}

/// Reports connection lifecycle changes to the UI.
struct Lifecycle {
    events: Sender<VoiceEvent>,
}

#[async_trait::async_trait]
impl EventHandler for Lifecycle {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        match ctx {
            EventContext::DriverConnect(_) | EventContext::DriverReconnect(_) => {
                let _ = self.events.try_send(VoiceEvent::Connected);
            }
            EventContext::DriverDisconnect(_) => {
                let _ = self.events.try_send(VoiceEvent::Disconnected(
                    "voice driver disconnected".to_string(),
                ));
            }
            _ => {}
        }
        None
    }
}

fn parse_id(value: &str) -> Option<NonZeroU64> {
    value.parse::<u64>().ok().and_then(NonZeroU64::new)
}

/// Construct a Songbird `Call` with the mic source and lifecycle handlers.
///
/// Songbird's driver spawns Tokio tasks (event processor, mixer, connection
/// driver) while `Call::from_config` runs. That must happen inside a Tokio
/// runtime context; otherwise the voice thread panics with "there is no
/// reactor running" and no op-4/voice websocket is ever created.
fn build_call(
    runtime: &tokio::runtime::Runtime,
    guild: GuildId,
    user: UserId,
    shard: Arc<dyn VoiceUpdate + Send + Sync>,
    mic_rx: &Receiver<Vec<f32>>,
    audio_tx: &Sender<MediaCommand>,
    event_tx: &Sender<VoiceEvent>,
) -> Call {
    let mut config = Config::default();
    config.decode_mode = DecodeMode::Decode(DecodeConfig::default());

    let _guard = runtime.enter();
    let mut call = Call::from_config(guild, Shard::Generic(shard), user, config);
    call.add_global_event(
        Event::Core(CoreEvent::VoiceTick),
        AudioSink {
            audio: audio_tx.clone(),
        },
    );
    call.add_global_event(
        Event::Core(CoreEvent::DriverConnect),
        Lifecycle {
            events: event_tx.clone(),
        },
    );
    call.add_global_event(
        Event::Core(CoreEvent::DriverReconnect),
        Lifecycle {
            events: event_tx.clone(),
        },
    );
    call.add_global_event(
        Event::Core(CoreEvent::DriverDisconnect),
        Lifecycle {
            events: event_tx.clone(),
        },
    );

    call.play_input(Input::from(RawAdapter::new(
        MicSource::new(mic_rx.clone()),
        VOICE_SAMPLE_RATE,
        1,
    )));
    call
}

fn run_voice_loop(
    mic_rx: Receiver<Vec<f32>>,
    audio_tx: Sender<MediaCommand>,
    gateway_tx: Sender<GatewayCommand>,
    cmd_rx: Receiver<VoiceCommand>,
    event_tx: Sender<VoiceEvent>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = event_tx.send(VoiceEvent::Error(format!("voice runtime: {error}")));
            return;
        }
    };

    let shard_dm = Arc::new(AtomicBool::new(false));
    let shard: Arc<dyn VoiceUpdate + Send + Sync> = Arc::new(GatewayShard {
        tx: gateway_tx,
        dm: shard_dm.clone(),
    });

    let mut call: Option<Call> = None;

    loop {
        let command = match cmd_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(command) => command,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };

        match command {
            VoiceCommand::Join {
                guild_id,
                channel_id,
                user_id,
                self_mute,
                self_deaf,
                is_dm,
            } => {
                let (Some(guild), Some(channel), Some(user)) = (
                    parse_id(&guild_id),
                    parse_id(&channel_id),
                    parse_id(&user_id),
                ) else {
                    let _ = event_tx.send(VoiceEvent::Error(
                        "voice join failed: invalid Discord id".to_string(),
                    ));
                    continue;
                };

                if let Some(mut previous) = call.take() {
                    let _ = runtime.block_on(previous.leave());
                }

                // The shard must be told before this `join()` runs: it emits
                // op 4, with no guild id for a DM call. Set the mode after
                // leaving the previous call so a switch guild <-> DM still
                // leaves the old call correctly.
                shard_dm.store(is_dm, Ordering::SeqCst);

                let guild = GuildId(guild);
                let channel = ChannelId(channel);
                let user = UserId(user);

                let mut new_call = build_call(
                    &runtime,
                    guild,
                    user,
                    shard.clone(),
                    &mic_rx,
                    &audio_tx,
                    &event_tx,
                );

                let _ = audio_tx.send(MediaCommand::ClearRemoteAudio);
                let _ = audio_tx.send(MediaCommand::SetVoiceDeafened(self_deaf));

                match runtime.block_on(new_call.join(channel)) {
                    Ok(join) => {
                        let events = event_tx.clone();
                        runtime.spawn(async move {
                            if let Err(error) = join.await {
                                let _ = events
                                    .try_send(VoiceEvent::Error(format!("voice join: {error}")));
                            }
                        });
                        // Keep Discord's mute/deafen flags in sync from the
                        // first voice-state update onward.
                        let _ = runtime.block_on(new_call.mute(self_mute));
                        let _ = runtime.block_on(new_call.deafen(self_deaf));
                        call = Some(new_call);
                    }
                    Err(error) => {
                        let _ = event_tx.send(VoiceEvent::Error(format!("voice join: {error}")));
                    }
                }
            }
            VoiceCommand::SelfState {
                session_id,
                channel_id,
            } => {
                if let Some(active) = call.as_mut() {
                    match channel_id.as_deref().and_then(parse_id) {
                        Some(channel) => {
                            active.update_state(session_id, Some(ChannelId(channel)));
                        }
                        None => {
                            active.update_state(session_id, None::<ChannelId>);
                            call = None;
                            let _ = audio_tx.send(MediaCommand::ClearRemoteAudio);
                        }
                    }
                }
            }
            VoiceCommand::ServerUpdate { endpoint, token } => {
                if let Some(active) = call.as_mut() {
                    active.update_server(endpoint, token);
                }
            }
            VoiceCommand::Leave => {
                if let Some(mut active) = call.take() {
                    let _ = runtime.block_on(active.leave());
                }
                let _ = audio_tx.send(MediaCommand::ClearRemoteAudio);
            }
            VoiceCommand::SetMute { mute, deafen } => {
                if let Some(active) = call.as_mut() {
                    let _ = runtime.block_on(active.mute(mute));
                    let _ = runtime.block_on(active.deafen(deafen));
                }
                let _ = audio_tx.send(MediaCommand::SetVoiceDeafened(deafen));
            }
        }
    }

    if let Some(mut active) = call.take() {
        let _ = runtime.block_on(active.leave());
    }
    let _ = audio_tx.send(MediaCommand::ClearRemoteAudio);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoopShard;

    #[async_trait::async_trait]
    impl VoiceUpdate for NoopShard {
        async fn update_voice_state(
            &self,
            _guild_id: GuildId,
            _channel_id: Option<ChannelId>,
            _self_deaf: bool,
            _self_mute: bool,
        ) -> songbird::error::JoinResult<()> {
            Ok(())
        }
    }

    /// Regression: constructing a `Call` off-runtime used to panic with
    /// "there is no reactor running", killing the voice thread before any op-4
    /// or voice websocket existed.
    #[test]
    fn call_construction_has_tokio_context() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("voice runtime");
        let (mic_tx, mic_rx) = crossbeam_channel::unbounded::<Vec<f32>>();
        let (_audio_tx, _audio_rx) = crossbeam_channel::unbounded::<MediaCommand>();
        let (_event_tx, _event_rx) = crossbeam_channel::unbounded::<VoiceEvent>();
        let shard: Arc<dyn VoiceUpdate + Send + Sync> = Arc::new(NoopShard);

        let call = build_call(
            &runtime,
            GuildId(NonZeroU64::new(1).unwrap()),
            UserId(NonZeroU64::new(2).unwrap()),
            shard,
            &mic_rx,
            &_audio_tx,
            &_event_tx,
        );
        drop(call);
        drop(mic_tx);
    }
}

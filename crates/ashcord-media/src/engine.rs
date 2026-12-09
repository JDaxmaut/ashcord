use crate::{AudioLevel, Error, MediaCommand, MediaEvent, NoiseSuppressionConfig, Result};
use crossbeam_channel::{Receiver, Sender};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc,
};
use std::thread;
use std::time::Duration;

pub struct AudioEngine {
    cmd_tx: Sender<MediaCommand>,
    event_rx: Receiver<MediaEvent>,
    mic_rx: Receiver<Vec<f32>>,
    running: Arc<AtomicBool>,
    _thread: Option<thread::JoinHandle<()>>,
}

impl AudioEngine {
    pub fn spawn(initial: NoiseSuppressionConfig) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        // Processed microphone audio for the voice transport, always 48 kHz
        // mono. Bounded: if the transport stalls we drop audio instead of
        // building unbounded latency.
        let (mic_tx, mic_rx) = crossbeam_channel::bounded(64);
        let running = Arc::new(AtomicBool::new(true));
        let running_thread = running.clone();
        let handle = thread::Builder::new()
            .name("ashcord-audio".into())
            .spawn(move || run_audio_loop(initial, cmd_rx, event_tx, running_thread, mic_tx))
            .ok();
        Self {
            cmd_tx,
            event_rx,
            mic_rx,
            running,
            _thread: handle,
        }
    }

    pub fn send(&self, cmd: MediaCommand) -> Result<()> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| Error::Stream("audio command channel closed".into()))
    }

    pub fn command_sender(&self) -> Sender<MediaCommand> {
        self.cmd_tx.clone()
    }

    /// 48 kHz mono processed microphone frames for the voice transport.
    pub fn mic_receiver(&self) -> Receiver<Vec<f32>> {
        self.mic_rx.clone()
    }

    pub fn try_recv(&self) -> Option<MediaEvent> {
        self.event_rx.try_recv().ok()
    }

    pub fn receiver(&self) -> Receiver<MediaEvent> {
        self.event_rx.clone()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        let _ = self.cmd_tx.send(MediaCommand::StopInput);
    }
}

fn run_audio_loop(
    mut config: NoiseSuppressionConfig,
    cmd_rx: Receiver<MediaCommand>,
    event_tx: Sender<MediaEvent>,
    running: Arc<AtomicBool>,
    mic_tx: Sender<Vec<f32>>,
) {
    let mut mic_test = false;
    let mut input_active = false;
    let mut input_gain = 1.0f32;
    let mut output_gain = 1.0f32;
    let mut input_device: Option<String> = None;
    let mut output_device: Option<String> = None;
    let mut _stream_holder: Option<CpalStreamHolder> = None;
    let mut last_level_emit = std::time::Instant::now();

    // Mic samples are only forwarded to the voice transport when a call wants
    // them; the capture stream itself stays alive for metering.
    let voice_capture = Arc::new(AtomicBool::new(false));
    let voice_deafened = Arc::new(AtomicBool::new(false));
    let voice_gain = Arc::new(AtomicU32::new(output_gain.to_bits()));
    // Call playback runs independently of the mic-test loopback so remote
    // audio is audible even when no capture stream is active.
    let mut voice_out = VoiceOutput::start(output_device.as_deref(), voice_gain.clone()).ok();

    while running.load(Ordering::SeqCst) {
        let mut restart_input = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                MediaCommand::SetConfig(cfg) => {
                    config = cfg.clamped();
                    if let Some(holder) = _stream_holder.as_ref() {
                        holder.set_config(config.clone());
                    }
                }
                MediaCommand::SetMicTest(enabled) => {
                    mic_test = enabled;
                    if let Some(holder) = _stream_holder.as_ref() {
                        holder.set_mic_test(enabled);
                    }
                    if enabled && !input_active {
                        match start_input(
                            config.clone(),
                            mic_test,
                            input_gain,
                            output_gain,
                            input_device.as_deref(),
                            output_device.as_deref(),
                            event_tx.clone(),
                            mic_tx.clone(),
                            voice_capture.clone(),
                        ) {
                            Ok(holder) => {
                                let name = holder.device_name.clone();
                                let sr = holder.sample_rate;
                                _stream_holder = Some(holder);
                                input_active = true;
                                let _ = event_tx.send(MediaEvent::InputStarted {
                                    device: name,
                                    sample_rate: sr,
                                });
                            }
                            Err(e) => {
                                let _ = event_tx.send(MediaEvent::InputError(e.to_string()));
                            }
                        }
                    }
                }
                MediaCommand::StartInput => {
                    if !input_active {
                        match start_input(
                            config.clone(),
                            mic_test,
                            input_gain,
                            output_gain,
                            input_device.as_deref(),
                            output_device.as_deref(),
                            event_tx.clone(),
                            mic_tx.clone(),
                            voice_capture.clone(),
                        ) {
                            Ok(holder) => {
                                let name = holder.device_name.clone();
                                let sr = holder.sample_rate;
                                _stream_holder = Some(holder);
                                input_active = true;
                                let _ = event_tx.send(MediaEvent::InputStarted {
                                    device: name,
                                    sample_rate: sr,
                                });
                            }
                            Err(e) => {
                                let _ = event_tx.send(MediaEvent::InputError(e.to_string()));
                            }
                        }
                    }
                }
                MediaCommand::StopInput => {
                    if input_active {
                        _stream_holder = None;
                        input_active = false;
                        let _ = event_tx.send(MediaEvent::InputStopped);
                    }
                }
                MediaCommand::SetInputDevice(name) => {
                    if input_device != name {
                        input_device = name;
                        restart_input = input_active;
                    }
                }
                MediaCommand::SetOutputDevice(name) => {
                    if output_device != name {
                        output_device = name;
                        voice_out = match VoiceOutput::start(
                            output_device.as_deref(),
                            voice_gain.clone(),
                        ) {
                            Ok(out) => Some(out),
                            Err(e) => {
                                let _ = event_tx
                                    .send(MediaEvent::InputError(format!("call output: {e}")));
                                None
                            }
                        };
                        restart_input = input_active;
                    }
                }
                MediaCommand::EnumerateDevices => {
                    let _ = event_tx.send(MediaEvent::Devices {
                        inputs: crate::list_input_devices(),
                        outputs: crate::list_output_devices(),
                    });
                }
                MediaCommand::SetInputGain(g) => {
                    input_gain = g.clamp(0.0, 2.0);
                    if let Some(holder) = _stream_holder.as_ref() {
                        holder.set_gains(input_gain, output_gain);
                    }
                }
                MediaCommand::SetOutputGain(g) => {
                    output_gain = g.clamp(0.0, 1.0);
                    voice_gain.store(output_gain.to_bits(), Ordering::Relaxed);
                    if let Some(holder) = _stream_holder.as_ref() {
                        holder.set_gains(input_gain, output_gain);
                    }
                }
                MediaCommand::SetVoiceCapture(enabled) => {
                    voice_capture.store(enabled, Ordering::SeqCst);
                }
                MediaCommand::SetVoiceDeafened(deafened) => {
                    voice_deafened.store(deafened, Ordering::SeqCst);
                    if deafened {
                        if let Some(out) = voice_out.as_mut() {
                            out.clear();
                        }
                    }
                }
                MediaCommand::PlayRemoteAudio {
                    samples,
                    sample_rate,
                } => {
                    if !voice_deafened.load(Ordering::Relaxed) {
                        if let Some(out) = voice_out.as_mut() {
                            out.push(&samples, sample_rate);
                        }
                    }
                }
                MediaCommand::ClearRemoteAudio => {
                    if let Some(out) = voice_out.as_mut() {
                        out.clear();
                    }
                }
            }
        }

        // Device change while capturing: rebuild the stream so the new device is used.
        if restart_input {
            _stream_holder = None;
            input_active = false;
            match start_input(
                config.clone(),
                mic_test,
                input_gain,
                output_gain,
                input_device.as_deref(),
                output_device.as_deref(),
                event_tx.clone(),
                mic_tx.clone(),
                voice_capture.clone(),
            ) {
                Ok(holder) => {
                    let name = holder.device_name.clone();
                    let sr = holder.sample_rate;
                    _stream_holder = Some(holder);
                    input_active = true;
                    let _ = event_tx.send(MediaEvent::InputStarted {
                        device: name,
                        sample_rate: sr,
                    });
                }
                Err(e) => {
                    let _ = event_tx.send(MediaEvent::InputError(e.to_string()));
                }
            }
        }

        // Drain levels from running stream and forward at a UI-friendly rate.
        if let Some(holder) = _stream_holder.as_ref() {
            let mut latest: Option<AudioLevel> = None;
            while let Some(level) = holder.try_recv_level() {
                latest = Some(level);
            }
            if last_level_emit.elapsed() >= Duration::from_millis(50) {
                if let Some(level) = latest {
                    let _ = event_tx.send(MediaEvent::Level(level));
                    last_level_emit = std::time::Instant::now();
                }
            }
        }

        thread::sleep(Duration::from_millis(10));
    }
}

struct CpalStreamHolder {
    _input_stream: cpal::Stream,
    _output_stream: Option<cpal::Stream>,
    device_name: String,
    sample_rate: u32,
    level_rx: Receiver<AudioLevel>,
    config_tx: Sender<NoiseSuppressionConfig>,
    mic_test_tx: Sender<bool>,
    input_gain: Arc<AtomicU32>,
    output_gain: Arc<AtomicU32>,
}

impl CpalStreamHolder {
    fn try_recv_level(&self) -> Option<AudioLevel> {
        self.level_rx.try_recv().ok()
    }
    fn set_config(&self, cfg: NoiseSuppressionConfig) {
        let _ = self.config_tx.send(cfg);
    }
    fn set_mic_test(&self, enabled: bool) {
        let _ = self.mic_test_tx.send(enabled);
    }
    fn set_gains(&self, input: f32, output: f32) {
        self.input_gain.store(input.to_bits(), Ordering::Relaxed);
        self.output_gain.store(output.to_bits(), Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)] // audio callback wiring is inherently wide
fn start_input(
    config: NoiseSuppressionConfig,
    mic_test: bool,
    input_gain: f32,
    output_gain: f32,
    input_name: Option<&str>,
    output_name: Option<&str>,
    event_tx: Sender<MediaEvent>,
    mic_tx: Sender<Vec<f32>>,
    voice_capture: Arc<AtomicBool>,
) -> Result<CpalStreamHolder> {
    use cpal::traits::{DeviceTrait, StreamTrait};

    let host = cpal::default_host();
    let device = pick_input_device(&host, input_name)?;
    let device_name = device.name().unwrap_or_else(|_| "Unknown input".into());
    let supported = device
        .default_input_config()
        .map_err(|e| Error::Config(e.to_string()))?;
    let sample_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let stream_config: cpal::StreamConfig = supported.clone().into();

    let (level_tx, level_rx) = crossbeam_channel::bounded::<AudioLevel>(256);
    let (config_tx, config_rx) = crossbeam_channel::bounded::<NoiseSuppressionConfig>(16);
    let (mic_test_tx, mic_test_rx) = crossbeam_channel::bounded::<bool>(8);
    let _ = config_tx.send(config);
    let _ = mic_test_tx.send(mic_test);

    let err_tx = event_tx.clone();
    let mut suppressor = crate::dsp::NoiseSuppressor::new(NoiseSuppressionConfig::default());
    let mut mic_test_enabled = mic_test;
    let mut mono_buf: Vec<f32> = Vec::with_capacity(4096);
    // The voice transport expects 48 kHz mono; resample device-rate capture.
    let mut mic_resampler = LinearResampler::new(sample_rate, crate::VOICE_SAMPLE_RATE);
    let mut mic_frame: Vec<f32> = Vec::with_capacity(1024);

    // Lock-free gain controls shared with the realtime callbacks.
    let gain_in = Arc::new(AtomicU32::new(input_gain.clamp(0.0, 2.0).to_bits()));
    let gain_out = Arc::new(AtomicU32::new(output_gain.clamp(0.0, 1.0).to_bits()));

    // Optional local loopback playback: output stream stays on this thread, producer moves into input callback.
    let (loopback_producer, output_stream) =
        match make_loopback_output(output_name, sample_rate, gain_out.clone()) {
            Ok((p, s)) => (Some(Arc::new(parking_lot::Mutex::new(p))), Some(s)),
            Err(_) => (None, None),
        };
    let gain_in_cb = gain_in.clone();
    let mic_tx_cb = mic_tx;
    let voice_capture_cb = voice_capture;

    let loopback_for_cb = loopback_producer;
    let input_stream = device
        .build_input_stream(
            &stream_config,
            move |data: &[f32], _| {
                while let Ok(cfg) = config_rx.try_recv() {
                    suppressor.set_config(cfg);
                }
                while let Ok(v) = mic_test_rx.try_recv() {
                    mic_test_enabled = v;
                }

                mono_buf.clear();
                if channels <= 1 {
                    mono_buf.extend_from_slice(data);
                } else {
                    for frame in data.chunks(channels) {
                        let sum: f32 = frame.iter().copied().sum();
                        mono_buf.push(sum / channels as f32);
                    }
                }

                // Apply the user's input gain before DSP/metering/loopback.
                let gain = f32::from_bits(gain_in_cb.load(Ordering::Relaxed));
                if (gain - 1.0).abs() > 1e-3 {
                    for s in mono_buf.iter_mut() {
                        *s = (*s * gain).clamp(-1.0, 1.0);
                    }
                }

                // Resample-naive note: for MVP we process at device rate; RNNoise is tuned for 48k.
                // Production path should resample to 48k. We still run and meter safely.
                let (processed, level) = suppressor.process(&mono_buf);
                let _ = level_tx.try_send(level);

                // Feed the call transport with denoised 48 kHz mono audio.
                if voice_capture_cb.load(Ordering::Relaxed) {
                    mic_frame.clear();
                    mic_resampler.process(&processed, &mut mic_frame);
                    if !mic_frame.is_empty() {
                        let _ = mic_tx_cb.try_send(mic_frame.clone());
                    }
                }

                if mic_test_enabled {
                    if let Some(prod) = loopback_for_cb.as_ref() {
                        let mut p = prod.lock();
                        // Monitor the processed signal so the suppression,
                        // gate, VAD and gain controls are audible in the test.
                        for &s in processed.iter() {
                            if p.try_push(s.clamp(-1.0, 1.0)).is_err() {
                                break;
                            }
                        }
                    }
                    if !processed.is_empty() {
                        let _ = event_tx.try_send(MediaEvent::MicTestChunk {
                            samples: processed.into_iter().take(480).collect(),
                            sample_rate,
                        });
                    }
                }
            },
            move |err| {
                let _ = err_tx.send(MediaEvent::InputError(err.to_string()));
            },
            None,
        )
        .map_err(|e| Error::Stream(e.to_string()))?;

    input_stream
        .play()
        .map_err(|e| Error::Stream(e.to_string()))?;

    Ok(CpalStreamHolder {
        _input_stream: input_stream,
        _output_stream: output_stream,
        device_name,
        sample_rate,
        level_rx,
        config_tx,
        mic_test_tx,
        input_gain: gain_in,
        output_gain: gain_out,
    })
}

fn pick_input_device(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device> {
    use cpal::traits::{DeviceTrait, HostTrait};

    if let Some(wanted) = name {
        let devices = host
            .input_devices()
            .map_err(|e| Error::Device(e.to_string()))?;
        for device in devices {
            if device.name().ok().as_deref() == Some(wanted) {
                return Ok(device);
            }
        }
    }
    host.default_input_device()
        .ok_or_else(|| Error::Device("no default input device found".into()))
}

fn pick_output_device(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device> {
    use cpal::traits::{DeviceTrait, HostTrait};

    if let Some(wanted) = name {
        let devices = host
            .output_devices()
            .map_err(|e| Error::Device(e.to_string()))?;
        for device in devices {
            if device.name().ok().as_deref() == Some(wanted) {
                return Ok(device);
            }
        }
    }
    host.default_output_device()
        .ok_or_else(|| Error::Device("no default output device for mic test".into()))
}

fn make_loopback_output(
    output_name: Option<&str>,
    input_rate: u32,
    gain_out: Arc<AtomicU32>,
) -> Result<(ringbuf::HeapProd<f32>, cpal::Stream)> {
    use cpal::traits::{DeviceTrait, StreamTrait};

    let host = cpal::default_host();
    let device = pick_output_device(&host, output_name)?;
    let stream_config = pick_output_config(&device, input_rate)?;
    let out_rate = stream_config.sample_rate.0.max(1);
    let channels = stream_config.channels as usize;
    // Input samples per output sample; 1.0 when both devices share a rate.
    let step = input_rate as f64 / out_rate as f64;

    // Two seconds of headroom absorbs scheduling jitter between the capture and
    // playback callbacks.
    let rb = ringbuf::HeapRb::<f32>::new((input_rate as usize).saturating_mul(2).max(4800));
    let (producer, mut consumer) = rb.split();
    // Do not start playing until ~20 ms are queued, otherwise the first
    // callbacks underrun and produce a burst of clicks.
    let prebuffer = (input_rate as usize / 50).max(64);

    let mut primed = false;
    let mut started = false;
    let mut pos = 0.0f64;
    let mut cur = 0.0f32;
    let mut next = 0.0f32;

    let stream = device
        .build_output_stream(
            &stream_config,
            move |data: &mut [f32], _| {
                // Same latch as call playback: gate on the prebuffer only until
                // the monitor first starts, then drain continuously so the test
                // tone is not chopped into silence bursts.
                if !started {
                    if consumer.occupied_len() < prebuffer {
                        for s in data.iter_mut() {
                            *s = 0.0;
                        }
                        primed = false;
                        return;
                    }
                    started = true;
                }
                if !primed {
                    cur = consumer.try_pop().unwrap_or(0.0);
                    next = consumer.try_pop().unwrap_or(0.0);
                    pos = 0.0;
                    primed = true;
                }
                let gain = f32::from_bits(gain_out.load(Ordering::Relaxed));
                for frame in data.chunks_mut(channels) {
                    let sample = cur + (next - cur) * pos as f32;
                    pos += step;
                    while pos >= 1.0 {
                        cur = next;
                        next = consumer.try_pop().unwrap_or(0.0);
                        pos -= 1.0;
                    }
                    for s in frame.iter_mut() {
                        *s = (sample * gain).clamp(-1.0, 1.0);
                    }
                }
            },
            move |_err| {},
            None,
        )
        .map_err(|e| Error::Stream(e.to_string()))?;
    stream.play().map_err(|e| Error::Stream(e.to_string()))?;
    Ok((producer, stream))
}

/// Pick an f32 output config that runs at the capture sample rate when the
/// device supports it. Mismatched rates pitch-shift the monitor signal and make
/// the ring buffer drift.
fn pick_output_config(device: &cpal::Device, rate: u32) -> Result<cpal::StreamConfig> {
    use cpal::traits::DeviceTrait;

    if let Ok(configs) = device.supported_output_configs() {
        for range in configs {
            if range.sample_format() == cpal::SampleFormat::F32
                && range.min_sample_rate().0 <= rate
                && rate <= range.max_sample_rate().0
            {
                return Ok(range.with_sample_rate(cpal::SampleRate(rate)).config());
            }
        }
    }
    let default = device
        .default_output_config()
        .map_err(|e| Error::Config(e.to_string()))?;
    if default.sample_format() != cpal::SampleFormat::F32 {
        return Err(Error::Config(
            "output device has no f32 configuration for mic test".into(),
        ));
    }
    Ok(default.config())
}

/// Naive linear resampler for a mono stream.
struct LinearResampler {
    step: f64,
    pos: f64,
    cur: f32,
    primed: bool,
}

impl LinearResampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            step: in_rate as f64 / out_rate.max(1) as f64,
            pos: 0.0,
            cur: 0.0,
            primed: false,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &next in input {
            if !self.primed {
                self.cur = next;
                self.primed = true;
                continue;
            }
            while self.pos < 1.0 {
                out.push(self.cur + (next - self.cur) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.cur = next;
        }
    }
}

/// Naive linear resampler for interleaved stereo audio.
struct StereoResampler {
    step: f64,
    pos: f64,
    cur: (f32, f32),
    primed: bool,
}

impl StereoResampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            step: in_rate as f64 / out_rate.max(1) as f64,
            pos: 0.0,
            cur: (0.0, 0.0),
            primed: false,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for pair in input.chunks_exact(2) {
            let next = (pair[0], pair[1]);
            if !self.primed {
                self.cur = next;
                self.primed = true;
                continue;
            }
            while self.pos < 1.0 {
                out.push(self.cur.0 + (next.0 - self.cur.0) * self.pos as f32);
                out.push(self.cur.1 + (next.1 - self.cur.1) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.cur = next;
        }
    }
}

/// Dedicated call-audio playback stream.
///
/// Songbird decodes remote voices to 48 kHz stereo. The stream resamples that
/// to whatever rate the output device prefers and keeps a two-second buffer so
/// network jitter does not stall the device callback.
struct VoiceOutput {
    producer: ringbuf::HeapProd<f32>,
    flush: Arc<AtomicBool>,
    _stream: cpal::Stream,
    out_rate: u32,
    to_48k: Option<StereoResampler>,
    to_out: Option<StereoResampler>,
    source_rate: u32,
    scratch_48k: Vec<f32>,
    scratch_out: Vec<f32>,
}

impl VoiceOutput {
    fn start(name: Option<&str>, gain: Arc<AtomicU32>) -> Result<Self> {
        use cpal::traits::{DeviceTrait, StreamTrait};

        let host = cpal::default_host();
        let device = pick_output_device(&host, name)?;
        let config = pick_output_config(&device, crate::VOICE_SAMPLE_RATE)?;
        let out_rate = config.sample_rate.0.max(1);
        let channels = config.channels as usize;

        let capacity = (crate::VOICE_SAMPLE_RATE as usize * 2 * 2).max(19200);
        let rb = ringbuf::HeapRb::<f32>::new(capacity);
        let (producer, mut consumer) = rb.split();
        let prebuffer = (out_rate as usize / 25).max(64) * 2;
        let flush = Arc::new(AtomicBool::new(false));
        let flush_cb = flush.clone();
        // Latch: only gate on the prebuffer until playback first starts. After
        // that, keep draining every callback (try_pop yields 0.0 when empty).
        // Re-gating on every dip below the prebuffer chopped remote audio into
        // bursts of silence, which is why calls sounded mute/garbled.
        let mut started = false;

        let stream = device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    if flush_cb.swap(false, Ordering::Relaxed) {
                        while consumer.try_pop().is_some() {}
                        started = false;
                    }
                    if !started {
                        if consumer.occupied_len() < prebuffer {
                            for s in data.iter_mut() {
                                *s = 0.0;
                            }
                            return;
                        }
                        started = true;
                    }
                    let gain = f32::from_bits(gain.load(Ordering::Relaxed));
                    for frame in data.chunks_mut(channels) {
                        let left = consumer.try_pop().unwrap_or(0.0);
                        let right = consumer.try_pop().unwrap_or(0.0);
                        match channels {
                            1 => {
                                if let Some(s) = frame.first_mut() {
                                    *s = ((left + right) * 0.5 * gain).clamp(-1.0, 1.0);
                                }
                            }
                            _ => {
                                if let Some(s) = frame.first_mut() {
                                    *s = (left * gain).clamp(-1.0, 1.0);
                                }
                                if let Some(s) = frame.get_mut(1) {
                                    *s = (right * gain).clamp(-1.0, 1.0);
                                }
                                for s in frame.iter_mut().skip(2) {
                                    *s = 0.0;
                                }
                            }
                        }
                    }
                },
                move |_err| {},
                None,
            )
            .map_err(|e| Error::Stream(e.to_string()))?;
        stream.play().map_err(|e| Error::Stream(e.to_string()))?;

        Ok(Self {
            producer,
            flush,
            _stream: stream,
            out_rate,
            to_48k: None,
            to_out: if out_rate == crate::VOICE_SAMPLE_RATE {
                None
            } else {
                Some(StereoResampler::new(crate::VOICE_SAMPLE_RATE, out_rate))
            },
            source_rate: crate::VOICE_SAMPLE_RATE,
            scratch_48k: Vec::new(),
            scratch_out: Vec::new(),
        })
    }

    fn clear(&mut self) {
        self.flush.store(true, Ordering::Relaxed);
    }

    fn push(&mut self, samples: &[f32], sample_rate: u32) {
        if samples.is_empty() {
            return;
        }

        // Stage 1: bring the source rate to the internal 48 kHz rate.
        let source = if sample_rate == crate::VOICE_SAMPLE_RATE {
            samples
        } else {
            if self.source_rate != sample_rate {
                self.source_rate = sample_rate;
                self.to_48k = Some(StereoResampler::new(sample_rate, crate::VOICE_SAMPLE_RATE));
            }
            let resampler = self
                .to_48k
                .get_or_insert_with(|| StereoResampler::new(sample_rate, crate::VOICE_SAMPLE_RATE));
            self.scratch_48k.clear();
            resampler.process(samples, &mut self.scratch_48k);
            &self.scratch_48k
        };

        // Stage 2: internal rate to the device rate.
        let output: &[f32] = if self.out_rate == crate::VOICE_SAMPLE_RATE {
            source
        } else {
            let resampler = self.to_out.get_or_insert_with(|| {
                StereoResampler::new(crate::VOICE_SAMPLE_RATE, self.out_rate)
            });
            self.scratch_out.clear();
            resampler.process(source, &mut self.scratch_out);
            &self.scratch_out
        };

        for &sample in output {
            if self.producer.try_push(sample).is_err() {
                // Buffer full: drop the rest of this frame rather than build
                // unbounded latency. The flush flag recovers on rejoin.
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_can_be_spawned_and_stopped() {
        let engine = AudioEngine::spawn(NoiseSuppressionConfig::default());
        // Do not start input (CI may have no device); just verify command path works.
        engine
            .send(MediaCommand::SetConfig(NoiseSuppressionConfig {
                enabled: false,
                ..Default::default()
            }))
            .unwrap();
        engine.send(MediaCommand::SetMicTest(false)).unwrap();
        drop(engine);
    }
}

use crate::{AudioLevel, Error, MediaCommand, MediaEvent, NoiseSuppressionConfig, Result};
use crossbeam_channel::{Receiver, Sender};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::Duration;

pub struct AudioEngine {
    cmd_tx: Sender<MediaCommand>,
    event_rx: Receiver<MediaEvent>,
    running: Arc<AtomicBool>,
    _thread: Option<thread::JoinHandle<()>>,
}

impl AudioEngine {
    pub fn spawn(initial: NoiseSuppressionConfig) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let running = Arc::new(AtomicBool::new(true));
        let running_thread = running.clone();
        let handle = thread::Builder::new()
            .name("ashcord-audio".into())
            .spawn(move || run_audio_loop(initial, cmd_rx, event_tx, running_thread))
            .ok();
        Self {
            cmd_tx,
            event_rx,
            running,
            _thread: handle,
        }
    }

    pub fn send(&self, cmd: MediaCommand) -> Result<()> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| Error::Stream("audio command channel closed".into()))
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
) {
    let mut mic_test = false;
    let mut input_active = false;
    let mut input_device: Option<String> = None;
    let mut output_device: Option<String> = None;
    let mut _stream_holder: Option<CpalStreamHolder> = None;
    let mut last_level_emit = std::time::Instant::now();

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
                            input_device.as_deref(),
                            output_device.as_deref(),
                            event_tx.clone(),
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
                            input_device.as_deref(),
                            output_device.as_deref(),
                            event_tx.clone(),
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
                        restart_input = input_active;
                    }
                }
                MediaCommand::EnumerateDevices => {
                    let _ = event_tx.send(MediaEvent::Devices {
                        inputs: crate::list_input_devices(),
                        outputs: crate::list_output_devices(),
                    });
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
                input_device.as_deref(),
                output_device.as_deref(),
                event_tx.clone(),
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
}

fn start_input(
    config: NoiseSuppressionConfig,
    mic_test: bool,
    input_name: Option<&str>,
    output_name: Option<&str>,
    event_tx: Sender<MediaEvent>,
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

    // Optional local loopback playback: output stream stays on this thread, producer moves into input callback.
    let (loopback_producer, output_stream) = match make_loopback_output(output_name, sample_rate) {
        Ok((p, s)) => (Some(Arc::new(parking_lot::Mutex::new(p))), Some(s)),
        Err(_) => (None, None),
    };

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

                // Resample-naive note: for MVP we process at device rate; RNNoise is tuned for 48k.
                // Production path should resample to 48k. We still run and meter safely.
                let (processed, level) = suppressor.process(&mono_buf);
                let _ = level_tx.try_send(level);

                if mic_test_enabled {
                    if let Some(prod) = loopback_for_cb.as_ref() {
                        let mut p = prod.lock();
                        // Loopback uses the raw capture so it stays sample-exact.
                        // The denoised buffer is meant for transmission; running it
                        // through the monitor path adds frame-boundary gaps.
                        for &s in mono_buf.iter() {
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
    let mut pos = 0.0f64;
    let mut cur = 0.0f32;
    let mut next = 0.0f32;

    let stream = device
        .build_output_stream(
            &stream_config,
            move |data: &mut [f32], _| {
                if consumer.occupied_len() < prebuffer {
                    for s in data.iter_mut() {
                        *s = 0.0;
                    }
                    primed = false;
                    return;
                }
                if !primed {
                    cur = consumer.try_pop().unwrap_or(0.0);
                    next = consumer.try_pop().unwrap_or(0.0);
                    pos = 0.0;
                    primed = true;
                }
                for frame in data.chunks_mut(channels) {
                    let sample = cur + (next - cur) * pos as f32;
                    pos += step;
                    while pos >= 1.0 {
                        cur = next;
                        next = consumer.try_pop().unwrap_or(0.0);
                        pos -= 1.0;
                    }
                    for s in frame.iter_mut() {
                        *s = sample;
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

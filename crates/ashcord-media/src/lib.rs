use serde::{Deserialize, Serialize};

pub mod dsp;
pub mod engine;

pub use engine::AudioEngine;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("audio device error: {0}")]
    Device(String),
    #[error("stream error: {0}")]
    Stream(String),
    #[error("unsupported config: {0}")]
    Config(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NoiseSuppressionConfig {
    pub enabled: bool,
    pub strength: f32,      // 0..1
    pub gate_dbfs: f32,     // -90..0
    pub vad_threshold: f32, // 0..1
}

impl Default for NoiseSuppressionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: 1.0,
            gate_dbfs: -42.0,
            vad_threshold: 0.6,
        }
    }
}

impl NoiseSuppressionConfig {
    pub fn clamped(mut self) -> Self {
        self.strength = self.strength.clamp(0.0, 1.0);
        self.gate_dbfs = self.gate_dbfs.clamp(-90.0, 0.0);
        self.vad_threshold = self.vad_threshold.clamp(0.0, 1.0);
        self
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct AudioLevel {
    pub rms_dbfs: f32,
    pub peak_dbfs: f32,
    pub vad_probability: f32,
    pub gate_open: bool,
}

impl Default for AudioLevel {
    fn default() -> Self {
        Self {
            rms_dbfs: -90.0,
            peak_dbfs: -90.0,
            vad_probability: 0.0,
            gate_open: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MediaCommand {
    SetConfig(NoiseSuppressionConfig),
    SetMicTest(bool),
    StartInput,
    StopInput,
    /// Select capture device by name; `None` = system default.
    SetInputDevice(Option<String>),
    /// Select playback device by name; `None` = system default.
    SetOutputDevice(Option<String>),
    /// Ask the audio thread to enumerate available devices.
    EnumerateDevices,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MediaEvent {
    InputStarted {
        device: String,
        sample_rate: u32,
    },
    InputStopped,
    InputError(String),
    Level(AudioLevel),
    MicTestChunk {
        samples: Vec<f32>,
        sample_rate: u32,
    },
    Devices {
        inputs: Vec<String>,
        outputs: Vec<String>,
    },
}

/// Label used by the UI for the "no explicit device" entry.
pub const DEFAULT_DEVICE_LABEL: &str = "System default (auto)";

/// Enumerate capture device names (best effort, deduplicated).
pub fn list_input_devices() -> Vec<String> {
    use cpal::traits::{DeviceTrait, HostTrait};

    let host = cpal::default_host();
    let mut names: Vec<String> = host
        .input_devices()
        .map(|devices| {
            devices
                .filter_map(|device| device.name().ok())
                .filter(|name| !name.trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    names.dedup();
    names
}

/// Enumerate playback device names (best effort, deduplicated).
pub fn list_output_devices() -> Vec<String> {
    use cpal::traits::{DeviceTrait, HostTrait};

    let host = cpal::default_host();
    let mut names: Vec<String> = host
        .output_devices()
        .map(|devices| {
            devices
                .filter_map(|device| device.name().ok())
                .filter(|name| !name.trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    names.dedup();
    names
}

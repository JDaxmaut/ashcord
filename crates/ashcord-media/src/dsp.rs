/// DSP primitives for Ashcord voice pipeline.
///
/// Design:
/// - input audio is normalized f32 mono frames
/// - frames are processed in RNNoise-sized chunks (480 samples @ 48kHz = 10ms)
/// - stages: RMS/VAD metering -> noise gate -> RNNoise denoise -> output mix
///
/// This module is pure and testable (no cpal dependency).
use crate::{AudioLevel, NoiseSuppressionConfig};

pub const FRAME_SIZE: usize = 480; // 10ms @ 48kHz
pub const SAMPLE_RATE: u32 = 48_000;

pub struct NoiseSuppressor {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    config: NoiseSuppressionConfig,
    /// leftover input samples when the caller feeds non-480 chunks
    pending: Vec<f32>,
    /// processed samples waiting to be handed back to keep 1:1 timing
    ready: Vec<f32>,
    /// previous gate state, used for click-free attack/release ramps
    gate_open_prev: bool,
}

impl std::fmt::Debug for NoiseSuppressor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoiseSuppressor")
            .field("config", &self.config)
            .field("pending_len", &self.pending.len())
            .finish()
    }
}

impl NoiseSuppressor {
    pub fn new(config: NoiseSuppressionConfig) -> Self {
        Self {
            state: nnnoiseless::DenoiseState::new(),
            config: config.clamped(),
            pending: Vec::with_capacity(FRAME_SIZE),
            ready: Vec::with_capacity(FRAME_SIZE),
            // Start "open" so the very first frame is not faded.
            gate_open_prev: true,
        }
    }

    pub fn set_config(&mut self, config: NoiseSuppressionConfig) {
        self.config = config.clamped();
    }

    pub fn config(&self) -> &NoiseSuppressionConfig {
        &self.config
    }

    pub fn reset(&mut self) {
        self.state = nnnoiseless::DenoiseState::new();
        self.pending.clear();
        self.ready.clear();
        self.gate_open_prev = true;
    }

    /// Process arbitrary-length mono input.
    ///
    /// Returns exactly `input.len()` samples so a realtime callback never sees a
    /// shorter buffer (which would starve playback and sound like crackling).
    /// Samples are delayed by at most one 10 ms frame while the denoiser fills.
    pub fn process(&mut self, input: &[f32]) -> (Vec<f32>, AudioLevel) {
        self.pending.extend_from_slice(input);
        let mut last_vad: Option<f32> = None;

        while self.pending.len() >= FRAME_SIZE {
            let mut frame = [0.0f32; FRAME_SIZE];
            frame.copy_from_slice(&self.pending[..FRAME_SIZE]);
            self.pending.drain(0..FRAME_SIZE);
            let mut frame_out = [0.0f32; FRAME_SIZE];
            let level = self.process_frame(&frame, &mut frame_out);
            self.ready.extend_from_slice(&frame_out);
            last_vad = Some(level.vad_probability);
        }

        let mut out = Vec::with_capacity(input.len());
        let take = input.len().min(self.ready.len());
        out.extend(self.ready.drain(0..take));
        out.resize(input.len(), 0.0);

        let mut level = meter(input, self.config.gate_dbfs);
        if let Some(vad) = last_vad {
            level.vad_probability = vad;
        }
        (out, level)
    }

    /// Process exactly one RNNoise frame (480 samples).
    pub fn process_frame(&mut self, input: &[f32], output: &mut [f32]) -> AudioLevel {
        debug_assert_eq!(input.len(), FRAME_SIZE);
        debug_assert_eq!(output.len(), FRAME_SIZE);

        let rms = rms_dbfs(input);
        let peak = peak_dbfs(input);
        let gate_open = rms >= self.config.gate_dbfs;
        let was_open = self.gate_open_prev;
        self.gate_open_prev = gate_open;

        if !gate_open {
            // Gate closed: silence, but fade the first ~2 ms after an open->closed
            // transition so the hard cut does not produce an audible click.
            const RELEASE: usize = 96;
            for (i, s) in output.iter_mut().enumerate() {
                *s = if was_open && i < RELEASE {
                    input[i] * (1.0 - i as f32 / RELEASE as f32)
                } else {
                    0.0
                };
            }
            return AudioLevel {
                rms_dbfs: rms,
                peak_dbfs: peak,
                vad_probability: 0.0,
                gate_open: false,
            };
        }

        if !self.config.enabled {
            output.copy_from_slice(input);
            if !was_open {
                fade_in(output);
            }
            let vad = estimate_vad(input);
            return AudioLevel {
                rms_dbfs: rms,
                peak_dbfs: peak,
                vad_probability: vad,
                gate_open: true,
            };
        }

        // nnnoiseless expects/produces i16-scale floats (same convention as RNNoise).
        let mut scaled = [0.0f32; FRAME_SIZE];
        let mut denoised = [0.0f32; FRAME_SIZE];
        for (i, s) in input.iter().enumerate() {
            scaled[i] = s.clamp(-1.0, 1.0) * 32_767.0;
        }
        let vad = self
            .state
            .process_frame(&mut denoised, &scaled)
            .clamp(0.0, 1.0);
        let strength = self.config.strength;
        for i in 0..FRAME_SIZE {
            let den = (denoised[i] / 32_767.0).clamp(-1.0, 1.0);
            let dry = input[i];
            output[i] = dry + (den - dry) * strength;
        }
        if !was_open {
            fade_in(output);
        }

        AudioLevel {
            rms_dbfs: rms,
            peak_dbfs: peak,
            vad_probability: vad,
            gate_open: true,
        }
    }
}

/// ~2 ms attack ramp applied when the gate re-opens, avoiding a hard step.
fn fade_in(output: &mut [f32]) {
    const ATTACK: usize = 96;
    for (i, s) in output.iter_mut().enumerate().take(ATTACK) {
        *s *= i as f32 / ATTACK as f32;
    }
}

/// Level/gate measurement without denoising.
fn meter(samples: &[f32], gate_dbfs: f32) -> AudioLevel {
    let rms = rms_dbfs(samples);
    let peak = peak_dbfs(samples);
    let gate_open = rms >= gate_dbfs;
    AudioLevel {
        rms_dbfs: rms,
        peak_dbfs: peak,
        vad_probability: if gate_open {
            estimate_vad(samples)
        } else {
            0.0
        },
        gate_open,
    }
}

pub fn rms_dbfs(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -90.0;
    }
    let sum = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    let rms = sum.sqrt();
    linear_to_dbfs(rms)
}

pub fn peak_dbfs(samples: &[f32]) -> f32 {
    let peak = samples.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    linear_to_dbfs(peak)
}

pub fn linear_to_dbfs(v: f32) -> f32 {
    if v <= 1e-6 {
        -90.0
    } else {
        20.0 * v.log10()
    }
}

fn estimate_vad(samples: &[f32]) -> f32 {
    // Lightweight fallback VAD estimate when RNNoise is disabled.
    // Maps RMS [-60dB..-10dB] to [0..1].
    let rms = rms_dbfs(samples);
    ((rms + 60.0) / 50.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(frame: usize, freq: f32, amp: f32) -> Vec<f32> {
        (0..frame)
            .map(|i| {
                (2.0 * std::f32::consts::PI * freq * i as f32 / SAMPLE_RATE as f32).sin() * amp
            })
            .collect()
    }

    #[test]
    fn gate_closes_on_silence() {
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig {
            enabled: true,
            strength: 1.0,
            gate_dbfs: -40.0,
            vad_threshold: 0.6,
        });
        let input = vec![0.0f32; FRAME_SIZE];
        let mut out = vec![1.0f32; FRAME_SIZE];
        let level = ns.process_frame(&input, &mut out);
        assert!(!level.gate_open);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn denoise_processes_voice_frame() {
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig::default());
        // Simulate noisy signal: tone + deterministic noise.
        let mut input = sine(FRAME_SIZE, 220.0, 0.1);
        for (i, s) in input.iter_mut().enumerate() {
            let noise = ((i * 1103515245 + 12345) as u32 as f32 / u32::MAX as f32 - 0.5) * 0.1;
            *s += noise;
        }
        let mut out = vec![0.0f32; FRAME_SIZE];
        let level = ns.process_frame(&input, &mut out);
        assert!(level.gate_open);
        assert!(level.vad_probability >= 0.0 && level.vad_probability <= 1.0);
        // Output should be finite and bounded.
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.2));
        // Should not be identical passthrough when enabled.
        let diff = input
            .iter()
            .zip(out.iter())
            .map(|(a, b)| (a - b).abs())
            .sum::<f32>();
        assert!(diff > 0.001);
    }

    #[test]
    fn bypass_when_disabled() {
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig {
            enabled: false,
            strength: 1.0,
            gate_dbfs: -90.0,
            vad_threshold: 0.6,
        });
        let input = sine(FRAME_SIZE, 440.0, 0.2);
        let mut out = vec![0.0f32; FRAME_SIZE];
        let level = ns.process_frame(&input, &mut out);
        assert!(level.gate_open);
        assert_eq!(input, out);
    }

    #[test]
    fn process_handles_arbitrary_chunks() {
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig::default());
        let input = sine(1000, 220.0, 0.1);
        let (out, level) = ns.process(&input);
        assert_eq!(out.len(), input.len());
        assert!(level.rms_dbfs > -90.0);
    }

    #[test]
    fn process_keeps_exact_length_across_odd_callbacks() {
        // Realtime callbacks are not multiples of the 480-sample frame (e.g. 441
        // at 44.1 kHz). Every call must return exactly the requested length so
        // playback never underruns and the stream stays continuous.
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig::default());
        for chunk in [441usize, 441, 480, 882, 128, 1024] {
            let input = sine(chunk, 220.0, 0.1);
            let (out, _) = ns.process(&input);
            assert_eq!(out.len(), chunk);
            assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.2));
        }
    }
}

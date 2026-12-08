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
    /// leftover samples when caller feeds non-480 chunks
    pending: Vec<f32>,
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
    }

    /// Process arbitrary-length mono input. Returns processed samples and the last frame level.
    pub fn process(&mut self, input: &[f32]) -> (Vec<f32>, AudioLevel) {
        let mut out = Vec::with_capacity(input.len());
        let mut last_level = AudioLevel::default();

        self.pending.extend_from_slice(input);
        let mut offset = 0;
        while self.pending.len().saturating_sub(offset) >= FRAME_SIZE {
            let start = offset;
            let end = offset + FRAME_SIZE;
            let mut frame_out = [0.0f32; FRAME_SIZE];
            // Copy frame to avoid borrowing self.pending while calling &mut self.
            let mut frame = [0.0f32; FRAME_SIZE];
            frame.copy_from_slice(&self.pending[start..end]);
            let level = self.process_frame(&frame, &mut frame_out);
            out.extend_from_slice(&frame_out);
            last_level = level;
            offset += FRAME_SIZE;
        }
        if offset > 0 {
            self.pending.drain(0..offset);
        }

        // If we didn't produce any full frame yet, pass through/gate for responsiveness in tests.
        if out.is_empty() {
            let mut tmp = input.to_vec();
            last_level = self.process_partial(&mut tmp);
            return (tmp, last_level);
        }

        (out, last_level)
    }

    /// Process exactly one RNNoise frame (480 samples).
    pub fn process_frame(&mut self, input: &[f32], output: &mut [f32]) -> AudioLevel {
        debug_assert_eq!(input.len(), FRAME_SIZE);
        debug_assert_eq!(output.len(), FRAME_SIZE);

        let rms = rms_dbfs(input);
        let peak = peak_dbfs(input);
        let gate_open = rms >= self.config.gate_dbfs;

        if !gate_open {
            // Hard-ish gate: attenuate to silence but keep metrics.
            for s in output.iter_mut() {
                *s = 0.0;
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

        AudioLevel {
            rms_dbfs: rms,
            peak_dbfs: peak,
            vad_probability: vad,
            gate_open: true,
        }
    }

    fn process_partial(&self, samples: &mut [f32]) -> AudioLevel {
        let rms = rms_dbfs(samples);
        let peak = peak_dbfs(samples);
        let gate_open = rms >= self.config.gate_dbfs;
        if !gate_open {
            for s in samples.iter_mut() {
                *s = 0.0;
            }
        }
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
        assert_eq!(out.len(), 960); // 2 full frames
        assert!(level.rms_dbfs > -90.0);
    }
}

pub const FRAME_SIZE: usize = 480;

#[derive(Debug, Clone, PartialEq)]
pub struct NoiseSuppressionConfig {
    pub enabled: bool,
    pub strength: f32,
    pub gate_dbfs: f32,
    pub vad_threshold: f32,
}

impl Default for NoiseSuppressionConfig {
    fn default() -> Self {
        Self { enabled: true, strength: 1.0, gate_dbfs: -42.0, vad_threshold: 0.6 }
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioLevel {
    pub rms_dbfs: f32,
    pub peak_dbfs: f32,
    pub vad_probability: f32,
    pub gate_open: bool,
}

pub struct NoiseSuppressor {
    config: NoiseSuppressionConfig,
    noise_floor: f32,
}

impl NoiseSuppressor {
    pub fn new(config: NoiseSuppressionConfig) -> Self {
        Self { config: config.clamped(), noise_floor: 0.002 }
    }
    pub fn set_config(&mut self, config: NoiseSuppressionConfig) { self.config = config.clamped(); }
    pub fn config(&self) -> &NoiseSuppressionConfig { &self.config }

    pub fn process_frame(&mut self, input: &[f32], output: &mut [f32]) -> AudioLevel {
        assert_eq!(input.len(), FRAME_SIZE);
        assert_eq!(output.len(), FRAME_SIZE);
        let rms = rms_dbfs(input);
        let peak = peak_dbfs(input);
        let vad = vad_probability(input);
        let gate_open = rms >= self.config.gate_dbfs;
        if !gate_open {
            output.fill(0.0);
            return AudioLevel { rms_dbfs: rms, peak_dbfs: peak, vad_probability: 0.0, gate_open: false };
        }
        if !self.config.enabled {
            output.copy_from_slice(input);
            return AudioLevel { rms_dbfs: rms, peak_dbfs: peak, vad_probability: vad, gate_open: true };
        }
        let frame_rms = rms_linear(input).max(1e-6);
        if vad < 0.2 { self.noise_floor = (self.noise_floor * 0.95) + (frame_rms * 0.05); }
        let strength = self.config.strength;
        let reduction = (1.0 - (vad * strength)).clamp(0.05, 1.0);
        let noise_gate_soft = if frame_rms < self.noise_floor * 1.5 { 0.25 } else { 1.0 };
        let gain = (reduction * noise_gate_soft).clamp(0.0, 1.0);
        for (o, &i) in output.iter_mut().zip(input.iter()) {
            let denoised = i * gain;
            *o = (i + (denoised - i) * strength).clamp(-1.0, 1.0);
        }
        AudioLevel { rms_dbfs: rms, peak_dbfs: peak, vad_probability: vad, gate_open: true }
    }
}

pub fn rms_dbfs(samples: &[f32]) -> f32 { linear_to_dbfs(rms_linear(samples)) }
pub fn peak_dbfs(samples: &[f32]) -> f32 { linear_to_dbfs(samples.iter().fold(0.0f32, |a, &s| a.max(s.abs()))) }
pub fn rms_linear(samples: &[f32]) -> f32 {
    if samples.is_empty() { return 0.0; }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}
pub fn linear_to_dbfs(v: f32) -> f32 { if v <= 1e-6 { -90.0 } else { 20.0 * v.log10() } }
pub fn vad_probability(samples: &[f32]) -> f32 {
    let rms = rms_dbfs(samples);
    let energy_score = ((rms + 60.0) / 45.0).clamp(0.0, 1.0);
    let zcr = zero_crossing_rate(samples);
    let tonal_score = (1.0 - ((zcr - 0.02).abs() / 0.25).clamp(0.0, 1.0)) * 0.3;
    (energy_score * 0.8 + tonal_score).clamp(0.0, 1.0)
}
pub fn zero_crossing_rate(samples: &[f32]) -> f32 {
    if samples.len() < 2 { return 0.0; }
    let crossings = samples.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count();
    crossings as f32 / (samples.len() - 1) as f32
}
pub fn sine_frame(freq: f32, amp: f32, sample_rate: u32) -> [f32; FRAME_SIZE] {
    let mut out = [0.0f32; FRAME_SIZE];
    for (i, s) in out.iter_mut().enumerate() {
        *s = (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate as f32).sin() * amp;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gate_closes_silence() {
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig { gate_dbfs: -40.0, ..Default::default() });
        let input = [0.0f32; FRAME_SIZE];
        let mut out = [1.0f32; FRAME_SIZE];
        let level = ns.process_frame(&input, &mut out);
        assert!(!level.gate_open);
        assert!(out.iter().all(|&s| s == 0.0));
    }
    #[test]
    fn passes_voice_like_frame() {
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig::default());
        let input = sine_frame(220.0, 0.2, 48_000);
        let mut out = [0.0f32; FRAME_SIZE];
        let level = ns.process_frame(&input, &mut out);
        assert!(level.gate_open);
        assert!(level.rms_dbfs > -30.0);
        assert!(level.vad_probability > 0.2);
        assert!(out.iter().any(|&s| s.abs() > 0.001));
    }
    #[test]
    fn bypass_when_disabled() {
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig { enabled: false, gate_dbfs: -90.0, ..Default::default() });
        let input = sine_frame(440.0, 0.2, 48_000);
        let mut out = [0.0f32; FRAME_SIZE];
        let level = ns.process_frame(&input, &mut out);
        assert!(level.gate_open);
        assert_eq!(input, out);
    }
    #[test]
    fn attenuates_noise() {
        let mut ns = NoiseSuppressor::new(NoiseSuppressionConfig { enabled: true, strength: 1.0, gate_dbfs: -90.0, ..Default::default() });
        let mut input = [0.0f32; FRAME_SIZE];
        let mut x: u32 = 12345;
        for s in &mut input { x = x.wrapping_mul(1103515245).wrapping_add(12345); *s = ((x as f32 / u32::MAX as f32) - 0.5) * 0.02; }
        let mut out = [0.0f32; FRAME_SIZE];
        let _ = ns.process_frame(&input, &mut out);
        assert!(rms_linear(&out) <= rms_linear(&input));
    }
}

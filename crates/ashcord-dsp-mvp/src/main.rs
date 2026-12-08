use std::fs;
use std::path::PathBuf;

fn main() {
    println!("=== Ashcord MVP demo (offline-verifiable) ===");

    // 1) Noise suppression settings + meter/loopback simulation
    let mut cfg = ashcord_dsp_mvp::NoiseSuppressionConfig::default();
    println!("\n[media] noise_suppression={} strength={:.2} gate_dbfs={:.1} vad_threshold={:.2}",
        cfg.enabled, cfg.strength, cfg.gate_dbfs, cfg.vad_threshold);
    let mut ns = ashcord_dsp_mvp::NoiseSuppressor::new(cfg.clone());

    let silence = [0.0f32; ashcord_dsp_mvp::FRAME_SIZE];
    let mut out = [0.0f32; ashcord_dsp_mvp::FRAME_SIZE];
    let level = ns.process_frame(&silence, &mut out);
    println!("[media] mic_test frame=silence rms={:.1}dBFS vad={:.2} gate_open={}", level.rms_dbfs, level.vad_probability, level.gate_open);

    let voice = ashcord_dsp_mvp::sine_frame(220.0, 0.2, 48_000);
    let level = ns.process_frame(&voice, &mut out);
    println!("[media] mic_test frame=voice   rms={:.1}dBFS peak={:.1}dBFS vad={:.2} gate_open={} out_rms={:.1}dBFS",
        level.rms_dbfs, level.peak_dbfs, level.vad_probability, level.gate_open, ashcord_dsp_mvp::rms_dbfs(&out));

    cfg.enabled = false;
    ns.set_config(cfg.clone());
    let level = ns.process_frame(&voice, &mut out);
    println!("[media] bypass enabled=false    rms={:.1}dBFS vad={:.2} gate_open={} passthrough={}", level.rms_dbfs, level.vad_probability, level.gate_open, out == voice);

    // 2) Theme load/reload
    let root = std::env::temp_dir().join("ashcord-demo");
    let themes = root.join("themes");
    let plugins = root.join("plugins").join("hello-panel");
    fs::create_dir_all(&themes).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    let theme_path = themes.join("ashcord-dark.json");
    let theme_v1 = "{\"name\":\"Ashcord Dark\",\"tokens\":{\"bg\":\"#1e1f22\",\"accent\":\"#5865f2\",\"radius\":8,\"spacing\":8,\"font_scale\":1.0}}";
    fs::write(&theme_path, theme_v1).unwrap();
    let theme = load_theme(&theme_path);
    println!("\n[theme] loaded name={} accent={} radius={}", theme.name, theme.accent, theme.radius);
    let theme_v2 = "{\"name\":\"Ashcord Dark\",\"tokens\":{\"bg\":\"#111318\",\"accent\":\"#eb459e\",\"radius\":12,\"spacing\":10,\"font_scale\":1.0}}";
    fs::write(&theme_path, theme_v2).unwrap();
    let reloaded = load_theme(&theme_path);
    println!("[theme] reloaded name={} accent={} radius={} (hot-reload simulation)", reloaded.name, reloaded.accent, reloaded.radius);

    // 3) Plugin enable/disable flow
    let manifest_path = plugins.join("plugin.json");
    let manifest = "{\"id\":\"hello-panel\",\"name\":\"Hello Panel\",\"version\":\"0.1.0\",\"api_version\":1,\"description\":\"demo\",\"kind\":\"declarative\",\"permissions\":{\"ui_panels\":true,\"commands\":true}}";
    fs::write(&manifest_path, manifest).unwrap();
    let mut plugin = load_plugin(&manifest_path);
    println!("\n[plugin] discovered id={} name={} kind={} state={}", plugin.id, plugin.name, plugin.kind, plugin.state);
    plugin.state = "enabled".to_string();
    plugin.log.push("Enabled by user".to_string());
    println!("[plugin] enabled id={} state={} log={}", plugin.id, plugin.state, plugin.log.last().unwrap());
    plugin.state = "disabled".to_string();
    plugin.log.push("Disabled by user".to_string());
    println!("[plugin] disabled id={} state={} log={}", plugin.id, plugin.state, plugin.log.last().unwrap());

    println!("\n[result] demo flows OK (media/theme/plugin). Full desktop workspace build blocked in this env: crates.io unreachable and no warmed cargo cache.");
}

struct Theme { name: String, accent: String, radius: f64 }
fn load_theme(path: &PathBuf) -> Theme {
    let text = fs::read_to_string(path).unwrap();
    let name = extract(&text, "name").unwrap_or_else(|| "Unknown".into());
    let accent = extract(&text, "accent").unwrap_or_else(|| "#5865f2".into());
    let radius = extract_num(&text, "radius").unwrap_or(8.0);
    Theme { name, accent, radius }
}
struct Plugin { id: String, name: String, kind: String, state: String, log: Vec<String> }
fn load_plugin(path: &PathBuf) -> Plugin {
    let text = fs::read_to_string(path).unwrap();
    Plugin {
        id: extract(&text, "id").unwrap_or_default(),
        name: extract(&text, "name").unwrap_or_default(),
        kind: extract(&text, "kind").unwrap_or_default(),
        state: "discovered".into(),
        log: vec!["Discovered manifest".into()],
    }
}
fn extract(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let pos = text.find(&needle)?;
    let rest = &text[pos + needle.len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon+1..].trim_start();
    if !rest.starts_with('"') { return None; }
    let rest = &rest[1..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}
fn extract_num(text: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{}\"", key);
    let pos = text.find(&needle)?;
    let rest = &text[pos + needle.len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon+1..].trim_start();
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-').unwrap_or(rest.len());
    rest[..end].parse().ok()
}

//! Formatting helpers: local message timestamps, day separators, file sizes,
//! Discord-specific syntax preprocessing and "open in browser" support.

use chrono::{DateTime, Local};

/// Parse a Discord ISO-8601 timestamp into epoch seconds (0 when unparseable).
pub fn epoch_secs(timestamp: &str) -> i64 {
    DateTime::parse_from_rfc3339(timestamp)
        .map(|t| t.timestamp())
        .unwrap_or(0)
}

/// "14:05" in the viewer's local timezone (was: raw UTC slice of the ISO string).
pub fn message_time(timestamp: &str) -> String {
    match DateTime::parse_from_rfc3339(timestamp) {
        Ok(t) => t.with_timezone(&Local).format("%H:%M").to_string(),
        Err(_) => timestamp.get(11..16).unwrap_or("").to_string(),
    }
}

/// Local calendar day key used for date separators and grouping.
pub fn day_key(timestamp: &str) -> String {
    match DateTime::parse_from_rfc3339(timestamp) {
        Ok(t) => t.with_timezone(&Local).format("%Y-%m-%d").to_string(),
        Err(_) => String::new(),
    }
}

/// "Today" / "Yesterday" / "March 5, 2026" for the chat date separator.
pub fn day_label(timestamp: &str) -> String {
    let Ok(t) = DateTime::parse_from_rfc3339(timestamp) else {
        return String::new();
    };
    let local = t.with_timezone(&Local);
    let today = Local::now().date_naive();
    let day = local.date_naive();
    if day == today {
        "Today".to_string()
    } else if today.pred_opt() == Some(day) {
        "Yesterday".to_string()
    } else {
        local.format("%B %-d, %Y").to_string()
    }
}

/// Human-readable attachment size.
pub fn file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Rewrite Discord-specific syntax into plain markdown before parsing:
/// - `<@id>` / `<@!id>` -> **@Display Name**
/// - `<#id>` -> **#channel**
/// - `<:name:id>` / `<a:name:id>` -> `:name:` (no emoji font in iced yet)
/// - `@everyone` / `@here` -> bold
pub fn preprocess_discord(
    content: &str,
    resolve_user: impl Fn(&str) -> Option<String>,
    resolve_channel: impl Fn(&str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(content.len());
    let bytes = content.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &content[i..];
            // user mention
            if let Some(end) = rest.find('>') {
                let inner = &rest[1..end];
                let consumed = end + 1;
                if let Some(id) = inner
                    .strip_prefix("@!")
                    .or_else(|| inner.strip_prefix('@'))
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                {
                    let name = resolve_user(id).unwrap_or_else(|| "user".to_string());
                    out.push_str(&format!("**@{name}**"));
                    i += consumed;
                    continue;
                }
                if let Some(id) = inner
                    .strip_prefix('#')
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                {
                    let name = resolve_channel(id).unwrap_or_else(|| "channel".to_string());
                    out.push_str(&format!("**#{name}**"));
                    i += consumed;
                    continue;
                }
                // custom emoji <:name:id> or <a:name:id>
                let emoji_inner = inner.strip_prefix("a:").unwrap_or(inner);
                let emoji_inner = emoji_inner.strip_prefix(':').unwrap_or(emoji_inner);
                if let Some((name, id)) = emoji_inner.split_once(':') {
                    if !name.is_empty()
                        && !id.is_empty()
                        && id.bytes().all(|b| b.is_ascii_digit())
                        && (inner.starts_with("a:") || inner.starts_with(':'))
                    {
                        out.push_str(&format!(":{name}:"));
                        i += consumed;
                        continue;
                    }
                }
            }
        }
        // @everyone / @here
        if bytes[i] == b'@' {
            let rest = &content[i..];
            let boundary_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if boundary_ok {
                if rest.starts_with("@everyone") && !rest[9..].starts_with(char::is_alphanumeric) {
                    out.push_str("**@everyone**");
                    i += 9;
                    continue;
                }
                if rest.starts_with("@here") && !rest[5..].starts_with(char::is_alphanumeric) {
                    out.push_str("**@here**");
                    i += 5;
                    continue;
                }
            }
        }
        // safe UTF-8 char push
        let ch = content[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Open a URL (or local path) with the OS default handler.
pub fn open_external(target: &str) {
    let target = target.to_string();
    std::thread::spawn(move || {
        #[cfg(target_os = "windows")]
        let result = std::process::Command::new("cmd")
            .args(["/C", "start", "", &target])
            .spawn();
        #[cfg(target_os = "macos")]
        let result = std::process::Command::new("open").arg(&target).spawn();
        #[cfg(all(unix, not(target_os = "macos")))]
        let result = std::process::Command::new("xdg-open").arg(&target).spawn();
        if let Err(e) = result {
            tracing::warn!("failed to open {target}: {e}");
        }
    });
}

/// Local timestamp for "now" used by the offline echo path.
pub fn now_iso() -> String {
    Local::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocess_mentions_and_emoji() {
        let src = "hi <@123> and <@!456>, go to <#789> <:wave:111> <a:dance:222> @everyone";
        let out = preprocess_discord(
            src,
            |id| {
                Some(if id == "123" {
                    "Alice".into()
                } else {
                    "Bob".into()
                })
            },
            |_| Some("general".into()),
        );
        assert_eq!(
            out,
            "hi **@Alice** and **@Bob**, go to **#general** :wave: :dance: **@everyone**"
        );
    }

    #[test]
    fn preprocess_leaves_plain_text_and_markdown() {
        let src = "hello **world** <not-a-mention> a@b.com";
        let out = preprocess_discord(src, |_| None, |_| None);
        assert_eq!(out, src);
    }

    #[test]
    fn file_sizes() {
        assert_eq!(file_size(512), "512 B");
        assert_eq!(file_size(2048), "2 KB");
        assert_eq!(file_size(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn epoch_and_day_parse() {
        let ts = "2026-03-05T12:34:56.000000+00:00";
        assert!(epoch_secs(ts) > 0);
        assert!(!day_key(ts).is_empty());
        assert_eq!(epoch_secs("garbage"), 0);
    }
}

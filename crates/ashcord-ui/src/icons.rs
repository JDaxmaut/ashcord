//! Inline SVG icon set.
//!
//! Icons are rendered as tiny SVG documents so the client does not depend on an
//! icon font and stays crisp at every size. The app logo itself is intentionally
//! not an icon: the shell only shows the plain `ASHCORD` wordmark.

use iced::widget::svg;
use iced::{Color, Element};

/// Convert a color to `#rrggbb` for use inside an SVG document.
pub fn hex(color: Color) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (color.r * 255.0) as u8,
        (color.g * 255.0) as u8,
        (color.b * 255.0) as u8
    )
}

/// Stroke path data for a named icon.
fn paths(name: &str) -> &'static str {
    match name {
        "hash" => "<path d='M4 9h16M4 15h16M10 3 8 21M16 3l-2 18'/>",
        "volume" => "<path d='M11 5 6 9H2v6h4l5 4z'/><path d='M15.5 8.5a5 5 0 0 1 0 7M19 5a9 9 0 0 1 0 14'/>",
        "mic" => "<rect x='9' y='2' width='6' height='12' rx='3'/><path d='M5 10a7 7 0 0 0 14 0M12 17v5'/>",
        "mic_off" => "<path d='M2 2l20 20'/><path d='M9 9v3a3 3 0 0 0 5 2M15 5a3 3 0 0 0-6 0v1'/><path d='M5 10a7 7 0 0 0 11 5M19 10a7 7 0 0 1-.6 2.8M12 17v5'/>",
        "headphones" => "<path d='M3 14v-2a9 9 0 0 1 18 0v2'/><rect x='3' y='14' width='4' height='7' rx='1.5'/><rect x='17' y='14' width='4' height='7' rx='1.5'/>",
        "headphone_off" => "<path d='M2 2l20 20'/><path d='M3 14v-2a9 9 0 0 1 14-7.4M21 12v2'/><rect x='3' y='14' width='4' height='7' rx='1.5'/><path d='M17 14h4v7h-4z'/>",
        "settings" => "<circle cx='12' cy='12' r='3'/><path d='M12 2v3M12 19v3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M2 12h3M19 12h3M4.9 19.1 7 17M17 7l2.1-2.1'/>",
        "phone_off" => "<path d='M2 2l20 20'/><path d='M5 4h4l2 5-2.5 1.5a11 11 0 0 0 5 5L15 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 6a2 2 0 0 1 2-2'/>",
        "phone" => "<path d='M5 4h4l2 5-2.5 1.5a11 11 0 0 0 5 5L15 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 6a2 2 0 0 1 2-2'/>",
        "screen" => "<rect x='2' y='4' width='20' height='13' rx='2'/><path d='M8 21h8M12 17v4M12 13V8m0 0-2.5 2.5M12 8l2.5 2.5'/>",
        "camera" => "<path d='M23 7l-7 5 7 5V7z'/><rect x='1' y='5' width='15' height='14' rx='2'/>",
        "camera_off" => "<path d='M2 2l20 20'/><path d='M23 7l-7 5 7 5V7zM16 16H3a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h1M8 5h6a2 2 0 0 1 2 2v6'/>",
        "fullscreen" => "<path d='M8 3H5a2 2 0 0 0-2 2v3M21 8V5a2 2 0 0 0-2-2h-3M16 21h3a2 2 0 0 0 2-2v-3M3 16v3a2 2 0 0 0 2 2h3'/>",
        "chat" => "<path d='M21 11.5a8.4 8.4 0 0 1-9 8.4 9.1 9.1 0 0 1-3.3-.6L3 21l1.7-4.7a8.4 8.4 0 1 1 16.3-4.8z'/>",
        "signal" => "<path d='M2 20h.01M7 20v-4M12 20v-8M17 20V8M22 20V4'/>",
        "shield" => "<path d='M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10'/>",
        "shield_off" => "<path d='M2 2l20 20'/><path d='M12 22s8-4 8-10V5l-8-3-4 1.5M4 5v7c0 6 8 10 8 10'/>",
        "shield_check" => "<path d='M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10'/><path d='m9 12 2 2 4-4'/>",
        "plus" => "<path d='M12 5v14M5 12h14'/>",
        "x" => "<path d='M18 6 6 18M6 6l12 12'/>",
        "check" => "<path d='m20 6-11 11-5-5'/>",
        "chevron_down" => "<path d='m6 9 6 6 6-6'/>",
        "chevron_right" => "<path d='m9 6 6 6-6 6'/>",
        "search" => "<circle cx='11' cy='11' r='7'/><path d='m21 21-4.3-4.3'/>",
        "pin" => "<path d='M12 17v5M9 3h6l-1 7 3 3H7l3-3z'/>",
        "users" => "<circle cx='9' cy='8' r='3.5'/><path d='M2 20a7 7 0 0 1 14 0'/><path d='M16 4.6a3.5 3.5 0 0 1 0 6.8M17.5 13.5A7 7 0 0 1 22 20'/>",
        "user" => "<circle cx='12' cy='8' r='4'/><path d='M4 21a8 8 0 0 1 16 0'/>",
        "list" => "<path d='M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01'/>",
        "send" => "<path d='m22 2-7 20-4-9-9-4z'/><path d='M22 2 11 13'/>",
        "smile" => "<circle cx='12' cy='12' r='9'/><path d='M8 14s1.5 2 4 2 4-2 4-2M9 9h.01M15 9h.01'/>",
        "reply" => "<path d='M9 17 4 12l5-5'/><path d='M20 18v-2a4 4 0 0 0-4-4H4'/>",
        "pencil" => "<path d='M17 3a2.8 2.8 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5z'/>",
        "trash" => "<path d='M3 6h18M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6M10 11v6M14 11v6'/>",
        "more" => "<circle cx='5' cy='12' r='1'/><circle cx='12' cy='12' r='1'/><circle cx='19' cy='12' r='1'/>",
        "lock" => "<rect x='4' y='11' width='16' height='10' rx='2'/><path d='M8 11V7a4 4 0 0 1 8 0v4'/>",
        "download" => "<path d='M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3'/>",
        "file" => "<path d='M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z'/><path d='M14 2v6h6M9 13h6M9 17h6'/>",
        "timer" => "<circle cx='12' cy='13' r='8'/><path d='M12 9v4l2 2M9 2h6'/>",
        "puzzle" => "<path d='M14 7V4a2 2 0 0 0-4 0v3H7a2 2 0 0 0-2 2v3h3a2 2 0 0 1 0 4H5v3a2 2 0 0 0 2 2h3v-3a2 2 0 0 1 4 0v3h3a2 2 0 0 0 2-2v-3h3a2 2 0 0 0 0-4h-3V9a2 2 0 0 0-2-2z'/>",
        "palette" => "<circle cx='13.5' cy='6.5' r='.5'/><circle cx='17.5' cy='10.5' r='.5'/><circle cx='8.5' cy='7.5' r='.5'/><circle cx='6.5' cy='12.5' r='.5'/><path d='M12 2a10 10 0 0 0 0 20c.9 0 1.6-.7 1.6-1.6 0-.4-.2-.8-.4-1.1-.3-.3-.4-.7-.4-1.1 0-.9.7-1.6 1.6-1.6H16a6 6 0 0 0 6-6c0-4.9-4.5-8.6-10-8.6z'/>",
        "sparkles" => "<path d='m12 3 1.9 5.8L19.7 10.7l-5.8 1.9L12 18.4l-1.9-5.8L4.3 10.7l5.8-1.9z'/><path d='M5 3v4M3 5h4M19 17v4M17 19h4'/>",
        "audio" => "<path d='M2 10v3M6 6v11M10 3v18M14 8v7M18 5v13M22 10v3'/>",
        "sliders" => "<path d='M21 4h-7M10 4H3M21 12h-9M8 12H3M21 20h-5M12 20H3M14 2v4M8 10v4M16 18v4'/>",
        "radio" => "<circle cx='12' cy='12' r='2'/><path d='M16.2 7.8a6 6 0 0 1 0 8.4M7.8 16.2a6 6 0 0 1 0-8.4M19 5a10 10 0 0 1 0 14M5 19A10 10 0 0 1 5 5'/>",
        "refresh" => "<path d='M21 12a9 9 0 1 1-2.6-6.4M21 3v6h-6'/>",
        "message" => "<path d='M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z'/>",
        "panel_right" => "<rect x='3' y='3' width='18' height='18' rx='2'/><path d='M15 3v18'/>",
        "menu" => "<path d='M4 6h16M4 12h16M4 18h16'/>",
        "log_out" => "<path d='M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4M16 17l5-5-5-5M21 12H9'/>",
        "paperclip" => "<path d='m21.4 11.05-9.19 9.19a6 6 0 0 1-8.49-8.49l8.57-8.57A4 4 0 1 1 18 8.84l-8.59 8.57a2 2 0 0 1-2.83-2.83l8.49-8.48'/>",
        "image" => "<rect x='3' y='3' width='18' height='18' rx='2'/><circle cx='9' cy='9' r='2'/><path d='m21 15-3.1-3.1a2 2 0 0 0-2.8 0L6 21'/>",
        "info" => "<circle cx='12' cy='12' r='9'/><path d='M12 16v-4M12 8h.01'/>",
        _ => "<circle cx='12' cy='12' r='9'/>",
    }
}

/// Render a named icon as an SVG element.
pub fn icon<'a, M: 'a>(name: &str, color: Color, size: f32) -> Element<'a, M> {
    let doc = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='{}' stroke-width='1.6' stroke-linecap='round' stroke-linejoin='round'>{}</svg>",
        hex(color),
        paths(name)
    );
    svg(svg::Handle::from_memory(doc.into_bytes()))
        .width(size)
        .height(size)
        .into()
}

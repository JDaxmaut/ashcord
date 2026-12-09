//! Clipboard paste helpers.
//!
//! Reads whatever the user last copied so it can be dropped straight into the
//! chat composer:
//!
//! - files copied from Explorer (`CF_HDROP`) are uploaded as-is;
//! - images copied from browsers / screenshot tools (`CF_DIB`, `CF_DIBV5`,
//!   `CF_BITMAP`) are re-encoded to PNG and uploaded as an attachment.
//!
//! Plain text is intentionally ignored here so the focused `text_input` keeps
//! handling normal Ctrl+V itself (no double paste).

use std::path::PathBuf;

/// What the clipboard currently offers that we can upload.
pub enum ClipboardPaste {
    /// One or more files copied from Explorer (or any other app using HDROP).
    Files(Vec<PathBuf>),
    /// A copied image, already re-encoded as PNG bytes.
    Image(Vec<u8>),
    /// Nothing uploadable (text-only clipboard, or unsupported platform).
    None,
}

/// Inspect the clipboard and return an uploadable payload if any.
pub fn read_paste() -> ClipboardPaste {
    #[cfg(windows)]
    {
        read_paste_windows()
    }
    #[cfg(not(windows))]
    {
        ClipboardPaste::None
    }
}

#[cfg(windows)]
fn read_paste_windows() -> ClipboardPaste {
    use clipboard_win::{formats, Clipboard, Getter};

    // The clipboard is a shared, single-owner resource; retry briefly if another
    // app is holding it open right now.
    let _clipboard = match Clipboard::new_attempts(8) {
        Ok(clipboard) => clipboard,
        Err(_) => return ClipboardPaste::None,
    };

    // 1) Explorer / file-manager copy: CF_HDROP.
    let mut files: Vec<PathBuf> = Vec::new();
    if formats::FileList.read_clipboard(&mut files).is_ok() {
        files.retain(|path| path.exists());
        if !files.is_empty() {
            return ClipboardPaste::Files(files);
        }
    }

    // 2) Images copied by browsers / screenshot tools: CF_DIB (8) and
    //    CF_DIBV5 (17). The clipboard stores a headerless DIB, so wrap it in a
    //    BMP file header before handing it to the image decoder.
    for format in [8u32, 17u32] {
        let mut dib = Vec::new();
        if formats::RawData(format).read_clipboard(&mut dib).is_ok() && !dib.is_empty() {
            if let Some(png) = dib_to_png(&dib) {
                return ClipboardPaste::Image(png);
            }
        }
    }

    // 3) Fallback: CF_BITMAP. `clipboard-win` already turns it into a complete
    //    BMP file for us.
    let mut bmp = Vec::new();
    if formats::Bitmap.read_clipboard(&mut bmp).is_ok() && !bmp.is_empty() {
        if let Some(png) = bmp_to_png(&bmp) {
            return ClipboardPaste::Image(png);
        }
    }

    ClipboardPaste::None
}

/// Wrap a clipboard `CF_DIB`/`CF_DIBV5` payload in a BMP file header.
#[cfg(windows)]
fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 12 {
        return None;
    }

    let header_size = u32::from_le_bytes(dib.get(0..4)?.try_into().ok()?) as usize;
    if header_size < 12 || header_size > dib.len() {
        return None;
    }

    // BITMAPCOREHEADER is 12 bytes and stores fields at different offsets.
    let core = header_size == 12;
    let bit_count = if core {
        u16::from_le_bytes(dib.get(10..12)?.try_into().ok()?) as usize
    } else {
        u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?) as usize
    };
    let compression = if header_size >= 40 {
        u32::from_le_bytes(dib.get(16..20)?.try_into().ok()?)
    } else {
        0
    };
    let colors_used = if header_size >= 40 {
        u32::from_le_bytes(dib.get(32..36)?.try_into().ok()?) as usize
    } else {
        0
    };

    // BI_BITFIELDS / BI_ALPHABITFIELDS put three colour masks after a plain
    // BITMAPINFOHEADER. V4/V5 headers already embed them.
    let masks = if header_size == 40 && matches!(compression, 3 | 6) {
        12
    } else {
        0
    };
    let palette_entries = if bit_count <= 8 {
        if colors_used != 0 {
            colors_used
        } else {
            1usize << bit_count
        }
    } else {
        0
    };
    let palette_entry_size = if core { 3 } else { 4 };
    let pixel_offset = 14 + header_size + masks + palette_entries * palette_entry_size;

    let file_size = 14 + dib.len();
    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes()); // reserved
    bmp.extend_from_slice(&(pixel_offset as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

#[cfg(windows)]
fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let bmp = dib_to_bmp(dib)?;
    bmp_to_png(&bmp)
}

#[cfg(windows)]
fn bmp_to_png(bmp: &[u8]) -> Option<Vec<u8>> {
    use image::{DynamicImage, ImageFormat};

    let image = image::load_from_memory_with_format(bmp, ImageFormat::Bmp).ok()?;
    let rgba: DynamicImage = image.to_rgba8().into();
    let mut out = std::io::Cursor::new(Vec::new());
    rgba.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

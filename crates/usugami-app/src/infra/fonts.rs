//! Font setup.
//!
//! * The editor's fixed-width font is, in order: the font file from the
//!   settings, a Japanese fixed-width system font on Windows (BIZ UDGothic,
//!   then MS Gothic — the same grid as Sakura Editor, where a full-width
//!   character is exactly two half-width characters), or egui's built-in Hack.
//! * Characters missing from those fonts (kanji, emoji, ...) are looked up in
//!   the OS font fallback on first use, on a background thread, so startup
//!   does not pay for enumerating system fonts.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, FontData, FontFamily};
use eframe::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use egui_system_font_provider::SystemFontProvider;
use usugami_core::Settings;

/// Installs the fonts for `settings`. Returns a warning if a configured font
/// file could not be loaded (the built-in font is used instead).
pub fn install(ctx: &egui::Context, settings: &Settings) -> Option<String> {
    let locale = (!settings.font_locale.trim().is_empty()).then_some(settings.font_locale.trim());
    ctx.add_font_provider(Arc::new(SystemFontProvider::new().with_locale(locale)));

    let (path, index, configured) = match &settings.font_path {
        Some(path) if !path.trim().is_empty() => (PathBuf::from(path.trim()), settings.font_index, true),
        _ => match platform_monospace_font() {
            Some((path, index)) => (path, index, false),
            None => return None,
        },
    };
    match map_font(&path) {
        Ok(map) => {
            ctx.add_font(FontInsert::new(
                "usugami-editor",
                FontData::from_blob(Arc::new(map), index),
                vec![InsertFontFamily { family: FontFamily::Monospace, priority: FontPriority::Highest }],
            ));
            None
        }
        Err(e) if configured => Some(format!("フォント {} を読み込めませんでした: {e}", path.display())),
        Err(_) => None,
    }
}

fn map_font(path: &Path) -> std::io::Result<memmap2::Mmap> {
    let file = File::open(path)?;
    // SAFETY: font files are not expected to change while the editor runs;
    // mapping avoids copying several megabytes at startup.
    unsafe { memmap2::Mmap::map(&file) }
}

/// A Japanese fixed-width font that ships with the OS, if any.
fn platform_monospace_font() -> Option<(PathBuf, u32)> {
    if cfg!(windows) {
        let fonts = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
        // Index 0 of both collections is the fixed-width face.
        ["BIZ-UDGothicR.ttc", "msgothic.ttc"].into_iter().map(|name| fonts.join(name)).find(|p| p.is_file()).map(|p| (p, 0))
    } else {
        None
    }
}

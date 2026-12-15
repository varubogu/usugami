//! Profiles and their settings.
//!
//! A profile is an isolated set of settings, session and identity (window
//! title, accent colour, taskbar/app id), so that e.g. a "memo" profile and a
//! "logs" profile behave like two separate applications.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::encoding::LineEnding;

pub const DEFAULT_PROFILE: &str = "default";
const MAX_NAME_CHARS: usize = 32;

/// A validated profile name, safe to use as a directory name on every OS.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProfileName(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileNameError {
    Empty,
    TooLong,
    InvalidChar(char),
    Reserved,
}

impl fmt::Display for ProfileNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProfileNameError::Empty => write!(f, "プロファイル名が空です"),
            ProfileNameError::TooLong => write!(f, "プロファイル名は{MAX_NAME_CHARS}文字以内にしてください"),
            ProfileNameError::InvalidChar(c) => write!(f, "プロファイル名に使えない文字です: {c:?}"),
            ProfileNameError::Reserved => write!(f, "この名前は予約されているため使えません"),
        }
    }
}

impl std::error::Error for ProfileNameError {}

impl ProfileName {
    pub fn new(name: &str) -> Result<Self, ProfileNameError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ProfileNameError::Empty);
        }
        if name.chars().count() > MAX_NAME_CHARS {
            return Err(ProfileNameError::TooLong);
        }
        // Letters/digits of any script plus a few separators; nothing that
        // is special in paths, shells or desktop entry files.
        if let Some(c) = name.chars().find(|&c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))) {
            return Err(ProfileNameError::InvalidChar(c));
        }
        // Device names that Windows refuses as directory names.
        let upper = name.to_ascii_uppercase();
        let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&upper.as_str())
            || ((upper.starts_with("COM") || upper.starts_with("LPT"))
                && upper.len() == 4
                && upper.as_bytes()[3].is_ascii_digit());
        if reserved {
            return Err(ProfileNameError::Reserved);
        }
        Ok(Self(name.to_owned()))
    }

    pub fn default_profile() -> Self {
        Self(DEFAULT_PROFILE.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_default(&self) -> bool {
        self.0 == DEFAULT_PROFILE
    }

    /// An identifier usable as an OS application id (taskbar grouping,
    /// Wayland app id): ASCII only, stable for a given name.
    pub fn app_id(&self) -> String {
        if self.is_default() {
            return "usugami".to_owned();
        }
        let mut id = String::from("usugami.");
        for c in self.0.chars() {
            if c.is_ascii_alphanumeric() {
                id.push(c.to_ascii_lowercase());
            } else if c == '-' || c == '_' {
                id.push(c);
            } else {
                // Non-ASCII names: encode the code point to stay unique.
                id.push_str(&format!("_{:x}", c as u32));
            }
        }
        id
    }
}

impl TryFrom<String> for ProfileName {
    type Error = ProfileNameError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<ProfileName> for String {
    fn from(value: ProfileName) -> Self {
        value.0
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Per-profile settings. Unknown or missing keys fall back to defaults, so
/// settings files survive upgrades in both directions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Text size in points.
    pub font_size: f32,
    /// Render text with a fixed-width font.
    pub monospace: bool,
    /// Optional font file (TTF/OTF/TTC) used before the built-in fonts.
    pub font_path: Option<String>,
    /// Face index inside a font collection (.ttc) given by `font_path`.
    pub font_index: u32,
    /// Language used to pick fallback fonts for CJK text (BCP-47, e.g. "ja").
    pub font_locale: String,
    pub tab_width: usize,
    pub insert_spaces: bool,
    pub auto_indent: bool,
    pub show_line_numbers: bool,
    pub highlight_current_line: bool,
    pub theme: Theme,
    /// Profile colour (RGB) shown in the tab bar and title, to tell profiles apart.
    pub accent_color: [u8; 3],
    pub always_on_top: bool,
    pub explorer_visible: bool,
    pub explorer_width: f32,
    pub show_hidden_files: bool,
    /// Line ending for new documents.
    pub default_line_ending: LineEnding,
    /// Files at least this large are memory-mapped instead of read into RAM.
    pub mmap_threshold_mb: u64,
    /// Files at least this large open read-only (can be unlocked per tab).
    pub read_only_threshold_mb: u64,
    /// Reopen the previous tabs and folder on start.
    pub restore_session: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: 14.0,
            monospace: true,
            font_path: None,
            font_index: 0,
            font_locale: "ja".to_owned(),
            tab_width: 4,
            insert_spaces: false,
            auto_indent: true,
            show_line_numbers: true,
            highlight_current_line: true,
            theme: Theme::System,
            accent_color: [0x3d, 0x8b, 0xd9],
            always_on_top: false,
            explorer_visible: true,
            explorer_width: 220.0,
            show_hidden_files: false,
            default_line_ending: LineEnding::platform_default(),
            mmap_threshold_mb: 16,
            read_only_threshold_mb: 512,
            restore_session: true,
        }
    }
}

impl Settings {
    /// Clamps values loaded from a hand-edited file into sane ranges.
    pub fn sanitized(mut self) -> Self {
        self.font_size = if self.font_size.is_finite() { self.font_size.clamp(6.0, 72.0) } else { 14.0 };
        self.tab_width = self.tab_width.clamp(1, 16);
        self.explorer_width = if self.explorer_width.is_finite() { self.explorer_width.clamp(120.0, 800.0) } else { 220.0 };
        self.mmap_threshold_mb = self.mmap_threshold_mb.max(1);
        self.read_only_threshold_mb = self.read_only_threshold_mb.max(1);
        self
    }

    pub fn edit_options(&self) -> crate::document::EditOptions {
        crate::document::EditOptions {
            tab_width: self.tab_width,
            insert_spaces: self.insert_spaces,
            auto_indent: self.auto_indent,
        }
    }

    pub fn mmap_threshold_bytes(&self) -> u64 {
        self.mmap_threshold_mb.saturating_mul(1024 * 1024)
    }

    pub fn read_only_threshold_bytes(&self) -> u64 {
        self.read_only_threshold_mb.saturating_mul(1024 * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_name_validation() {
        assert!(ProfileName::new("work").is_ok());
        assert!(ProfileName::new("メモ 2").is_ok());
        assert_eq!(ProfileName::new("  ").unwrap_err(), ProfileNameError::Empty);
        assert_eq!(ProfileName::new("a/b").unwrap_err(), ProfileNameError::InvalidChar('/'));
        assert_eq!(ProfileName::new("..").unwrap_err(), ProfileNameError::InvalidChar('.'));
        assert_eq!(ProfileName::new("con").unwrap_err(), ProfileNameError::Reserved);
        assert_eq!(ProfileName::new("COM1").unwrap_err(), ProfileNameError::Reserved);
        assert!(ProfileName::new("COMMON").is_ok());
        assert_eq!(ProfileName::new(&"x".repeat(33)).unwrap_err(), ProfileNameError::TooLong);
    }

    #[test]
    fn app_ids_are_ascii_and_distinct() {
        assert_eq!(ProfileName::default_profile().app_id(), "usugami");
        assert_eq!(ProfileName::new("Work-1").unwrap().app_id(), "usugami.work-1");
        let jp = ProfileName::new("メモ").unwrap().app_id();
        assert!(jp.is_ascii());
        assert_ne!(jp, ProfileName::new("メ").unwrap().app_id());
    }

    #[test]
    fn sanitize_clamps() {
        let s = Settings { font_size: f32::NAN, tab_width: 0, ..Settings::default() }.sanitized();
        assert_eq!(s.font_size, 14.0);
        assert_eq!(s.tab_width, 1);
    }
}

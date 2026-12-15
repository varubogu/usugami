//! usugami — a very light text editor.
//!
//! Usage: `usugami [--profile NAME] [--data-dir DIR] [FILE | FOLDER]...`

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod infra;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use eframe::egui::{IconData, ViewportBuilder, WindowLevel};
use usugami_core::{ProfileName, Settings};

use crate::infra::paths::DataDirs;
use crate::infra::profile_store::ProfileStore;
use crate::ui::{Startup, UsugamiApp};

const HELP: &str = "\
usugami - 軽量テキストエディタ

使い方:
  usugami [オプション] [ファイル | フォルダ]...

オプション:
  -p, --profile <名前>   使用するプロファイル（無ければ作成）。既定: default
      --data-dir <DIR>   設定の保存先を指定（ポータブル運用向け）
      --list-profiles    プロファイル一覧を表示して終了
  -h, --help             このヘルプを表示
  -V, --version          バージョンを表示
";

static PROCESS_START: OnceLock<Instant> = OnceLock::new();

/// With `USUGAMI_STARTUP_TRACE=1`, prints how long startup phases took.
pub fn trace_startup(phase: &str) {
    if std::env::var_os("USUGAMI_STARTUP_TRACE").is_some()
        && let Some(start) = PROCESS_START.get()
    {
        attach_console();
        eprintln!("[startup] {phase}: {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
    }
}

#[derive(Debug, Default)]
struct Args {
    profile: Option<String>,
    data_dir: Option<PathBuf>,
    list_profiles: bool,
    help: bool,
    version: bool,
    files: Vec<PathBuf>,
}

fn parse_args(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut only_files = false;
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy();
        if only_files || !text.starts_with('-') || text == "-" {
            parsed.files.push(PathBuf::from(arg));
            continue;
        }
        match text.as_ref() {
            "--" => only_files = true,
            "-p" | "--profile" => {
                parsed.profile = Some(args.next().ok_or("--profile には名前が必要です")?.to_string_lossy().into_owned())
            }
            "--data-dir" => parsed.data_dir = Some(PathBuf::from(args.next().ok_or("--data-dir にはフォルダが必要です")?)),
            "--list-profiles" => parsed.list_profiles = true,
            "-h" | "--help" => parsed.help = true,
            "-V" | "--version" => parsed.version = true,
            other => {
                if let Some(name) = other.strip_prefix("--profile=") {
                    parsed.profile = Some(name.to_owned());
                } else {
                    return Err(format!("不明なオプション: {other}"));
                }
            }
        }
    }
    Ok(parsed)
}

/// GUI-subsystem programs have no console; borrow the parent's for CLI output.
fn attach_console() {
    #[cfg(windows)]
    // SAFETY: plain Win32 call without pointers.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
}

/// A small page-shaped icon whose header has the profile colour, so the
/// profiles can be told apart in the taskbar.
fn profile_icon(accent: [u8; 3]) -> IconData {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let inside = (5..27).contains(&x) && (2..30).contains(&y);
            let border = inside && (x == 5 || x == 26 || y == 2 || y == 29);
            let header = inside && y < 10;
            let line = inside && !header && (14..27).contains(&y) && y % 4 == 2 && (9..23).contains(&x);
            let color = match () {
                _ if !inside => [0, 0, 0, 0],
                _ if border => [60, 60, 60, 255],
                _ if header => [accent[0], accent[1], accent[2], 255],
                _ if line => [150, 150, 150, 255],
                _ => [250, 250, 250, 255],
            };
            let i = ((y * SIZE + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&color);
        }
    }
    IconData { rgba, width: SIZE, height: SIZE }
}

fn main() -> ExitCode {
    PROCESS_START.get_or_init(Instant::now);
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            attach_console();
            eprintln!("{e}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    if args.help || args.version {
        attach_console();
        if args.help {
            print!("{HELP}");
        } else {
            println!("usugami {}", env!("CARGO_PKG_VERSION"));
        }
        return ExitCode::SUCCESS;
    }

    let Some(dirs) = args.data_dir.clone().map(DataDirs::at).or_else(DataDirs::locate) else {
        attach_console();
        eprintln!("設定フォルダを決定できません。--data-dir を指定してください");
        return ExitCode::FAILURE;
    };
    let store = ProfileStore::new(dirs);

    if args.list_profiles {
        attach_console();
        for name in store.list() {
            println!("{name}");
        }
        return ExitCode::SUCCESS;
    }

    let profile = match args.profile.as_deref().map(ProfileName::new).transpose() {
        Ok(name) => name.unwrap_or_else(ProfileName::default_profile),
        Err(e) => {
            attach_console();
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };

    let mut warnings = Vec::new();
    if !store.exists(&profile)
        && let Err(e) = store.create(&profile, &Settings::default())
    {
        warnings.push(format!("プロファイルを作成できませんでした: {e}"));
    }
    let settings = store.load_settings(&profile);
    let session = store.load_session(&profile);
    warnings.extend(settings.warning.map(|w| w.to_string()));
    warnings.extend(session.warning.map(|w| w.to_string()));
    let (settings, session) = (settings.value, session.value);

    // Each profile is its own "application" to the OS shell.
    infra::platform::set_process_app_id(&profile.app_id());

    let title = if profile.is_default() { "usugami".to_owned() } else { format!("usugami [{profile}]") };
    let viewport = ViewportBuilder::default()
        .with_title(title)
        .with_app_id(profile.app_id())
        .with_inner_size(session.window_size.unwrap_or([960.0, 680.0]))
        .with_min_inner_size([360.0, 240.0])
        .with_drag_and_drop(true)
        .with_icon(Arc::new(profile_icon(settings.accent_color)))
        .with_window_level(if settings.always_on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal });
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        // Installed by the app itself, with the profile's language preference.
        system_font_fallback: false,
        persist_window: false,
        ..Default::default()
    };

    trace_startup("settings loaded");
    let startup = Startup { profile, store, settings, session, files: args.files, warnings };
    // eframe's API takes the app as a trait object; this is its only use.
    let result = eframe::run_native("usugami", options, Box::new(|cc| Ok(Box::new(UsugamiApp::new(cc, startup)))));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            attach_console();
            eprintln!("起動に失敗しました: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        parse_args(args.iter().map(std::ffi::OsString::from))
    }

    #[test]
    fn parses_profile_and_files() {
        let a = parse(&["--profile", "work", "a.txt", "--", "-weird.txt"]).unwrap();
        assert_eq!(a.profile.as_deref(), Some("work"));
        assert_eq!(a.files, vec![PathBuf::from("a.txt"), PathBuf::from("-weird.txt")]);
        let b = parse(&["--profile=memo", "-p", "logs"]).unwrap();
        assert_eq!(b.profile.as_deref(), Some("logs"));
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["--profile"]).is_err());
    }

    #[test]
    fn icon_has_expected_size() {
        let icon = profile_icon([255, 0, 0]);
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
    }
}

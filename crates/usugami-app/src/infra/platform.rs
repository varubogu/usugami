//! OS integration that makes each profile behave like a separate application.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use usugami_core::ProfileName;

#[derive(Debug, thiserror::Error)]
#[allow(dead_code, reason = "some variants are only constructed on certain platforms")]
pub enum PlatformError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("デスクトップフォルダが見つかりません")]
    NoDesktop,
    #[error("ショートカットの作成に失敗しました: {0}")]
    ShortcutFailed(String),
    #[error("この OS ではショートカット作成に未対応です。`usugami --profile <名前>` で起動してください")]
    Unsupported,
}

/// Gives the process its own taskbar identity on Windows, so every profile
/// gets a separate taskbar button group (and can be pinned separately).
/// Must be called before the first window is created. No-op elsewhere; on
/// Linux the per-profile app id is set on the window instead.
pub fn set_process_app_id(app_id: &str) {
    #[cfg(windows)]
    {
        let wide: Vec<u16> = app_id.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 string that outlives the call.
        unsafe {
            windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
        }
    }
    #[cfg(not(windows))]
    let _ = app_id;
}

/// Starts a new instance of the editor with the given profile.
/// `extra_args` carries options such as `--data-dir` to the new instance.
pub fn launch_profile(profile: &ProfileName, extra_args: &[OsString]) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    Command::new(exe).args(extra_args).arg("--profile").arg(profile.as_str()).spawn()?;
    Ok(())
}

/// Creates a launcher for the profile (desktop shortcut on Windows, menu
/// entry on Linux). Returns where it was created.
pub fn create_shortcut(profile: &ProfileName, extra_args: &[OsString]) -> Result<PathBuf, PlatformError> {
    let exe = std::env::current_exe()?;
    let extra: Vec<String> = extra_args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    imp::create_shortcut(profile, &exe, &extra)
}

#[cfg(windows)]
mod imp {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use usugami_core::ProfileName;

    use super::PlatformError;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Command line for the shortcut, each argument in double quotes.
    fn windows_args(extra: &[String], profile: &ProfileName) -> String {
        extra
            .iter()
            .map(String::as_str)
            .chain(["--profile", profile.as_str()])
            .map(|a| format!("\"{}\"", a.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn create_shortcut(profile: &ProfileName, exe: &Path, extra: &[String]) -> Result<PathBuf, PlatformError> {
        let desktop =
            directories::UserDirs::new().and_then(|d| d.desktop_dir().map(Path::to_path_buf)).ok_or(PlatformError::NoDesktop)?;
        let lnk = desktop.join(format!("usugami ({}).lnk", profile.as_str()));
        // Values are passed through environment variables, never spliced
        // into the script, so no quoting issues or injection are possible.
        let script = "$s = (New-Object -ComObject WScript.Shell).CreateShortcut($env:USUGAMI_LNK); \
                      $s.TargetPath = $env:USUGAMI_EXE; $s.Arguments = $env:USUGAMI_ARGS; \
                      $s.WorkingDirectory = Split-Path -Parent $env:USUGAMI_EXE; \
                      $s.IconLocation = $env:USUGAMI_EXE + ',0'; $s.Save()";
        let output = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
            .env("USUGAMI_LNK", &lnk)
            .env("USUGAMI_EXE", exe)
            .env("USUGAMI_ARGS", windows_args(extra, profile))
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if output.status.success() {
            Ok(lnk)
        } else {
            Err(PlatformError::ShortcutFailed(String::from_utf8_lossy(&output.stderr).trim().to_owned()))
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::fs;
    use std::path::{Path, PathBuf};

    use usugami_core::ProfileName;

    use super::PlatformError;

    /// Quotes an argument for the `Exec` key of a desktop entry.
    fn quote_exec(arg: &str) -> String {
        let mut out = String::from("\"");
        for c in arg.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    }

    pub fn create_shortcut(profile: &ProfileName, exe: &Path, extra: &[String]) -> Result<PathBuf, PlatformError> {
        let base = directories::BaseDirs::new().ok_or(PlatformError::NoDesktop)?;
        let dir = base.data_local_dir().join("applications");
        fs::create_dir_all(&dir)?;
        let app_id = profile.app_id();
        let path = dir.join(format!("{app_id}.desktop"));
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=usugami ({name})\nComment=usugami text editor - profile {name}\n\
             Exec={exe}{extra} --profile {arg} %F\nTerminal=false\nCategories=Utility;TextEditor;\n\
             MimeType=text/plain;\nStartupWMClass={app_id}\n",
            name = profile.as_str(),
            exe = quote_exec(&exe.to_string_lossy()),
            extra = extra.iter().map(|a| format!(" {}", quote_exec(a))).collect::<String>(),
            arg = quote_exec(profile.as_str()),
        );
        fs::write(&path, entry)?;
        Ok(path)
    }
}

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
mod imp {
    use std::path::{Path, PathBuf};

    use usugami_core::ProfileName;

    use super::PlatformError;

    pub fn create_shortcut(_profile: &ProfileName, _exe: &Path, _extra: &[String]) -> Result<PathBuf, PlatformError> {
        Err(PlatformError::Unsupported)
    }
}

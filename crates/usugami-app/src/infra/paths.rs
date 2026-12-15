//! Where profiles are stored.
//!
//! Normal mode uses the per-user configuration directory of the OS
//! (`%APPDATA%\usugami` on Windows, `~/.config/usugami` on Linux,
//! `~/Library/Application Support/usugami` on macOS).
//!
//! Portable mode: if a folder named `usugami-data` exists next to the
//! executable, everything is stored there instead (handy on a USB stick).

use std::path::{Path, PathBuf};

use usugami_core::ProfileName;

pub const PORTABLE_DIR_NAME: &str = "usugami-data";

#[derive(Debug, Clone)]
pub struct DataDirs {
    root: PathBuf,
    portable: bool,
    /// Chosen with `--data-dir`; must be passed on to launched instances.
    explicit: bool,
}

impl DataDirs {
    /// Picks the portable directory if present, otherwise the OS config dir.
    pub fn locate() -> Option<Self> {
        if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|p| p.join(PORTABLE_DIR_NAME)))
            && dir.is_dir()
        {
            return Some(Self { root: dir, portable: true, explicit: false });
        }
        let dirs = directories::ProjectDirs::from("", "", "usugami")?;
        Some(Self { root: dirs.config_dir().to_path_buf(), portable: false, explicit: false })
    }

    /// Uses an explicit directory (command line `--data-dir`, tests).
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        // Absolute, so launched instances and shortcuts work from any folder.
        let root = std::path::absolute(&root).unwrap_or(root);
        Self { root, portable: false, explicit: true }
    }

    /// Arguments that make another instance use the same data directory.
    pub fn launch_args(&self) -> Vec<std::ffi::OsString> {
        if self.explicit { vec!["--data-dir".into(), self.root.clone().into_os_string()] } else { Vec::new() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_portable(&self) -> bool {
        self.portable
    }

    pub fn profiles_root(&self) -> PathBuf {
        self.root.join("profiles")
    }

    pub fn profile_dir(&self, name: &ProfileName) -> PathBuf {
        self.profiles_root().join(name.as_str())
    }
}

//! Reading and writing profiles (settings + session) as TOML files.
//!
//! Layout: `<root>/profiles/<name>/settings.toml` and `session.toml`.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;
use usugami_core::{ProfileName, Session, Settings};

use super::paths::DataDirs;

const SETTINGS_FILE: &str = "settings.toml";
const SESSION_FILE: &str = "session.toml";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("ファイル操作に失敗しました: {0}")]
    Io(#[from] io::Error),
    #[error("設定ファイルを読み取れませんでした: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("設定を書き出せませんでした: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("プロファイル「{0}」は既に存在します")]
    AlreadyExists(ProfileName),
    #[error("既定のプロファイルは削除できません")]
    CannotDeleteDefault,
}

/// Loaded file plus a warning if it could not be parsed (defaults were used).
pub struct Loaded<T> {
    pub value: T,
    pub warning: Option<StoreError>,
}

#[derive(Debug, Clone)]
pub struct ProfileStore {
    dirs: DataDirs,
}

impl ProfileStore {
    pub fn new(dirs: DataDirs) -> Self {
        Self { dirs }
    }

    pub fn dirs(&self) -> &DataDirs {
        &self.dirs
    }

    /// All profiles on disk, sorted, always including the default one.
    pub fn list(&self) -> Vec<ProfileName> {
        let mut names: Vec<ProfileName> = fs::read_dir(self.dirs.profiles_root())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| ProfileName::new(e.file_name().to_str()?).ok())
            .collect();
        if !names.iter().any(ProfileName::is_default) {
            names.push(ProfileName::default_profile());
        }
        names.sort_by(|a, b| b.is_default().cmp(&a.is_default()).then_with(|| a.cmp(b)));
        names
    }

    pub fn exists(&self, name: &ProfileName) -> bool {
        self.dirs.profile_dir(name).is_dir()
    }

    pub fn load_settings(&self, name: &ProfileName) -> Loaded<Settings> {
        let loaded = self.load_toml::<Settings>(&self.dirs.profile_dir(name).join(SETTINGS_FILE));
        Loaded { value: loaded.value.sanitized(), warning: loaded.warning }
    }

    pub fn save_settings(&self, name: &ProfileName, settings: &Settings) -> Result<(), StoreError> {
        self.save_toml(&self.dirs.profile_dir(name).join(SETTINGS_FILE), settings)
    }

    pub fn load_session(&self, name: &ProfileName) -> Loaded<Session> {
        self.load_toml(&self.dirs.profile_dir(name).join(SESSION_FILE))
    }

    pub fn save_session(&self, name: &ProfileName, session: &Session) -> Result<(), StoreError> {
        self.save_toml(&self.dirs.profile_dir(name).join(SESSION_FILE), session)
    }

    /// Creates a new profile with the given initial settings.
    pub fn create(&self, name: &ProfileName, settings: &Settings) -> Result<(), StoreError> {
        if self.exists(name) {
            return Err(StoreError::AlreadyExists(name.clone()));
        }
        self.save_settings(name, settings)
    }

    /// Deletes a profile and everything stored in it.
    pub fn delete(&self, name: &ProfileName) -> Result<(), StoreError> {
        if name.is_default() {
            return Err(StoreError::CannotDeleteDefault);
        }
        fs::remove_dir_all(self.dirs.profile_dir(name))?;
        Ok(())
    }

    fn load_toml<T: DeserializeOwned + Default>(&self, path: &Path) -> Loaded<T> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Loaded { value: T::default(), warning: None },
            Err(e) => return Loaded { value: T::default(), warning: Some(e.into()) },
        };
        match toml::from_str(&text) {
            Ok(value) => Loaded { value, warning: None },
            Err(e) => Loaded { value: T::default(), warning: Some(e.into()) },
        }
    }

    /// Writes via a temporary file + rename so a crash never leaves a
    /// half-written settings file behind.
    fn save_toml<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), StoreError> {
        let text = toml::to_string_pretty(value)?;
        let dir = path.parent().expect("profile files live in a directory");
        fs::create_dir_all(dir)?;
        let tmp = path.with_extension("toml.tmp");
        {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ProfileStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(DataDirs::at(dir.path()));
        (dir, store)
    }

    #[test]
    fn missing_files_give_defaults() {
        let (_dir, store) = store();
        let loaded = store.load_settings(&ProfileName::default_profile());
        assert_eq!(loaded.value, Settings::default());
        assert!(loaded.warning.is_none());
        assert_eq!(store.list(), vec![ProfileName::default_profile()]);
    }

    #[test]
    fn create_list_round_trip_and_delete() {
        let (_dir, store) = store();
        let work = ProfileName::new("work").unwrap();
        let settings = Settings { font_size: 20.0, always_on_top: true, ..Settings::default() };
        store.create(&work, &settings).unwrap();
        assert!(matches!(store.create(&work, &settings), Err(StoreError::AlreadyExists(_))));
        assert_eq!(store.list(), vec![ProfileName::default_profile(), work.clone()]);
        assert_eq!(store.load_settings(&work).value, settings);

        let mut session = Session::default();
        session.touch_recent("a.txt".into());
        store.save_session(&work, &session).unwrap();
        assert_eq!(store.load_session(&work).value, session);

        store.delete(&work).unwrap();
        assert!(!store.exists(&work));
        assert!(store.delete(&ProfileName::default_profile()).is_err());
    }

    #[test]
    fn broken_settings_fall_back_with_warning() {
        let (_dir, store) = store();
        let name = ProfileName::default_profile();
        let path = store.dirs().profile_dir(&name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(SETTINGS_FILE), "font_size = \"big\"").unwrap();
        let loaded = store.load_settings(&name);
        assert_eq!(loaded.value, Settings::default());
        assert!(loaded.warning.is_some());
    }

    #[test]
    fn partial_settings_keep_other_defaults() {
        let (_dir, store) = store();
        let name = ProfileName::default_profile();
        let path = store.dirs().profile_dir(&name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(SETTINGS_FILE), "tab_width = 8\nunknown_key = 1\n").unwrap();
        let loaded = store.load_settings(&name);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.value.tab_width, 8);
        assert_eq!(loaded.value.font_size, Settings::default().font_size);
    }
}

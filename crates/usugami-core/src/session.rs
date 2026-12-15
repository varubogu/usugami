//! What a profile had open when it was last closed.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// Files open in tabs, in tab order. Untitled tabs are not restored.
    pub open_files: Vec<PathBuf>,
    /// Index into `open_files` of the active tab.
    pub active: usize,
    /// Folder shown in the explorer.
    pub explorer_root: Option<PathBuf>,
    /// Inner window size in points.
    pub window_size: Option<[f32; 2]>,
    /// Recently opened files, most recent first.
    pub recent_files: Vec<PathBuf>,
}

impl Session {
    pub const MAX_RECENT: usize = 20;

    /// Moves `path` to the front of the recent-files list.
    pub fn touch_recent(&mut self, path: PathBuf) {
        self.recent_files.retain(|p| p != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(Self::MAX_RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_files_are_deduplicated_and_capped() {
        let mut s = Session::default();
        for i in 0..25 {
            s.touch_recent(PathBuf::from(format!("f{i}")));
        }
        s.touch_recent(PathBuf::from("f10"));
        assert_eq!(s.recent_files.len(), Session::MAX_RECENT);
        assert_eq!(s.recent_files[0], PathBuf::from("f10"));
        assert_eq!(s.recent_files.iter().filter(|p| p.as_path() == std::path::Path::new("f10")).count(), 1);
    }
}

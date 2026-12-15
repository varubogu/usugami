//! VS Code-like folder tree.
//!
//! Directories are read lazily when first expanded and cached until
//! refreshed. The visible tree is flattened into rows and drawn with
//! `ScrollArea::show_rows`, so only on-screen rows cost anything even for
//! folders with many thousands of entries.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, RichText, ScrollArea, Sense, Ui};

/// Entries shown per directory at most (the rest are summarised).
const MAX_ENTRIES: usize = 10_000;
const INDENT: f32 = 14.0;

#[derive(Debug, Clone)]
struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    hidden: bool,
}

#[derive(Debug, Clone)]
struct Listing {
    entries: Vec<Entry>,
    truncated: usize,
    error: Option<String>,
}

/// What the user asked the explorer to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplorerAction {
    OpenFile(PathBuf),
    /// Pick a new root folder with a dialog.
    PickFolder,
}

#[derive(Debug, Default)]
pub struct Explorer {
    root: Option<PathBuf>,
    cache: HashMap<PathBuf, Listing>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
}

/// One visible row of the flattened tree.
enum Row<'a> {
    Entry { depth: usize, entry: &'a Entry },
    Note { depth: usize, text: String },
}

impl Explorer {
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn set_root(&mut self, root: Option<PathBuf>) {
        self.root = root;
        self.cache.clear();
        self.expanded.clear();
        if let Some(root) = &self.root {
            self.expanded.insert(root.clone());
        }
    }

    /// Re-reads all directories on the next frame.
    pub fn refresh(&mut self) {
        self.cache.clear();
    }

    /// Highlights the file shown in the active tab.
    pub fn set_selected(&mut self, path: Option<&Path>) {
        self.selected = path.map(Path::to_path_buf);
    }

    fn ensure_loaded(&mut self, dir: &Path) {
        if !self.cache.contains_key(dir) {
            self.cache.insert(dir.to_path_buf(), read_listing(dir));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, show_hidden: bool, accent: Color32) -> Option<ExplorerAction> {
        let mut action = None;

        ui.horizontal(|ui| {
            let title = self.root.as_ref().and_then(|r| r.file_name()).map_or_else(
                || self.root.as_ref().map_or("エクスプローラー".to_owned(), |r| r.display().to_string()),
                |n| n.to_string_lossy().into_owned(),
            );
            ui.label(RichText::new(title).strong())
                .on_hover_text(self.root.as_ref().map(|r| r.display().to_string()).unwrap_or_default());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("📂").on_hover_text("フォルダを開く").clicked() {
                    action = Some(ExplorerAction::PickFolder);
                }
                if self.root.is_some() {
                    if ui.small_button("⟳").on_hover_text("再読み込み").clicked() {
                        self.refresh();
                    }
                    if ui.small_button("⊟").on_hover_text("すべて折りたたむ").clicked() {
                        let root = self.root.clone();
                        self.set_root(root);
                    }
                    if let Some(parent) = self.root.as_ref().and_then(|r| r.parent()).map(Path::to_path_buf)
                        && ui.small_button("⬆").on_hover_text("親フォルダへ").clicked()
                    {
                        self.set_root(Some(parent));
                    }
                }
            });
        });
        ui.separator();

        let Some(root) = self.root.clone() else {
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                ui.label("フォルダが開かれていません");
                if ui.button("フォルダを開く…").clicked() {
                    action = Some(ExplorerAction::PickFolder);
                }
            });
            return action;
        };

        // Load what is needed for the visible tree before borrowing the cache.
        let mut pending = vec![root.clone()];
        while let Some(dir) = pending.pop() {
            self.ensure_loaded(&dir);
            if let Some(listing) = self.cache.get(&dir) {
                pending.extend(
                    listing.entries.iter().filter(|e| e.is_dir && self.expanded.contains(&e.path)).map(|e| e.path.clone()),
                );
            }
        }

        let mut rows = Vec::new();
        flatten(&self.cache, &self.expanded, &root, 0, show_hidden, &mut rows);

        let row_height = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        let mut toggle: Option<PathBuf> = None;
        let mut new_root: Option<PathBuf> = None;
        ScrollArea::both().auto_shrink([false, false]).show_rows(ui, row_height, rows.len(), |ui, range| {
            for row in &rows[range] {
                match row {
                    Row::Note { depth, text } => {
                        ui.horizontal(|ui| {
                            ui.add_space(*depth as f32 * INDENT + 16.0);
                            ui.label(RichText::new(text).weak().italics());
                        });
                    }
                    Row::Entry { depth, entry } => {
                        let expanded = self.expanded.contains(&entry.path);
                        let icon = match (entry.is_dir, expanded) {
                            (true, true) => "▾ 📂",
                            (true, false) => "▸ 📁",
                            (false, _) => "   📄",
                        };
                        let selected = self.selected.as_deref() == Some(entry.path.as_path());
                        let mut text = RichText::new(format!("{icon} {}", entry.name));
                        if entry.hidden {
                            text = text.weak();
                        }
                        if selected {
                            text = text.color(accent).strong();
                        }
                        let response = ui
                            .horizontal(|ui| {
                                ui.add_space(*depth as f32 * INDENT);
                                ui.add(egui::Label::new(text).selectable(false).truncate().sense(Sense::click()))
                            })
                            .inner;
                        let response = response.on_hover_text(entry.path.display().to_string());
                        if response.clicked() {
                            if entry.is_dir {
                                toggle = Some(entry.path.clone());
                            } else {
                                action = Some(ExplorerAction::OpenFile(entry.path.clone()));
                            }
                        }
                        response.context_menu(|ui| {
                            if entry.is_dir {
                                if ui.button("このフォルダをルートにする").clicked() {
                                    new_root = Some(entry.path.clone());
                                }
                            } else if ui.button("開く").clicked() {
                                action = Some(ExplorerAction::OpenFile(entry.path.clone()));
                            }
                            if ui.button("パスをコピー").clicked() {
                                ui.ctx().copy_text(entry.path.display().to_string());
                            }
                        });
                    }
                }
            }
        });

        if let Some(path) = toggle
            && !self.expanded.remove(&path)
        {
            self.expanded.insert(path);
        }
        if new_root.is_some() {
            self.set_root(new_root);
        }
        action
    }
}

fn flatten<'a>(
    cache: &'a HashMap<PathBuf, Listing>,
    expanded: &HashSet<PathBuf>,
    dir: &Path,
    depth: usize,
    show_hidden: bool,
    rows: &mut Vec<Row<'a>>,
) {
    let Some(listing) = cache.get(dir) else { return };
    if let Some(error) = &listing.error {
        rows.push(Row::Note { depth, text: error.clone() });
    }
    for entry in listing.entries.iter().filter(|e| show_hidden || !e.hidden) {
        rows.push(Row::Entry { depth, entry });
        if entry.is_dir && expanded.contains(&entry.path) {
            flatten(cache, expanded, &entry.path, depth + 1, show_hidden, rows);
        }
    }
    if listing.truncated > 0 {
        rows.push(Row::Note { depth, text: format!("…ほか {} 件", listing.truncated) });
    }
}

fn read_listing(dir: &Path) -> Listing {
    let read = match fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) => return Listing { entries: Vec::new(), truncated: 0, error: Some(format!("読み込めません: {e}")) },
    };
    let mut entries: Vec<Entry> = Vec::new();
    let mut total = 0;
    for item in read.flatten() {
        total += 1;
        if entries.len() >= MAX_ENTRIES {
            continue;
        }
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        // Follow symlinks so linked folders can be expanded.
        let is_dir = fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false);
        let hidden = name.starts_with('.') || is_hidden_attr(&item);
        entries.push(Entry { name, path, is_dir, hidden });
    }
    // Folders first, then case-insensitive natural-ish order.
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Listing { truncated: total - entries.len(), entries, error: None }
}

#[cfg(windows)]
fn is_hidden_attr(entry: &fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    entry.metadata().is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

#[cfg(not(windows))]
fn is_hidden_attr(_entry: &fs::DirEntry) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_sorts_folders_first_and_marks_hidden() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("b.txt"), "").unwrap();
        fs::write(dir.path().join("A.txt"), "").unwrap();
        fs::write(dir.path().join(".hidden"), "").unwrap();
        fs::create_dir(dir.path().join("zdir")).unwrap();
        let listing = read_listing(dir.path());
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["zdir", ".hidden", "A.txt", "b.txt"]);
        assert!(listing.entries[1].hidden);
        assert!(listing.entries[0].is_dir);
    }

    #[test]
    fn flatten_respects_expansion_and_hidden_filter() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub").join("inner.txt"), "").unwrap();
        fs::write(dir.path().join(".dot"), "").unwrap();
        let mut explorer = Explorer::default();
        explorer.set_root(Some(dir.path().to_path_buf()));
        explorer.ensure_loaded(dir.path());
        explorer.ensure_loaded(&dir.path().join("sub"));

        let mut rows = Vec::new();
        flatten(&explorer.cache, &explorer.expanded, dir.path(), 0, false, &mut rows);
        assert_eq!(rows.len(), 1, "collapsed sub, hidden file filtered");

        explorer.expanded.insert(dir.path().join("sub"));
        let mut rows = Vec::new();
        flatten(&explorer.cache, &explorer.expanded, dir.path(), 0, true, &mut rows);
        assert_eq!(rows.len(), 3);
    }
}

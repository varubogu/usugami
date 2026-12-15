//! Application state and the main frame.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, Id, Key, KeyboardShortcut, Modifiers, RichText, ThemePreference, ViewportCommand, WindowLevel,
};
use usugami_core::{LineEnding, ProfileName, SearchQuery, Session, Settings, TextEncoding, Theme};

use super::dialogs::{FindState, GotoState, ProfileManager};
use super::editor::{self, EditorState};
use super::explorer::{Explorer, ExplorerAction};
use super::tabs::{self, TabBarAction, TabLabel};
use crate::infra::file_io::{self, AppDocument, LoadJob, LoadOptions};
use crate::infra::profile_store::ProfileStore;

/// Everything `main` prepares before the window opens.
pub struct Startup {
    pub profile: ProfileName,
    pub store: ProfileStore,
    pub settings: Settings,
    pub session: Session,
    /// Files given on the command line.
    pub files: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

pub(super) enum TabContent {
    Loading(LoadJob),
    Ready(Box<AppDocument>),
    Failed(String),
}

pub(super) struct Tab {
    pub id: u64,
    pub path: Option<PathBuf>,
    pub untitled_number: usize,
    pub content: TabContent,
    pub editor: EditorState,
    /// Encoding/line-ending changed without content changes.
    pub meta_dirty: bool,
}

impl Tab {
    pub fn title(&self) -> String {
        match &self.path {
            Some(p) => p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()),
            None => format!("無題 {}", self.untitled_number),
        }
    }

    pub fn doc(&self) -> Option<&AppDocument> {
        match &self.content {
            TabContent::Ready(doc) => Some(doc),
            _ => None,
        }
    }

    pub fn doc_mut(&mut self) -> Option<&mut AppDocument> {
        match &mut self.content {
            TabContent::Ready(doc) => Some(doc),
            _ => None,
        }
    }

    pub fn is_modified(&self) -> bool {
        self.meta_dirty || self.doc().is_some_and(|d| d.is_modified())
    }

    /// An untitled, empty, unmodified tab that can be replaced by an opened file.
    fn is_blank(&self) -> bool {
        self.path.is_none() && self.doc().is_some_and(|d| d.is_empty() && !d.is_modified())
    }

    pub fn editor_id(&self) -> Id {
        Id::unique(("usugami-editor", self.id))
    }
}

/// Actions that need the user's confirmation because of unsaved changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Pending {
    CloseTab(u64),
    CloseWindow,
    Reopen { tab: u64, encoding: TextEncoding },
}

pub(super) struct Notice {
    pub text: String,
    pub error: bool,
    pub since: Instant,
}

/// Viewport properties already sent to the window, to avoid resending.
#[derive(Default)]
struct Applied {
    title: String,
    on_top: Option<bool>,
    theme: Option<Theme>,
}

/// Commands reachable from menus and keyboard shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    NewTab,
    Open,
    OpenFolder,
    Save,
    SaveAs,
    CloseTab,
    NextTab,
    PrevTab,
    Find,
    Replace,
    FindNext,
    FindPrev,
    GotoLine,
    ToggleExplorer,
    ToggleMonospace,
    ToggleOnTop,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Undo,
    Redo,
    SelectAll,
    ToggleReadOnly,
    Quit,
}

/// Global shortcuts. Variants with Shift come first because
/// `consume_shortcut` also matches when extra modifiers are held.
const SHORTCUTS: &[(Command, Modifiers, Key)] = &[
    (Command::SaveAs, Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S),
    (Command::PrevTab, Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Tab),
    (Command::ToggleOnTop, Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::P),
    (Command::ToggleMonospace, Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::M),
    (Command::FindPrev, Modifiers::SHIFT, Key::F3),
    (Command::NewTab, Modifiers::COMMAND, Key::N),
    (Command::Open, Modifiers::COMMAND, Key::O),
    (Command::Save, Modifiers::COMMAND, Key::S),
    (Command::CloseTab, Modifiers::COMMAND, Key::W),
    (Command::NextTab, Modifiers::COMMAND, Key::Tab),
    (Command::Find, Modifiers::COMMAND, Key::F),
    (Command::Replace, Modifiers::COMMAND, Key::H),
    (Command::FindNext, Modifiers::NONE, Key::F3),
    (Command::GotoLine, Modifiers::COMMAND, Key::G),
    (Command::ToggleExplorer, Modifiers::COMMAND, Key::B),
    (Command::ZoomIn, Modifiers::COMMAND, Key::Plus),
    (Command::ZoomIn, Modifiers::COMMAND, Key::Equals),
    (Command::ZoomOut, Modifiers::COMMAND, Key::Minus),
    (Command::ZoomReset, Modifiers::COMMAND, Key::Num0),
];

pub struct UsugamiApp {
    pub(super) profile: ProfileName,
    pub(super) store: ProfileStore,
    pub(super) settings: Settings,
    pub(super) session: Session,
    pub(super) tabs: Vec<Tab>,
    pub(super) active: usize,
    next_tab_id: u64,
    untitled_counter: usize,
    pub(super) explorer: Explorer,
    pub(super) find: FindState,
    pub(super) goto: GotoState,
    pub(super) pending: Option<Pending>,
    pub(super) show_settings: bool,
    pub(super) show_about: bool,
    pub(super) profiles: ProfileManager,
    pub(super) notice: Option<Notice>,
    applied: Applied,
    allow_close: bool,
    reveal_active_tab: bool,
    window_size: Option<[f32; 2]>,
    last_session_signature: Option<SessionSignature>,
    first_frame_done: bool,
}

/// Open files, active file and explorer root, compared to detect changes.
type SessionSignature = (Vec<PathBuf>, Option<PathBuf>, Option<PathBuf>);

impl UsugamiApp {
    pub fn new(cc: &eframe::CreationContext<'_>, startup: Startup) -> Self {
        let ctx = &cc.egui_ctx;
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut warnings = startup.warnings;
        if let Some(w) = crate::infra::fonts::install(ctx, &startup.settings) {
            warnings.push(w);
        }

        let mut app = Self {
            profile: startup.profile,
            store: startup.store,
            settings: startup.settings,
            session: startup.session,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 1,
            untitled_counter: 0,
            explorer: Explorer::default(),
            find: FindState::default(),
            goto: GotoState::default(),
            pending: None,
            show_settings: false,
            show_about: false,
            profiles: ProfileManager::default(),
            notice: None,
            applied: Applied::default(),
            allow_close: false,
            reveal_active_tab: true,
            window_size: None,
            last_session_signature: None,
            first_frame_done: false,
        };

        if app.settings.restore_session {
            app.explorer.set_root(app.session.explorer_root.clone().filter(|p| p.is_dir()));
            let files: Vec<PathBuf> = app.session.open_files.iter().filter(|p| p.is_file()).cloned().collect();
            let active = app.session.active;
            for path in files {
                app.open_path(ctx, path);
            }
            app.active = active.min(app.tabs.len().saturating_sub(1));
        }
        for path in startup.files {
            if path.is_dir() {
                app.explorer.set_root(Some(path));
            } else {
                app.open_path(ctx, path);
            }
        }
        if app.tabs.is_empty() {
            app.new_tab();
        }
        if !warnings.is_empty() {
            app.notify_error(warnings.join(" / "));
        }
        app.focus_active_editor(ctx);
        crate::trace_startup("window and renderer ready");
        app
    }

    // ------------------------------------------------------------- helpers

    pub(super) fn accent(&self) -> Color32 {
        let [r, g, b] = self.settings.accent_color;
        Color32::from_rgb(r, g, b)
    }

    pub(super) fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { text: text.into(), error: false, since: Instant::now() });
    }

    pub(super) fn notify_error(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { text: text.into(), error: true, since: Instant::now() });
    }

    pub(super) fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub(super) fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub(super) fn active_doc_mut(&mut self) -> Option<&mut AppDocument> {
        self.active_tab_mut().and_then(Tab::doc_mut)
    }

    fn tab_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub(super) fn focus_active_editor(&self, ctx: &egui::Context) {
        if let Some(tab) = self.active_tab() {
            ctx.memory_mut(|m| m.request_focus(tab.editor_id()));
        }
    }

    pub(super) fn save_settings(&mut self) {
        if let Err(e) = self.store.save_settings(&self.profile, &self.settings) {
            self.notify_error(format!("設定を保存できませんでした: {e}"));
        }
    }

    /// Saves the session whenever the set of open files changes, so it
    /// survives crashes and forced termination, not only a normal exit.
    fn autosave_session(&mut self, ctx: &egui::Context) {
        let signature = (
            self.tabs.iter().filter_map(|t| t.path.clone()).collect::<Vec<_>>(),
            self.active_tab().and_then(|t| t.path.clone()),
            self.explorer.root().map(Path::to_path_buf),
        );
        if self.last_session_signature.as_ref() != Some(&signature) && !ctx.input(|i| i.pointer.any_down()) {
            self.last_session_signature = Some(signature);
            self.save_session();
        }
    }

    fn save_session(&mut self) {
        let open: Vec<&Tab> = self.tabs.iter().filter(|t| t.path.is_some()).collect();
        let active_id = self.active_tab().map(|t| t.id);
        self.session.active = open.iter().position(|t| Some(t.id) == active_id).unwrap_or(0);
        self.session.open_files = open.iter().filter_map(|t| t.path.clone()).collect();
        self.session.explorer_root = self.explorer.root().map(Path::to_path_buf);
        if self.window_size.is_some() {
            self.session.window_size = self.window_size;
        }
        // Errors cannot be shown any more at this point; nothing else to do.
        let _ = self.store.save_session(&self.profile, &self.session);
    }

    // ---------------------------------------------------------------- tabs

    fn alloc_tab(&mut self, path: Option<PathBuf>, content: TabContent) -> usize {
        let untitled_number = if path.is_none() {
            self.untitled_counter += 1;
            self.untitled_counter
        } else {
            0
        };
        let tab = Tab { id: self.next_tab_id, path, untitled_number, content, editor: EditorState::default(), meta_dirty: false };
        self.next_tab_id += 1;
        // Replace a blank "Untitled" tab instead of piling up empty tabs.
        if tab.path.is_some() && self.active_tab().is_some_and(Tab::is_blank) {
            self.tabs[self.active] = tab;
        } else {
            self.tabs.push(tab);
            self.active = self.tabs.len() - 1;
        }
        self.reveal_active_tab = true;
        self.active
    }

    pub(super) fn new_tab(&mut self) {
        let doc = file_io::new_document(&self.settings);
        self.alloc_tab(None, TabContent::Ready(Box::new(doc)));
    }

    /// Opens `path` in a tab (or activates the tab that already shows it).
    pub(super) fn open_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        let path = std::path::absolute(&path).unwrap_or(path);
        if let Some(i) = self.tabs.iter().position(|t| t.path.as_deref() == Some(path.as_path())) {
            self.active = i;
            self.reveal_active_tab = true;
            self.focus_active_editor(ctx);
            return;
        }
        let job = self.spawn_load(ctx, path.clone(), None);
        self.alloc_tab(Some(path.clone()), TabContent::Loading(job));
        self.session.touch_recent(path);
        self.focus_active_editor(ctx);
    }

    fn spawn_load(&self, ctx: &egui::Context, path: PathBuf, encoding: Option<TextEncoding>) -> LoadJob {
        let options = LoadOptions { encoding, ..LoadOptions::from_settings(&self.settings) };
        let ctx = ctx.clone();
        LoadJob::spawn(path, options, move || ctx.request_repaint())
    }

    /// Moves finished background loads into their tabs.
    fn poll_loads(&mut self, ctx: &egui::Context) {
        let mut messages = Vec::new();
        for tab in &mut self.tabs {
            let TabContent::Loading(job) = &tab.content else { continue };
            let Some(result) = job.poll() else { continue };
            crate::trace_startup(&format!("loaded {} ({:.0} ms after open)", tab.title(), job.elapsed().as_secs_f64() * 1000.0));
            tab.content = match result {
                Ok(loaded) => {
                    let lossy = loaded.lossy;
                    let doc = loaded.into_document(&self.settings);
                    if doc.read_only {
                        messages.push((
                            false,
                            format!("{} は大きいため読み取り専用で開きました（ステータスバーで解除できます）", tab.title()),
                        ));
                    }
                    if lossy {
                        messages.push((
                            true,
                            format!("{}: 文字コード {} で解釈できない文字を置き換えました", tab.title(), doc.encoding.label()),
                        ));
                    }
                    TabContent::Ready(Box::new(doc))
                }
                Err(e) => TabContent::Failed(e.to_string()),
            };
            ctx.request_repaint();
        }
        for (error, text) in messages {
            if error { self.notify_error(text) } else { self.notify(text) }
        }
    }

    /// Closes a tab, asking first if it has unsaved changes.
    pub(super) fn request_close_tab(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else { return };
        if tab.is_modified() {
            self.active = index;
            self.pending = Some(Pending::CloseTab(tab.id));
        } else {
            self.close_tab_now(index);
        }
    }

    pub(super) fn close_tab_now(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        } else if index < self.active {
            self.active -= 1;
        }
    }

    pub(super) fn close_tab_by_id(&mut self, id: u64) {
        if let Some(i) = self.tab_index(id) {
            self.close_tab_now(i);
        }
    }

    /// Reloads a tab from disk with a forced encoding.
    pub(super) fn reopen_with_encoding(&mut self, ctx: &egui::Context, id: u64, encoding: TextEncoding) {
        let Some(i) = self.tab_index(id) else { return };
        let Some(path) = self.tabs[i].path.clone() else { return };
        let job = self.spawn_load(ctx, path, Some(encoding));
        let tab = &mut self.tabs[i];
        tab.content = TabContent::Loading(job);
        tab.editor = EditorState::default();
        tab.meta_dirty = false;
    }

    // --------------------------------------------------------------- saving

    /// Saves the tab; returns `true` on success.
    pub(super) fn save_tab(&mut self, index: usize, save_as: bool) -> bool {
        let Some(tab) = self.tabs.get(index) else { return false };
        if tab.doc().is_none() {
            return false;
        }
        let path = match (&tab.path, save_as) {
            (Some(path), false) => path.clone(),
            (existing, _) => {
                let mut dialog = rfd::FileDialog::new().set_file_name(tab.title());
                if let Some(dir) = existing.as_ref().and_then(|p| p.parent()).or(self.explorer.root()) {
                    dialog = dialog.set_directory(dir);
                }
                match dialog.save_file() {
                    Some(path) => path,
                    None => return false,
                }
            }
        };
        let tab = &mut self.tabs[index];
        let Some(doc) = tab.doc_mut() else { return false };
        match file_io::save_document(doc, &path) {
            Ok(report) => {
                tab.meta_dirty = false;
                tab.path = Some(path.clone());
                let title = tab.title();
                self.session.touch_recent(path);
                if report.unmappable_chars {
                    self.notify_error(format!(
                        "{title} を保存しました（文字コードで表現できない文字は &#...; に置き換えられました）"
                    ));
                } else {
                    self.notify(format!("{title} を保存しました"));
                }
                true
            }
            Err(e) => {
                self.notify_error(format!("保存に失敗しました: {e}"));
                false
            }
        }
    }

    // -------------------------------------------------------------- commands

    pub(super) fn run(&mut self, ctx: &egui::Context, command: Command) {
        match command {
            Command::NewTab => {
                self.new_tab();
                self.focus_active_editor(ctx);
            }
            Command::Open => {
                let mut dialog = rfd::FileDialog::new();
                if let Some(dir) = self.explorer.root() {
                    dialog = dialog.set_directory(dir);
                }
                for path in dialog.pick_files().unwrap_or_default() {
                    self.open_path(ctx, path);
                }
            }
            Command::OpenFolder => {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.explorer.set_root(Some(dir));
                    self.settings.explorer_visible = true;
                }
            }
            Command::Save => {
                self.save_tab(self.active, false);
            }
            Command::SaveAs => {
                self.save_tab(self.active, true);
            }
            Command::CloseTab => self.request_close_tab(self.active),
            Command::NextTab | Command::PrevTab if !self.tabs.is_empty() => {
                let n = self.tabs.len();
                self.active = if command == Command::NextTab { (self.active + 1) % n } else { (self.active + n - 1) % n };
                self.reveal_active_tab = true;
                self.focus_active_editor(ctx);
            }
            Command::NextTab | Command::PrevTab => {}
            Command::Find | Command::Replace => {
                self.find.open = true;
                self.find.replace = command == Command::Replace;
                self.find.focus_query = true;
                if let Some(selected) = self.active_tab().and_then(Tab::doc).map(|d| d.selected_text())
                    && !selected.is_empty()
                    && !selected.contains('\n')
                {
                    self.find.query = selected;
                }
            }
            Command::FindNext => self.find_in_active(true),
            Command::FindPrev => self.find_in_active(false),
            Command::GotoLine => {
                self.goto.open = true;
                self.goto.focus = true;
            }
            Command::ToggleExplorer => {
                self.settings.explorer_visible = !self.settings.explorer_visible;
                self.save_settings();
            }
            Command::ToggleMonospace => {
                self.settings.monospace = !self.settings.monospace;
                self.after_font_change();
            }
            Command::ToggleOnTop => {
                self.settings.always_on_top = !self.settings.always_on_top;
                self.save_settings();
            }
            Command::ZoomIn => self.zoom(1.0),
            Command::ZoomOut => self.zoom(-1.0),
            Command::ZoomReset => self.zoom(0.0),
            Command::Undo => {
                if let Some(doc) = self.active_doc_mut() {
                    doc.undo();
                }
            }
            Command::Redo => {
                if let Some(doc) = self.active_doc_mut() {
                    doc.redo();
                }
            }
            Command::SelectAll => {
                if let Some(doc) = self.active_doc_mut() {
                    doc.select_all();
                }
            }
            Command::ToggleReadOnly => {
                if let Some(doc) = self.active_doc_mut() {
                    doc.read_only = !doc.read_only;
                }
            }
            Command::Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
        }
    }

    fn zoom(&mut self, step: f32) {
        self.settings.font_size =
            if step == 0.0 { Settings::default().font_size } else { (self.settings.font_size + step).clamp(6.0, 72.0) };
        self.after_font_change();
    }

    pub(super) fn after_font_change(&mut self) {
        for tab in &mut self.tabs {
            tab.editor.reset_metrics();
        }
        self.save_settings();
    }

    pub(super) fn search_query(&self) -> SearchQuery {
        SearchQuery::new(self.find.query.clone(), self.find.case_sensitive)
    }

    pub(super) fn find_in_active(&mut self, forward: bool) {
        if self.find.query.is_empty() {
            self.find.open = true;
            self.find.focus_query = true;
            return;
        }
        let query = self.search_query();
        let Some(tab) = self.active_tab_mut() else { return };
        let Some(doc) = tab.doc_mut() else { return };
        let found = doc.find(&query, forward);
        tab.editor.center_caret();
        self.find.status = (!found).then(|| "見つかりません".to_owned());
    }

    pub(super) fn set_line_ending(&mut self, ending: LineEnding) {
        let Some(tab) = self.active_tab_mut() else { return };
        let Some(doc) = tab.doc_mut() else { return };
        if doc.read_only {
            return;
        }
        let converted = doc.convert_line_endings(ending);
        self.notify(format!("改行コードを {} に変換しました（{converted} 箇所）", ending.label()));
    }

    pub(super) fn set_save_encoding(&mut self, encoding: TextEncoding) {
        let Some(tab) = self.active_tab_mut() else { return };
        let Some(doc) = tab.doc_mut() else { return };
        if doc.encoding != encoding {
            doc.encoding = encoding;
            tab.meta_dirty = true;
        }
    }

    // ------------------------------------------------------------ per frame

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Modal dialogs own the keyboard.
        if self.pending.is_some() {
            return;
        }
        for &(command, modifiers, key) in SHORTCUTS {
            let shortcut = KeyboardShortcut::new(modifiers, key);
            if ctx.input_mut(|i| i.consume_shortcut(&shortcut)) {
                self.run(ctx, command);
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for path in dropped.into_iter().filter(|p| !p.as_os_str().is_empty()) {
            if path.is_dir() {
                self.explorer.set_root(Some(path));
                self.settings.explorer_visible = true;
            } else {
                self.open_path(ctx, path);
            }
        }
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) || self.allow_close {
            return;
        }
        if self.tabs.iter().any(Tab::is_modified) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.pending = Some(Pending::CloseWindow);
        }
    }

    /// Called once the user confirmed closing the window.
    pub(super) fn close_window(&mut self, ctx: &egui::Context) {
        self.allow_close = true;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn apply_viewport_state(&mut self, ctx: &egui::Context) {
        let mut title = match self.active_tab() {
            Some(tab) => format!("{}{} - usugami", if tab.is_modified() { "● " } else { "" }, tab.title()),
            None => "usugami".to_owned(),
        };
        if !self.profile.is_default() {
            title.push_str(&format!(" [{}]", self.profile));
        }
        if title != self.applied.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.applied.title = title;
        }
        if self.applied.on_top != Some(self.settings.always_on_top) {
            let level = if self.settings.always_on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal };
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
            self.applied.on_top = Some(self.settings.always_on_top);
        }
        if self.applied.theme != Some(self.settings.theme) {
            ctx.set_theme(match self.settings.theme {
                Theme::System => ThemePreference::System,
                Theme::Light => ThemePreference::Light,
                Theme::Dark => ThemePreference::Dark,
            });
            self.applied.theme = Some(self.settings.theme);
        }
        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            self.window_size = Some([rect.width(), rect.height()]);
        }
    }

    // -------------------------------------------------------------- panels

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let accent = self.accent();
        let mut toggle_read_only = false;
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(4.0, ui.available_height()), egui::Sense::hover());
            ui.painter().rect_filled(rect, 0.0, accent);
            ui.label(RichText::new(self.profile.as_str()).color(accent).strong()).on_hover_text("現在のプロファイル");
            ui.separator();

            if let Some(notice) = &self.notice {
                if notice.since.elapsed() < Duration::from_secs(6) {
                    let color = if notice.error { ui.visuals().error_fg_color } else { ui.visuals().text_color() };
                    ui.label(RichText::new(&notice.text).color(color));
                    ui.ctx().request_repaint_after(Duration::from_secs(1));
                } else {
                    self.notice = None;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let Some(tab) = self.tabs.get(self.active) else { return };
                match &tab.content {
                    TabContent::Ready(doc) => {
                        if ui
                            .selectable_label(doc.read_only, if doc.read_only { "🔒 読み取り専用" } else { "🔓 編集可" })
                            .on_hover_text("クリックで切り替え")
                            .clicked()
                        {
                            toggle_read_only = true;
                        }
                        ui.separator();
                        ui.label(doc.line_ending.label());
                        ui.separator();
                        ui.label(doc.encoding.label());
                        ui.separator();
                        if doc.text().original().is_mapped() {
                            ui.label("mmap").on_hover_text("メモリマップで開いています（必要な部分だけ読み込み）");
                            ui.separator();
                        }
                        ui.label(format_size(doc.len() as u64));
                        ui.separator();
                        let sel = doc.selection().range();
                        if !sel.is_empty() {
                            ui.label(format!("{} バイト選択", sel.len()));
                            ui.separator();
                        }
                        let (line, col) = doc.caret_line_col(self.settings.tab_width);
                        ui.label(format!("{} 行 {} 桁 / {} 行", line + 1, col + 1, doc.line_count()));
                    }
                    TabContent::Loading(job) => {
                        ui.label(format!("読み込み中 {}", format_size(job.total_bytes())));
                    }
                    TabContent::Failed(_) => {}
                }
            });
        });
        if toggle_read_only {
            self.run(ui.ctx(), Command::ToggleReadOnly);
        }
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        let accent = self.accent();
        let ctx = ui.ctx().clone();
        let Some(tab) = self.tabs.get_mut(self.active) else {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() / 3.0);
                ui.label("タブがありません");
                if ui.button("新しいタブ (Ctrl+N)").clicked() {
                    self.run(&ctx, Command::NewTab);
                }
                if ui.button("ファイルを開く (Ctrl+O)").clicked() {
                    self.run(&ctx, Command::Open);
                }
            });
            return;
        };
        let editor_id = tab.editor_id();
        match &mut tab.content {
            TabContent::Ready(doc) => {
                editor::show(ui, editor_id, doc.as_mut(), &mut tab.editor, &self.settings, accent);
            }
            TabContent::Loading(job) => {
                let progress = job.progress();
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 3.0);
                    ui.label(format!("{} を読み込み中…", tab.path.as_ref().map(|p| p.display().to_string()).unwrap_or_default()));
                    ui.add(egui::ProgressBar::new(progress).show_percentage().desired_width(320.0));
                    ui.label(RichText::new("行インデックスを作成しています。完了するとすぐ編集できます。").weak());
                });
            }
            TabContent::Failed(message) => {
                let message = message.clone();
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 3.0);
                    ui.label(RichText::new("ファイルを開けませんでした").color(ui.visuals().error_fg_color).strong());
                    ui.label(message);
                });
            }
        }
    }
}

impl eframe::App for UsugamiApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.first_frame_done {
            self.first_frame_done = true;
            crate::trace_startup("first frame");
        }
        self.poll_loads(&ctx);
        self.handle_close_request(&ctx);
        self.handle_dropped_files(&ctx);
        self.handle_shortcuts(&ctx);

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));

        let tab_labels: Vec<(String, String, bool, bool)> = self
            .tabs
            .iter()
            .map(|t| {
                let tooltip = t.path.as_ref().map_or_else(|| t.title(), |p| p.display().to_string());
                (t.title(), tooltip, t.is_modified(), matches!(t.content, TabContent::Loading(_)))
            })
            .collect();
        let accent = self.accent();
        let active = self.active;
        let reveal = std::mem::take(&mut self.reveal_active_tab);
        let action = egui::Panel::top("tabs")
            .show(ui, |ui| {
                let labels = tab_labels.iter().map(|(title, tooltip, modified, loading)| TabLabel {
                    title,
                    tooltip,
                    modified: *modified,
                    loading: *loading,
                });
                tabs::show(ui, labels, active, reveal, accent)
            })
            .inner;
        match action {
            Some(TabBarAction::Activate(i)) => {
                self.active = i;
                self.focus_active_editor(&ctx);
            }
            Some(TabBarAction::Close(i)) => self.request_close_tab(i),
            Some(TabBarAction::New) => self.run(&ctx, Command::NewTab),
            None => {}
        }

        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));

        if self.find.open {
            egui::Panel::top("find").show(ui, |ui| self.find_bar(ui));
        }

        if self.settings.explorer_visible {
            let selected = self.active_tab().and_then(|t| t.path.clone());
            self.explorer.set_selected(selected.as_deref());
            let response = egui::Panel::left("explorer")
                .resizable(true)
                .default_size(self.settings.explorer_width)
                .min_size(120.0)
                .show(ui, |ui| self.explorer.show(ui, self.settings.show_hidden_files, accent));
            let width = response.response.rect.width();
            if (width - self.settings.explorer_width).abs() > 1.0 && !ctx.input(|i| i.pointer.any_down()) {
                self.settings.explorer_width = width;
                self.save_settings();
            }
            match response.inner {
                Some(ExplorerAction::OpenFile(path)) => self.open_path(&ctx, path),
                Some(ExplorerAction::PickFolder) => self.run(&ctx, Command::OpenFolder),
                None => {}
            }
        }

        egui::CentralPanel::no_frame().show(ui, |ui| self.central(ui));

        self.dialogs(&ctx);
        self.apply_viewport_state(&ctx);
        self.autosave_session(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_session();
    }
}

pub(super) fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(3 * 1024 * 1024 * 1024), "3.0 GB");
    }
}

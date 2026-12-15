//! Menu bar, find bar and dialog windows.

use eframe::egui::{self, Align2, Key, RichText, TextEdit};
use usugami_core::{LineEnding, ProfileName, Settings, TextEncoding, Theme};

use super::app::{Command, Pending, Tab, UsugamiApp};
use crate::infra::platform;

#[derive(Debug, Default)]
pub struct FindState {
    pub open: bool,
    pub replace: bool,
    pub query: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub focus_query: bool,
    pub status: Option<String>,
}

#[derive(Debug, Default)]
pub struct GotoState {
    pub open: bool,
    pub focus: bool,
    pub input: String,
}

#[derive(Debug, Default)]
pub struct ProfileManager {
    pub open: bool,
    pub new_name: String,
    pub copy_current: bool,
    pub launch_after_create: bool,
    pub list: Vec<ProfileName>,
    pub confirm_delete: Option<ProfileName>,
    pub message: Option<(bool, String)>,
}

/// Shows a menu entry with its shortcut and runs `command` when clicked.
fn item(ui: &mut egui::Ui, label: &str, shortcut: &str, clicked: &mut Option<Command>, command: Command) {
    if ui.add(egui::Button::new(label).shortcut_text(shortcut)).clicked() {
        *clicked = Some(command);
    }
}

impl UsugamiApp {
    pub(super) fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let mut command = None;
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("ファイル", |ui| {
                item(ui, "新規", "Ctrl+N", &mut command, Command::NewTab);
                item(ui, "開く…", "Ctrl+O", &mut command, Command::Open);
                item(ui, "フォルダを開く…", "", &mut command, Command::OpenFolder);
                ui.menu_button("最近使ったファイル", |ui| {
                    if self.session.recent_files.is_empty() {
                        ui.label(RichText::new("（なし）").weak());
                    }
                    let mut open = None;
                    for path in &self.session.recent_files {
                        if ui.button(path.display().to_string()).clicked() {
                            open = Some(path.clone());
                        }
                    }
                    if let Some(path) = open {
                        self.open_path(&ctx, path);
                    }
                });
                ui.separator();
                item(ui, "上書き保存", "Ctrl+S", &mut command, Command::Save);
                item(ui, "名前を付けて保存…", "Ctrl+Shift+S", &mut command, Command::SaveAs);
                let reopenable = self.active_tab().and_then(|t| t.path.as_ref()).is_some();
                ui.add_enabled_ui(reopenable, |ui| {
                    ui.menu_button("文字コードを指定して開き直す", |ui| {
                        for encoding in TextEncoding::ALL {
                            if ui.button(encoding.label()).clicked()
                                && let Some(tab) = self.active_tab()
                            {
                                let (id, modified) = (tab.id, tab.is_modified());
                                if modified {
                                    self.pending = Some(Pending::Reopen { tab: id, encoding });
                                } else {
                                    self.reopen_with_encoding(&ctx, id, encoding);
                                }
                            }
                        }
                    });
                });
                ui.separator();
                item(ui, "タブを閉じる", "Ctrl+W", &mut command, Command::CloseTab);
                item(ui, "終了", "", &mut command, Command::Quit);
            });

            ui.menu_button("編集", |ui| {
                item(ui, "元に戻す", "Ctrl+Z", &mut command, Command::Undo);
                item(ui, "やり直し", "Ctrl+Y", &mut command, Command::Redo);
                ui.separator();
                if ui.add(egui::Button::new("切り取り").shortcut_text("Ctrl+X")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestCut);
                    self.focus_active_editor(&ctx);
                }
                if ui.add(egui::Button::new("コピー").shortcut_text("Ctrl+C")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestCopy);
                    self.focus_active_editor(&ctx);
                }
                if ui.add(egui::Button::new("貼り付け").shortcut_text("Ctrl+V")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                    self.focus_active_editor(&ctx);
                }
                item(ui, "すべて選択", "Ctrl+A", &mut command, Command::SelectAll);
                ui.separator();
                item(ui, "検索…", "Ctrl+F", &mut command, Command::Find);
                item(ui, "置換…", "Ctrl+H", &mut command, Command::Replace);
                item(ui, "次を検索", "F3", &mut command, Command::FindNext);
                item(ui, "前を検索", "Shift+F3", &mut command, Command::FindPrev);
                item(ui, "指定行へ移動…", "Ctrl+G", &mut command, Command::GotoLine);
                ui.separator();
                let read_only = self.active_tab().and_then(Tab::doc).is_some_and(|d| d.read_only);
                if ui.add(egui::Button::new("読み取り専用").selected(read_only)).clicked() {
                    command = Some(Command::ToggleReadOnly);
                }
            });

            ui.menu_button("表示", |ui| {
                if ui
                    .add(egui::Button::new("エクスプローラー").selected(self.settings.explorer_visible).shortcut_text("Ctrl+B"))
                    .clicked()
                {
                    command = Some(Command::ToggleExplorer);
                }
                if ui
                    .add(egui::Button::new("等幅フォント").selected(self.settings.monospace).shortcut_text("Ctrl+Shift+M"))
                    .clicked()
                {
                    command = Some(Command::ToggleMonospace);
                }
                if ui
                    .add(egui::Button::new("最前面に表示").selected(self.settings.always_on_top).shortcut_text("Ctrl+Shift+P"))
                    .clicked()
                {
                    command = Some(Command::ToggleOnTop);
                }
                if ui.add(egui::Button::new("行番号").selected(self.settings.show_line_numbers)).clicked() {
                    self.settings.show_line_numbers = !self.settings.show_line_numbers;
                    self.save_settings();
                }
                ui.separator();
                item(ui, "文字を大きく", "Ctrl++", &mut command, Command::ZoomIn);
                item(ui, "文字を小さく", "Ctrl+-", &mut command, Command::ZoomOut);
                item(ui, "標準の大きさ", "Ctrl+0", &mut command, Command::ZoomReset);
                ui.separator();
                ui.menu_button("テーマ", |ui| {
                    for (theme, label) in [(Theme::System, "OS に合わせる"), (Theme::Light, "ライト"), (Theme::Dark, "ダーク")]
                    {
                        if ui.radio(self.settings.theme == theme, label).clicked() {
                            self.settings.theme = theme;
                            self.save_settings();
                        }
                    }
                });
            });

            ui.menu_button("文書", |ui| {
                let doc = self.active_tab().and_then(Tab::doc);
                let (current_encoding, current_ending) = doc.map_or((None, None), |d| (Some(d.encoding), Some(d.line_ending)));
                ui.add_enabled_ui(doc.is_some(), |ui| {
                    ui.menu_button("保存時の文字コード", |ui| {
                        for encoding in TextEncoding::ALL {
                            if ui.radio(current_encoding == Some(encoding), encoding.label()).clicked() {
                                self.set_save_encoding(encoding);
                            }
                        }
                    });
                    ui.menu_button("改行コードを変換", |ui| {
                        for ending in [LineEnding::CrLf, LineEnding::Lf] {
                            if ui.radio(current_ending == Some(ending), ending.label()).clicked() {
                                self.set_line_ending(ending);
                            }
                        }
                    });
                });
            });

            ui.menu_button("プロファイル", |ui| {
                ui.label(RichText::new(format!("現在: {}", self.profile)).strong());
                ui.separator();
                ui.menu_button("別のプロファイルを起動", |ui| {
                    let mut launch = None;
                    for name in self.store.list() {
                        if name != self.profile && ui.button(name.as_str()).clicked() {
                            launch = Some(name);
                        }
                    }
                    if let Some(name) = launch {
                        self.launch_profile(&name);
                    }
                });
                if ui.button("プロファイル管理…").clicked() {
                    self.profiles.open = true;
                    self.profiles.list = self.store.list();
                }
                if ui.button("設定…").clicked() {
                    self.show_settings = true;
                }
            });

            ui.menu_button("ヘルプ", |ui| {
                if ui.button("usugami について").clicked() {
                    self.show_about = true;
                }
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let pin = egui::Button::new(if self.settings.always_on_top { "📌 最前面" } else { "📌" })
                    .selected(self.settings.always_on_top);
                if ui.add(pin).on_hover_text("最前面に表示 (Ctrl+Shift+P)").clicked() {
                    command = Some(Command::ToggleOnTop);
                }
            });
        });
        if let Some(command) = command {
            self.run(&ctx, command);
        }
    }

    pub(super) fn find_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut action: Option<&str> = None;
        ui.horizontal(|ui| {
            ui.label("検索");
            let query_id = egui::Id::unique("find-query");
            let query = ui.add(TextEdit::singleline(&mut self.find.query).id(query_id).desired_width(220.0));
            if std::mem::take(&mut self.find.focus_query) {
                query.request_focus();
                // Select the whole query so typing replaces it.
                let mut state = egui::text_edit::TextEditState::load(ui.ctx(), query_id).unwrap_or_default();
                state.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(&self.find.query)));
                state.store(ui.ctx(), query_id);
            }
            if query.changed() {
                self.find.status = None;
            }
            if query.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                action = Some("close");
            } else if query.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                action = Some(if ui.input(|i| i.modifiers.shift) { "prev" } else { "next" });
                query.request_focus();
            }
            if ui.button("▲").on_hover_text("前を検索 (Shift+F3)").clicked() {
                action = Some("prev");
            }
            if ui.button("▼").on_hover_text("次を検索 (F3)").clicked() {
                action = Some("next");
            }
            ui.checkbox(&mut self.find.case_sensitive, "大文字/小文字を区別");
            ui.toggle_value(&mut self.find.replace, "置換");
            if let Some(status) = &self.find.status {
                ui.label(RichText::new(status).color(ui.visuals().warn_fg_color));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("×").on_hover_text("閉じる (Esc)").clicked() {
                    action = Some("close");
                }
            });
        });
        if self.find.replace {
            ui.horizontal(|ui| {
                ui.label("置換");
                ui.add(TextEdit::singleline(&mut self.find.replacement).desired_width(220.0));
                if ui.button("置換して次へ").clicked() {
                    action = Some("replace");
                }
                if ui.button("すべて置換").clicked() {
                    action = Some("replace_all");
                }
            });
        }
        let editing_find = ctx.memory(|m| m.focused()).is_some_and(|id| id == egui::Id::unique("find-query"));
        if editing_find && ui.input(|i| i.key_pressed(Key::Escape)) {
            action = Some("close");
        }

        match action {
            Some("next") => self.find_in_active(true),
            Some("prev") => self.find_in_active(false),
            Some("replace") => {
                let query = self.search_query();
                let replacement = self.find.replacement.clone();
                if let Some(tab) = self.active_tab_mut()
                    && let Some(doc) = tab.doc_mut()
                {
                    let found = doc.replace_next(&query, &replacement);
                    tab.editor.center_caret();
                    self.find.status = (!found).then(|| "見つかりません".to_owned());
                }
            }
            Some("replace_all") => {
                let query = self.search_query();
                let replacement = self.find.replacement.clone();
                if let Some(tab) = self.active_tab_mut()
                    && let Some(doc) = tab.doc_mut()
                {
                    let count = doc.replace_all(&query, &replacement);
                    tab.editor.reveal_caret();
                    self.find.status = Some(format!("{count} 件置換しました"));
                }
            }
            Some("close") => {
                self.find.open = false;
                self.focus_active_editor(&ctx);
            }
            _ => {}
        }
    }

    pub(super) fn dialogs(&mut self, ctx: &egui::Context) {
        self.confirm_dialog(ctx);
        self.goto_dialog(ctx);
        self.settings_window(ctx);
        self.profile_window(ctx);
        if self.show_about {
            let mut open = true;
            egui::Window::new("usugami について").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.heading(format!("usugami {}", env!("CARGO_PKG_VERSION")));
                ui.label("軽量・高速なテキストエディタ");
                ui.label(format!("データフォルダ: {}", self.store.dirs().root().display()));
                if self.store.dirs().is_portable() {
                    ui.label("ポータブルモードで動作中");
                }
            });
            self.show_about = open;
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending.clone() else { return };
        let (message, tab_index) = match &pending {
            Pending::CloseTab(id) | Pending::Reopen { tab: id, .. } => {
                let Some(i) = self.tabs.iter().position(|t| t.id == *id) else {
                    self.pending = None;
                    return;
                };
                (format!("「{}」への変更を保存しますか？", self.tabs[i].title()), Some(i))
            }
            Pending::CloseWindow => {
                let names: Vec<String> = self.tabs.iter().filter(|t| t.is_modified()).map(Tab::title).collect();
                (format!("保存されていない変更があります:\n{}", names.join("\n")), None)
            }
        };
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.label(message);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let save_label = if matches!(pending, Pending::CloseWindow) { "すべて保存" } else { "保存" };
                if ui.button(save_label).clicked() {
                    choice = Some("save");
                }
                if ui.button("保存しない").clicked() {
                    choice = Some("discard");
                }
                if ui.button("キャンセル").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    choice = Some("cancel");
                }
            });
        });
        let Some(choice) = choice else { return };
        self.pending = None;
        if choice == "cancel" {
            return;
        }
        if choice == "save" {
            let indices: Vec<usize> = match tab_index {
                Some(i) => vec![i],
                None => (0..self.tabs.len()).filter(|&i| self.tabs[i].is_modified()).collect(),
            };
            for i in indices {
                if !self.save_tab(i, false) {
                    return; // save failed or was cancelled: keep everything open
                }
            }
        }
        match pending {
            Pending::CloseTab(id) => self.close_tab_by_id(id),
            Pending::CloseWindow => self.close_window(ctx),
            Pending::Reopen { tab, encoding } => self.reopen_with_encoding(ctx, tab, encoding),
        }
    }

    fn goto_dialog(&mut self, ctx: &egui::Context) {
        if !self.goto.open {
            return;
        }
        let line_count = self.active_tab().and_then(Tab::doc).map_or(1, |d| d.line_count());
        let mut go = false;
        let mut close = false;
        egui::Window::new("指定行へ移動").collapsible(false).resizable(false).anchor(Align2::CENTER_TOP, [0.0, 80.0]).show(
            ctx,
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("行番号 (1〜{line_count})"));
                    let response = ui.add(TextEdit::singleline(&mut self.goto.input).desired_width(120.0));
                    if std::mem::take(&mut self.goto.focus) {
                        response.request_focus();
                    }
                    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        go = true;
                    }
                });
                ui.horizontal(|ui| {
                    go |= ui.button("移動").clicked();
                    close |= ui.button("キャンセル").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
                });
            },
        );
        if go {
            match self.goto.input.trim().replace(',', "").parse::<usize>() {
                Ok(line) if line >= 1 => {
                    if let Some(tab) = self.active_tab_mut()
                        && let Some(doc) = tab.doc_mut()
                    {
                        doc.goto_line(line - 1);
                        tab.editor.center_caret();
                    }
                    close = true;
                }
                _ => self.notify_error("行番号を入力してください"),
            }
        }
        if close {
            self.goto.open = false;
            self.focus_active_editor(ctx);
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let before = self.settings.clone();
        egui::Window::new(format!("設定 — プロファイル「{}」", self.profile)).open(&mut open).default_width(420.0).show(
            ctx,
            |ui| {
                let s = &mut self.settings;
                egui::Grid::new("settings").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    ui.label("文字サイズ");
                    ui.add(egui::Slider::new(&mut s.font_size, 6.0..=72.0).step_by(1.0));
                    ui.end_row();
                    ui.label("等幅表示");
                    ui.checkbox(&mut s.monospace, "");
                    ui.end_row();
                    ui.label("等幅フォントファイル");
                    ui.vertical(|ui| {
                        let mut path = s.font_path.clone().unwrap_or_default();
                        ui.horizontal(|ui| {
                            if ui.add(TextEdit::singleline(&mut path).hint_text("自動").desired_width(220.0)).changed() {
                                s.font_path = (!path.trim().is_empty()).then(|| path.clone());
                            }
                            if ui.button("参照…").clicked()
                                && let Some(file) =
                                    rfd::FileDialog::new().add_filter("フォント", &["ttf", "otf", "ttc"]).pick_file()
                            {
                                s.font_path = Some(file.display().to_string());
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("TTC 内の番号");
                            ui.add(egui::DragValue::new(&mut s.font_index).range(0..=32));
                        });
                        ui.label(RichText::new("フォントの変更は再起動後に反映されます").weak().small());
                    });
                    ui.end_row();
                    ui.label("フォント言語");
                    ui.add(TextEdit::singleline(&mut s.font_locale).desired_width(60.0))
                        .on_hover_text("漢字の字形選択に使う言語 (ja, zh-Hans など)");
                    ui.end_row();
                    ui.label("タブ幅");
                    ui.add(egui::DragValue::new(&mut s.tab_width).range(1..=16));
                    ui.end_row();
                    ui.label("タブの代わりに空白");
                    ui.checkbox(&mut s.insert_spaces, "");
                    ui.end_row();
                    ui.label("自動インデント");
                    ui.checkbox(&mut s.auto_indent, "");
                    ui.end_row();
                    ui.label("行番号");
                    ui.checkbox(&mut s.show_line_numbers, "");
                    ui.end_row();
                    ui.label("カーソル行の強調");
                    ui.checkbox(&mut s.highlight_current_line, "");
                    ui.end_row();
                    ui.label("テーマ");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut s.theme, Theme::System, "OS");
                        ui.radio_value(&mut s.theme, Theme::Light, "ライト");
                        ui.radio_value(&mut s.theme, Theme::Dark, "ダーク");
                    });
                    ui.end_row();
                    ui.label("プロファイルの色");
                    ui.color_edit_button_srgb(&mut s.accent_color);
                    ui.end_row();
                    ui.label("起動時に前回のタブを復元");
                    ui.checkbox(&mut s.restore_session, "");
                    ui.end_row();
                    ui.label("隠しファイルを表示");
                    ui.checkbox(&mut s.show_hidden_files, "");
                    ui.end_row();
                    ui.label("新規文書の改行コード");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut s.default_line_ending, LineEnding::CrLf, "CRLF");
                        ui.radio_value(&mut s.default_line_ending, LineEnding::Lf, "LF");
                    });
                    ui.end_row();
                    ui.label("メモリマップで開くサイズ");
                    ui.add(egui::DragValue::new(&mut s.mmap_threshold_mb).range(1..=1_000_000).suffix(" MB以上"));
                    ui.end_row();
                    ui.label("読み取り専用で開くサイズ");
                    ui.add(egui::DragValue::new(&mut s.read_only_threshold_mb).range(1..=1_000_000).suffix(" MB以上"));
                    ui.end_row();
                });
                ui.add_space(6.0);
                if ui.button("既定値に戻す").clicked() {
                    *s = Settings { explorer_width: s.explorer_width, ..Settings::default() };
                }
            },
        );
        self.show_settings = open;
        if self.settings != before {
            self.settings = std::mem::take(&mut self.settings).sanitized();
            if self.settings.font_size != before.font_size || self.settings.monospace != before.monospace {
                self.after_font_change();
            } else {
                self.save_settings();
            }
        }
    }

    fn launch_profile(&mut self, name: &ProfileName) {
        match platform::launch_profile(name, &self.store.dirs().launch_args()) {
            Ok(()) => self.notify(format!("プロファイル「{name}」を起動しました")),
            Err(e) => self.notify_error(format!("起動できませんでした: {e}")),
        }
    }

    fn profile_window(&mut self, ctx: &egui::Context) {
        if !self.profiles.open {
            return;
        }
        let mut open = true;
        let mut launch = None;
        let mut shortcut = None;
        let mut delete = None;
        let mut create = false;
        egui::Window::new("プロファイル管理").open(&mut open).default_width(420.0).show(ctx, |ui| {
            ui.label("プロファイルごとに設定・タブ・最近使ったファイルが分かれ、タスクバー上も別アプリとして扱われます。");
            ui.add_space(6.0);
            egui::Grid::new("profiles").num_columns(4).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
                for name in &self.profiles.list {
                    let current = *name == self.profile;
                    let label = if current {
                        RichText::new(format!("{name}（実行中）")).strong()
                    } else {
                        RichText::new(name.as_str())
                    };
                    ui.label(label);
                    if ui.add_enabled(!current, egui::Button::new("起動")).clicked() {
                        launch = Some(name.clone());
                    }
                    if ui
                        .button("ショートカット作成")
                        .on_hover_text("デスクトップ（Linux はアプリメニュー）に起動用ショートカットを作ります")
                        .clicked()
                    {
                        shortcut = Some(name.clone());
                    }
                    if ui.add_enabled(!current && !name.is_default(), egui::Button::new("削除")).clicked() {
                        delete = Some(name.clone());
                    }
                    ui.end_row();
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("新しいプロファイル");
                ui.add(TextEdit::singleline(&mut self.profiles.new_name).hint_text("例: 仕事メモ").desired_width(160.0));
                create = ui.button("作成").clicked();
            });
            ui.checkbox(&mut self.profiles.copy_current, "現在のプロファイルの設定をコピーする");
            ui.checkbox(&mut self.profiles.launch_after_create, "作成後に起動する");
            if let Some((error, message)) = &self.profiles.message {
                let color = if *error { ui.visuals().error_fg_color } else { ui.visuals().text_color() };
                ui.label(RichText::new(message).color(color));
            }
        });
        self.profiles.open = open;

        if let Some(name) = launch {
            self.launch_profile(&name);
        }
        if let Some(name) = shortcut {
            self.profiles.message = Some(match platform::create_shortcut(&name, &self.store.dirs().launch_args()) {
                Ok(path) => (false, format!("作成しました: {}", path.display())),
                Err(e) => (true, e.to_string()),
            });
        }
        if let Some(name) = delete {
            self.profiles.confirm_delete = Some(name);
        }
        if create {
            self.create_profile();
        }
        if let Some(name) = self.profiles.confirm_delete.clone() {
            let mut choice = None;
            egui::Modal::new(egui::Id::unique("confirm-delete-profile")).show(ctx, |ui| {
                ui.label(format!(
                    "プロファイル「{name}」を削除しますか？\n設定とセッション情報が削除されます（編集したファイルは消えません）。"
                ));
                ui.horizontal(|ui| {
                    if ui.button("削除").clicked() {
                        choice = Some(true);
                    }
                    if ui.button("キャンセル").clicked() {
                        choice = Some(false);
                    }
                });
            });
            if let Some(confirmed) = choice {
                self.profiles.confirm_delete = None;
                if confirmed {
                    self.profiles.message = Some(match self.store.delete(&name) {
                        Ok(()) => (false, format!("「{name}」を削除しました")),
                        Err(e) => (true, e.to_string()),
                    });
                    self.profiles.list = self.store.list();
                }
            }
        }
    }

    fn create_profile(&mut self) {
        let name = match ProfileName::new(&self.profiles.new_name) {
            Ok(name) => name,
            Err(e) => {
                self.profiles.message = Some((true, e.to_string()));
                return;
            }
        };
        let settings = if self.profiles.copy_current { self.settings.clone() } else { Settings::default() };
        match self.store.create(&name, &settings) {
            Ok(()) => {
                self.profiles.message = Some((false, format!("「{name}」を作成しました")));
                self.profiles.new_name.clear();
                self.profiles.list = self.store.list();
                if self.profiles.launch_after_create {
                    self.launch_profile(&name);
                }
            }
            Err(e) => self.profiles.message = Some((true, e.to_string())),
        }
    }
}

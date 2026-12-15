//! Tab bar.

use eframe::egui::{self, Color32, RichText, ScrollArea, Sense, Stroke, Ui, vec2};

/// What a tab looks like in the bar.
pub struct TabLabel<'a> {
    pub title: &'a str,
    pub tooltip: &'a str,
    pub modified: bool,
    pub loading: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabBarAction {
    Activate(usize),
    Close(usize),
    New,
}

/// Draws the tabs; returns at most one action per frame.
pub fn show<'a>(
    ui: &mut Ui,
    labels: impl Iterator<Item = TabLabel<'a>>,
    active: usize,
    reveal_active: bool,
    accent: Color32,
) -> Option<TabBarAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ScrollArea::horizontal().auto_shrink([false, true]).max_width(ui.available_width() - 28.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, label) in labels.enumerate() {
                    let is_active = i == active;
                    let marker = if label.loading {
                        "⏳ "
                    } else if label.modified {
                        "● "
                    } else {
                        ""
                    };
                    let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 4)).fill(if is_active {
                        ui.visuals().extreme_bg_color
                    } else {
                        ui.visuals().faint_bg_color
                    });
                    let inner = frame.show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let mut text = RichText::new(format!("{marker}{}", label.title));
                            if is_active {
                                text = text.strong();
                            }
                            let title = ui.add(egui::Label::new(text).selectable(false).sense(Sense::click()));
                            let close = ui.add(egui::Button::new("×").small().frame(false)).on_hover_text("閉じる (Ctrl+W)");
                            (title, close)
                        })
                        .inner
                    });
                    let (title, close) = inner.inner;
                    let tab_rect = inner.response.rect;
                    if is_active {
                        ui.painter().line_segment(
                            [tab_rect.left_bottom() - vec2(0.0, 1.0), tab_rect.right_bottom() - vec2(0.0, 1.0)],
                            Stroke::new(2.0, accent),
                        );
                    }
                    let tab_response = ui.interact(tab_rect, ui.scope_id().with(("tab", i)), Sense::click());
                    let title = title.on_hover_text(label.tooltip);
                    if close.clicked() || title.middle_clicked() || tab_response.middle_clicked() {
                        action = Some(TabBarAction::Close(i));
                    } else if title.clicked() || tab_response.clicked() {
                        action = Some(TabBarAction::Activate(i));
                    }
                    if is_active && reveal_active {
                        // Keep the active tab visible when switching with the keyboard.
                        tab_response.scroll_to_me(None);
                    }
                }
            });
        });
        if ui.button("+").on_hover_text("新しいタブ (Ctrl+N)").clicked() {
            action = Some(TabBarAction::New);
        }
    });
    action
}

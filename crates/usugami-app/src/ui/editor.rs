//! The text editing widget.
//!
//! Only the lines that are visible are read from the buffer and laid out, so
//! the cost of a frame does not depend on the size of the document. Scrolling
//! is tracked in *lines* as an `f64` (not in pixels as `f32`), and the
//! scrollbars are drawn by hand: egui's `ScrollArea` uses `f32` pixel
//! offsets, which lose precision beyond a few million lines.

use eframe::egui::{
    self, Align2, Color32, CursorIcon, Event, EventFilter, FontFamily, FontId, Id, ImeEvent, Key, Modifiers, Pos2, Rect, Sense,
    Stroke, Ui, Vec2, pos2, vec2,
};
use eframe::epaint::text::cursor::CCursor;
use usugami_core::{Document, EditOptions, Motion, Settings};

const SCROLLBAR_WIDTH: f32 = 12.0;
const MIN_THUMB: f32 = 24.0;
const CARET_WIDTH: f32 = 2.0;
/// Horizontal margin kept between the caret and the edge when auto-scrolling.
const H_MARGIN: f32 = 24.0;

/// Per-tab view state of the editor.
#[derive(Debug, Default)]
pub struct EditorState {
    /// First visible line, with fraction for smooth scrolling.
    scroll_y: f64,
    /// Horizontal scroll in points.
    scroll_x: f32,
    /// Widest line laid out so far (for the horizontal scrollbar).
    max_line_width: f32,
    /// IME composition text not yet committed.
    preedit: Option<String>,
    /// Bring the caret into view on the next frame.
    scroll_to_caret: bool,
    /// Scroll so the caret line is centred (after "go to line" / search).
    center_caret: bool,
    /// Scrollbar drag in progress: offset of the pointer inside the thumb.
    vbar_grab: Option<f32>,
    hbar_grab: Option<f32>,
}

impl EditorState {
    /// Requests that the caret be scrolled into view.
    pub fn reveal_caret(&mut self) {
        self.scroll_to_caret = true;
    }

    /// Requests that the caret line be centred vertically.
    pub fn center_caret(&mut self) {
        self.scroll_to_caret = true;
        self.center_caret = true;
    }

    /// Forgets layout-dependent state (after a font change).
    pub fn reset_metrics(&mut self) {
        self.max_line_width = 0.0;
    }
}

/// What happened in the editor during a frame.
#[derive(Debug, Default, Clone, Copy)]
pub struct EditorOutput {
    pub content_changed: bool,
}

/// Font and spacing derived from the settings.
struct Metrics {
    font: FontId,
    line_height: f32,
    /// Offset of the text inside a line slot (for line spacing).
    text_offset: f32,
    char_width: f32,
}

impl Metrics {
    fn new(ui: &Ui, settings: &Settings) -> Self {
        let family = if settings.monospace { FontFamily::Monospace } else { FontFamily::Proportional };
        let font = FontId::new(settings.font_size, family);
        let (row_height, char_width) = ui.fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, '0')));
        let spacing = (settings.font_size * 0.3).round();
        Self { font, line_height: row_height + spacing, text_offset: spacing / 2.0, char_width }
    }
}

/// Shows the editor for `doc` in all of the remaining space of `ui`.
pub fn show<S: AsRef<[u8]>>(
    ui: &mut Ui,
    id: Id,
    doc: &mut Document<S>,
    state: &mut EditorState,
    settings: &Settings,
    accent: Color32,
) -> EditorOutput {
    let mut output = EditorOutput::default();
    let metrics = Metrics::new(ui, settings);
    // Lay out with the same colour everywhere so egui's galley cache is shared.
    let text_color = ui.visuals().text_color();
    let outer = ui.available_rect_before_wrap();
    ui.allocate_rect(outer, Sense::hover());

    // ---------------------------------------------------------- layout
    let line_count = doc.line_count();
    let gutter_width = if settings.show_line_numbers {
        let digits = (line_count.max(1).ilog10() + 1).max(3) as f32;
        digits * metrics.char_width + 16.0
    } else {
        6.0
    };
    let vbar = Rect::from_min_max(pos2(outer.right() - SCROLLBAR_WIDTH, outer.top()), outer.right_bottom());
    let show_hbar = state.max_line_width > outer.width() - gutter_width - SCROLLBAR_WIDTH;
    let bottom = if show_hbar { outer.bottom() - SCROLLBAR_WIDTH } else { outer.bottom() };
    let hbar = Rect::from_min_max(pos2(outer.left() + gutter_width, bottom), pos2(vbar.left(), outer.bottom()));
    let gutter = Rect::from_min_max(outer.left_top(), pos2(outer.left() + gutter_width, bottom));
    // A little padding between the gutter and the text.
    let text_rect = Rect::from_min_max(pos2(gutter.right() + 4.0, outer.top()), pos2(vbar.left(), bottom));
    let visible_rows = (text_rect.height() / metrics.line_height).max(1.0);
    let max_scroll_y = (line_count as f64 - (visible_rows as f64 * 0.5).floor()).max(0.0);

    // ------------------------------------------------------ interaction
    let response = ui.interact(text_rect.union(gutter), id, Sense::click_and_drag());
    if response.hovered() {
        ui.set_cursor_icon(CursorIcon::Text);
    }
    if response.clicked() || response.drag_started() || response.secondary_clicked() {
        response.request_focus();
    }
    let focused = response.has_focus();
    if focused {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: false })
        });
    }

    // Mouse wheel / touchpad.
    if ui.rect_contains_pointer(outer) {
        let delta = ui.input(|i| i.smooth_scroll_delta);
        if delta != Vec2::ZERO {
            state.scroll_y -= f64::from(delta.y / metrics.line_height);
            state.scroll_x -= delta.x;
            ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
        }
    }

    let opts = settings.edit_options();
    if focused {
        output.content_changed |= handle_keyboard(ui, doc, state, opts, visible_rows as usize);
    }

    let pos_to_offset = |ui: &Ui, doc: &Document<S>, state: &EditorState, pos: Pos2| -> usize {
        let row = ((pos.y - text_rect.top()) / metrics.line_height) as f64 + state.scroll_y.fract();
        let line = (state.scroll_y.floor() + row.floor().max(0.0)) as usize;
        let line = line.min(line_count - 1);
        let start = doc.text().line_start(line);
        let display = doc.display_line(line, settings.tab_width);
        let x = pos.x - text_rect.left() + state.scroll_x;
        let galley = ui.painter().layout_no_wrap(display.text.clone(), metrics.font.clone(), text_color);
        let cursor = galley.cursor_from_pos(vec2(x, metrics.line_height / 2.0));
        start + display.byte_of_char(cursor.index.0)
    };

    if let Some(pointer) = response.interact_pointer_pos() {
        let in_gutter = pointer.x < text_rect.left();
        let pressed = ui.input(|i| i.pointer.primary_pressed());
        let shift = ui.input(|i| i.modifiers.shift);
        if response.triple_clicked() || (in_gutter && pressed && !shift) {
            let line = doc.text().line_of(pos_to_offset(ui, doc, state, pointer));
            doc.select_line(line);
        } else if response.double_clicked() {
            doc.select_word_at(pos_to_offset(ui, doc, state, pointer));
        } else if pressed {
            doc.set_caret(pos_to_offset(ui, doc, state, pointer), shift);
        } else if response.dragged_by(egui::PointerButton::Primary) {
            // Drag-select, auto-scrolling when the pointer leaves the text.
            let mut p = pointer;
            if p.y < text_rect.top() {
                state.scroll_y -= 1.0;
                p.y = text_rect.top();
            } else if p.y > text_rect.bottom() {
                state.scroll_y += 1.0;
                p.y = text_rect.bottom() - 1.0;
            }
            doc.set_caret(pos_to_offset(ui, doc, state, p), true);
            if !text_rect.contains(pointer) {
                ui.ctx().request_repaint();
            }
        }
    }

    response.context_menu(|ui| {
        let has_selection = !doc.selection().is_empty();
        if ui.add_enabled(has_selection && !doc.read_only, egui::Button::new("切り取り")).clicked() {
            ui.ctx().copy_text(doc.selected_text());
            doc.delete_selection();
            output.content_changed = true;
        }
        if ui.add_enabled(has_selection, egui::Button::new("コピー")).clicked() {
            ui.ctx().copy_text(doc.selected_text());
        }
        if ui.add_enabled(!doc.read_only, egui::Button::new("貼り付け")).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        ui.separator();
        if ui.button("すべて選択").clicked() {
            doc.select_all();
        }
    });

    // ---------------------------------------------------- scrollbars
    let vbar_response = ui.interact(vbar, id.with("vbar"), Sense::click_and_drag());
    let v_track = vbar.shrink2(vec2(2.0, 2.0));
    let v_thumb_len = (v_track.height() * (visible_rows / (max_scroll_y as f32 + visible_rows)).min(1.0)).max(MIN_THUMB);
    let v_free = (v_track.height() - v_thumb_len).max(1.0);
    if let Some(p) = vbar_response.interact_pointer_pos() {
        let thumb_top = v_track.top() + v_free * frac(state.scroll_y, max_scroll_y);
        if vbar_response.drag_started() || ui.input(|i| i.pointer.primary_pressed()) {
            let inside = p.y >= thumb_top && p.y <= thumb_top + v_thumb_len;
            state.vbar_grab = Some(if inside { p.y - thumb_top } else { v_thumb_len / 2.0 });
        }
        let grab = state.vbar_grab.unwrap_or(v_thumb_len / 2.0);
        state.scroll_y = f64::from(((p.y - grab - v_track.top()) / v_free).clamp(0.0, 1.0)) * max_scroll_y;
    } else {
        state.vbar_grab = None;
    }

    let content_width = state.max_line_width + metrics.char_width * 4.0;
    let max_scroll_x = (content_width - text_rect.width()).max(0.0);
    if show_hbar {
        let hbar_response = ui.interact(hbar, id.with("hbar"), Sense::click_and_drag());
        let h_track = hbar.shrink2(vec2(2.0, 2.0));
        let h_thumb_len = (h_track.width() * (text_rect.width() / content_width).min(1.0)).max(MIN_THUMB);
        let h_free = (h_track.width() - h_thumb_len).max(1.0);
        if let Some(p) = hbar_response.interact_pointer_pos() {
            let thumb_left = h_track.left() + h_free * frac(f64::from(state.scroll_x), f64::from(max_scroll_x));
            if hbar_response.drag_started() || ui.input(|i| i.pointer.primary_pressed()) {
                let inside = p.x >= thumb_left && p.x <= thumb_left + h_thumb_len;
                state.hbar_grab = Some(if inside { p.x - thumb_left } else { h_thumb_len / 2.0 });
            }
            let grab = state.hbar_grab.unwrap_or(h_thumb_len / 2.0);
            state.scroll_x = ((p.x - grab - h_track.left()) / h_free).clamp(0.0, 1.0) * max_scroll_x;
        } else {
            state.hbar_grab = None;
        }
    }

    // ------------------------------------------------- caret into view
    let caret = doc.selection().head;
    let caret_line = doc.text().line_of(caret);
    if state.scroll_to_caret {
        let cl = caret_line as f64;
        let rows = f64::from(visible_rows.floor().max(1.0));
        if state.center_caret {
            state.scroll_y = cl - (rows / 2.0).floor();
        } else if cl < state.scroll_y {
            state.scroll_y = cl;
        } else if cl + 1.0 > state.scroll_y + rows {
            state.scroll_y = cl + 1.0 - rows;
        }
    }
    state.scroll_y = state.scroll_y.clamp(0.0, max_scroll_y);

    let caret_display = doc.display_line(caret_line, settings.tab_width);
    let caret_galley = ui.painter().layout_no_wrap(caret_display.text.clone(), metrics.font.clone(), text_color);
    let caret_line_start = doc.text().line_start(caret_line);
    let caret_x = caret_galley.pos_from_cursor(CCursor::new(caret_display.char_of_byte(caret - caret_line_start))).min.x;
    if state.scroll_to_caret {
        let preedit_width = state.preedit.as_ref().map_or(0.0, |p| p.chars().count() as f32 * metrics.char_width * 2.0);
        if caret_x < state.scroll_x + H_MARGIN {
            state.scroll_x = (caret_x - H_MARGIN).max(0.0);
        } else if caret_x + preedit_width > state.scroll_x + text_rect.width() - H_MARGIN {
            state.scroll_x = caret_x + preedit_width - text_rect.width() + H_MARGIN;
        }
        state.scroll_to_caret = false;
        state.center_caret = false;
    }
    state.scroll_x = state.scroll_x.clamp(0.0, max_scroll_x.max(state.scroll_x.min(caret_x)));

    // ------------------------------------------------------- painting
    let visuals = ui.visuals().clone();
    let painter = ui.painter_at(outer);
    let faint = visuals.weak_text_color();
    painter.rect_filled(outer, 0.0, visuals.extreme_bg_color);
    painter.rect_filled(gutter, 0.0, visuals.faint_bg_color);
    let selection_color = visuals.selection.bg_fill;
    let current_line_color = if visuals.dark_mode { Color32::from_white_alpha(10) } else { Color32::from_black_alpha(10) };

    let text_painter = painter.with_clip_rect(text_rect);
    let gutter_painter = painter.with_clip_rect(gutter);
    let first_line = state.scroll_y.floor() as usize;
    let y_offset = state.scroll_y.fract() as f32 * metrics.line_height;
    let rows = (text_rect.height() / metrics.line_height).ceil() as usize + 1;
    let selection = doc.selection().range();
    let origin_x = text_rect.left() - state.scroll_x;
    let mut caret_rect = None;

    for row in 0..rows {
        let line = first_line + row;
        if line >= line_count {
            break;
        }
        let y = text_rect.top() + row as f32 * metrics.line_height - y_offset;
        let content = doc.line_content_range(line);
        let display = doc.display_line(line, settings.tab_width);
        let galley = text_painter.layout_no_wrap(display.text.clone(), metrics.font.clone(), text_color);
        state.max_line_width = state.max_line_width.max(galley.size().x);
        let line_rect = Rect::from_min_size(pos2(text_rect.left(), y), vec2(text_rect.width(), metrics.line_height));

        if line == caret_line && settings.highlight_current_line && selection.is_empty() {
            text_painter.rect_filled(line_rect, 0.0, current_line_color);
        }

        // Selection background; a selected line break is shown as a small block.
        let line_end_incl_break = doc.text().line_start(line + 1).max(content.end);
        if selection.start < line_end_incl_break.max(content.start + 1) && selection.end > content.start {
            let x_of = |offset: usize| galley.pos_from_cursor(CCursor::new(display.char_of_byte(offset - content.start))).min.x;
            let s = selection.start.max(content.start);
            let e = selection.end.min(content.end);
            let x0 = if s <= content.end { x_of(s) } else { galley.size().x };
            let mut x1 = if e >= s { x_of(e) } else { x0 };
            if selection.end > content.end && line + 1 < line_count {
                x1 += metrics.char_width * 0.6;
            }
            if x1 > x0 {
                let r = Rect::from_min_max(pos2(origin_x + x0, y), pos2(origin_x + x1, y + metrics.line_height));
                text_painter.rect_filled(r, 0.0, selection_color);
            }
        }

        text_painter.galley(pos2(origin_x, y + metrics.text_offset), galley.clone(), text_color);
        if display.truncated {
            text_painter.text(
                pos2(origin_x + galley.size().x + 4.0, y + metrics.text_offset),
                Align2::LEFT_TOP,
                "…(表示省略)",
                metrics.font.clone(),
                faint,
            );
        }

        if settings.show_line_numbers {
            let color = if line == caret_line { text_color } else { faint };
            gutter_painter.text(
                pos2(gutter.right() - 8.0, y + metrics.text_offset),
                Align2::RIGHT_TOP,
                (line + 1).to_string(),
                metrics.font.clone(),
                color,
            );
        }

        if line == caret_line {
            let x = origin_x + caret_x;
            caret_rect = Some(Rect::from_min_size(pos2(x, y), vec2(CARET_WIDTH, metrics.line_height)));
        }
    }

    if let Some(rect) = caret_rect {
        if let Some(preedit) = state.preedit.as_ref().filter(|p| !p.is_empty()) {
            // Composition text is drawn over the text at the caret.
            let galley = text_painter.layout_no_wrap(preedit.clone(), metrics.font.clone(), text_color);
            let r = Rect::from_min_size(rect.min, vec2(galley.size().x, metrics.line_height));
            text_painter.rect_filled(r, 0.0, visuals.extreme_bg_color);
            text_painter.galley(pos2(r.left(), r.top() + metrics.text_offset), galley, text_color);
            text_painter.line_segment(
                [r.left_bottom() - vec2(0.0, 2.0), r.right_bottom() - vec2(0.0, 2.0)],
                Stroke::new(1.5, text_color),
            );
        } else if focused {
            text_painter.rect_filled(rect, 0.0, text_color);
        } else {
            text_painter.rect_filled(rect, 0.0, faint);
        }
        if focused {
            let to_global = ui.ctx().layer_transform_to_global(ui.layer_id()).unwrap_or_default();
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Normal,
                    rect: to_global * text_rect,
                    cursor_rect: to_global * rect,
                    should_interrupt_composition: false,
                });
            });
        }
    }

    // Scrollbars.
    let bar_bg = visuals.faint_bg_color;
    let thumb = if vbar_response.hovered() || state.vbar_grab.is_some() { accent } else { visuals.widgets.inactive.bg_fill };
    painter.rect_filled(vbar, 0.0, bar_bg);
    let thumb_top = v_track.top() + v_free * frac(state.scroll_y, max_scroll_y);
    painter.rect_filled(Rect::from_min_size(pos2(v_track.left(), thumb_top), vec2(v_track.width(), v_thumb_len)), 3.0, thumb);
    // Caret position marker on the vertical scrollbar.
    if line_count > 1 {
        let marker_y = v_track.top() + v_track.height() * (caret_line as f32 / (line_count - 1) as f32);
        painter.line_segment([pos2(vbar.left(), marker_y), pos2(vbar.right(), marker_y)], Stroke::new(1.0, accent));
    }
    if show_hbar {
        let h_track = hbar.shrink2(vec2(2.0, 2.0));
        let h_thumb_len = (h_track.width() * (text_rect.width() / content_width).min(1.0)).max(MIN_THUMB);
        let h_free = (h_track.width() - h_thumb_len).max(1.0);
        let left = h_track.left() + h_free * frac(f64::from(state.scroll_x), f64::from(max_scroll_x));
        painter.rect_filled(hbar, 0.0, bar_bg);
        let color = if state.hbar_grab.is_some() { accent } else { visuals.widgets.inactive.bg_fill };
        painter.rect_filled(Rect::from_min_size(pos2(left, h_track.top()), vec2(h_thumb_len, h_track.height())), 3.0, color);
    }

    output
}

/// Position of `value` within `0..=max` as a fraction.
fn frac(value: f64, max: f64) -> f32 {
    if max <= 0.0 { 0.0 } else { (value / max).clamp(0.0, 1.0) as f32 }
}

/// Applies keyboard, text, clipboard and IME events. Returns whether the
/// content changed.
fn handle_keyboard<S: AsRef<[u8]>>(
    ui: &Ui,
    doc: &mut Document<S>,
    state: &mut EditorState,
    opts: EditOptions,
    page: usize,
) -> bool {
    let events = ui.input(|i| i.events.clone());
    let before = doc.revision();
    let selection_before = doc.selection();
    let tab_width = opts.tab_width;
    let page = page.saturating_sub(1).max(1);

    for event in events {
        match event {
            Event::Text(text) => {
                if state.preedit.is_none() && !text.is_empty() {
                    doc.insert_text(&text);
                }
            }
            Event::Ime(ImeEvent::Preedit { text, .. }) => {
                state.preedit = (!text.is_empty()).then_some(text);
                state.scroll_to_caret = true;
            }
            Event::Ime(ImeEvent::Commit(text)) => {
                state.preedit = None;
                if !text.is_empty() {
                    doc.insert_text(&text);
                }
            }
            Event::Copy => {
                if !doc.selection().is_empty() {
                    ui.ctx().copy_text(doc.selected_text());
                }
            }
            Event::Cut => {
                if !doc.selection().is_empty() && !doc.read_only {
                    ui.ctx().copy_text(doc.selected_text());
                    doc.delete_selection();
                }
            }
            Event::Paste(text) => doc.insert_text(&text),
            Event::Key { key, pressed: true, modifiers, .. } if state.preedit.is_none() => {
                handle_key(doc, state, key, modifiers, opts, page, tab_width);
            }
            _ => {}
        }
    }

    let changed = doc.revision() != before;
    if changed || doc.selection() != selection_before {
        state.scroll_to_caret = true;
    }
    changed
}

fn handle_key<S: AsRef<[u8]>>(
    doc: &mut Document<S>,
    state: &mut EditorState,
    key: Key,
    m: Modifiers,
    opts: EditOptions,
    page: usize,
    tab_width: usize,
) {
    let cmd = m.command;
    let shift = m.shift;
    match key {
        Key::ArrowLeft => doc.move_caret(if cmd { Motion::WordLeft } else { Motion::Left }, shift, tab_width),
        Key::ArrowRight => doc.move_caret(if cmd { Motion::WordRight } else { Motion::Right }, shift, tab_width),
        Key::ArrowUp if cmd && !shift => state.scroll_y -= 1.0,
        Key::ArrowDown if cmd && !shift => state.scroll_y += 1.0,
        Key::ArrowUp => doc.move_caret(Motion::Up(1), shift, tab_width),
        Key::ArrowDown => doc.move_caret(Motion::Down(1), shift, tab_width),
        Key::PageUp => {
            state.scroll_y -= page as f64;
            doc.move_caret(Motion::Up(page), shift, tab_width);
        }
        Key::PageDown => {
            state.scroll_y += page as f64;
            doc.move_caret(Motion::Down(page), shift, tab_width);
        }
        Key::Home => doc.move_caret(if cmd { Motion::DocStart } else { Motion::LineHome }, shift, tab_width),
        Key::End => doc.move_caret(if cmd { Motion::DocEnd } else { Motion::LineEnd }, shift, tab_width),
        Key::Backspace => {
            if cmd && doc.selection().is_empty() {
                doc.move_caret(Motion::WordLeft, true, tab_width);
                doc.delete_selection();
            } else {
                doc.backspace();
            }
        }
        Key::Delete => {
            if cmd && doc.selection().is_empty() {
                doc.move_caret(Motion::WordRight, true, tab_width);
                doc.delete_selection();
            } else {
                doc.delete_forward();
            }
        }
        Key::Enter => doc.insert_newline(opts),
        Key::Tab if shift => doc.outdent_lines(opts),
        Key::Tab => doc.insert_tab(opts),
        Key::Escape => {
            let head = doc.selection().head;
            doc.set_caret(head, false);
        }
        Key::A if cmd => doc.select_all(),
        Key::Z if cmd && shift => doc.redo(),
        Key::Z if cmd => doc.undo(),
        Key::Y if cmd => doc.redo(),
        _ => {}
    }
}

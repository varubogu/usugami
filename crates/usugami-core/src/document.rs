//! An editable document: text buffer + selection + undo history.
//!
//! All positions are byte offsets into the UTF-8 text and are kept on
//! character boundaries (a `\r\n` pair counts as one character).

use std::ops::Range;

use crate::encoding::{LineEnding, TextEncoding};
use crate::search::{self, SearchQuery};
use crate::text::{DisplayLine, Edit, MAX_DISPLAY_LINE_BYTES, PieceTable};

/// How many bytes around the caret are inspected for word movement.
const WORD_SCAN_BYTES: usize = 4096;

/// Upper bound on hits replaced by one "replace all".
pub const REPLACE_ALL_LIMIT: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Selection {
    /// Fixed end of the selection.
    pub anchor: usize,
    /// Moving end of the selection; this is where the caret is drawn.
    pub head: usize,
}

impl Selection {
    pub fn caret(pos: usize) -> Self {
        Self { anchor: pos, head: pos }
    }

    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// Caret movements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up(usize),
    Down(usize),
    /// Toggles between the first non-blank character and column 0.
    LineHome,
    LineEnd,
    DocStart,
    DocEnd,
}

/// Editing preferences that influence document commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditOptions {
    pub tab_width: usize,
    pub insert_spaces: bool,
    pub auto_indent: bool,
}

impl Default for EditOptions {
    fn default() -> Self {
        Self { tab_width: 4, insert_spaces: false, auto_indent: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    Backspace,
    DeleteForward,
    Other,
}

/// One replacement, stored so it can be undone and redone.
#[derive(Debug, Clone)]
struct RecordedEdit {
    /// Start position in the coordinates before the group was applied.
    pos: usize,
    removed: Vec<u8>,
    inserted: Vec<u8>,
}

#[derive(Debug, Clone)]
struct UndoGroup {
    id: u64,
    kind: EditKind,
    edits: Vec<RecordedEdit>,
    before: Selection,
    after: Selection,
}

/// An editable text document over an original source `S`.
#[derive(Debug)]
pub struct Document<S> {
    text: PieceTable<S>,
    selection: Selection,
    /// Visual column kept while moving up/down through shorter lines.
    desired_col: Option<usize>,
    undo: Vec<UndoGroup>,
    redo: Vec<UndoGroup>,
    next_group_id: u64,
    saved_state: u64,
    /// Whether the next typing/deleting may be merged into the last undo group.
    merge_open: bool,
    revision: u64,
    pub encoding: TextEncoding,
    pub line_ending: LineEnding,
    pub read_only: bool,
}

impl<S: AsRef<[u8]>> Document<S> {
    pub fn new(text: PieceTable<S>, encoding: TextEncoding, line_ending: LineEnding) -> Self {
        Self {
            text,
            selection: Selection::default(),
            desired_col: None,
            undo: Vec::new(),
            redo: Vec::new(),
            next_group_id: 1,
            saved_state: 0,
            merge_open: false,
            revision: 0,
            encoding,
            line_ending,
            read_only: false,
        }
    }

    // ----------------------------------------------------------------- state

    pub fn text(&self) -> &PieceTable<S> {
        &self.text
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn line_count(&self) -> usize {
        self.text.line_count()
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// Increases on every content change, including undo and redo.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn current_state(&self) -> u64 {
        self.undo.last().map_or(0, |g| g.id)
    }

    /// Does the content differ from the last saved state?
    pub fn is_modified(&self) -> bool {
        self.current_state() != self.saved_state
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Records that the current content has been written to disk.
    pub fn mark_saved(&mut self) {
        self.saved_state = self.current_state();
        self.merge_open = false;
    }

    /// Points the buffer at a new source with identical content (after a
    /// save). Undo history is kept because it is stored as text, not as
    /// references into the old source.
    pub fn rebase(&mut self, source: S, index: crate::text::BlockLineIndex) {
        self.text.rebase(source, index);
    }

    /// Line and visual column (both 0-based) of the caret.
    pub fn caret_line_col(&self, tab_width: usize) -> (usize, usize) {
        let pos = self.selection.head;
        let line = self.text.line_of(pos);
        let start = self.text.line_start(line);
        (line, self.display_line(line, tab_width).col_of_byte(pos - start))
    }

    // ------------------------------------------------------------- reading

    /// Byte range of a line without its line break (`\n` or `\r\n`).
    pub fn line_content_range(&self, line: usize) -> Range<usize> {
        let r = self.text.line_range(line);
        if r.end > r.start && r.end < self.text.len() && self.text.byte_at(r.end - 1) == Some(b'\r') {
            r.start..r.end - 1
        } else {
            r
        }
    }

    /// The display form of a line (see [`DisplayLine`]).
    pub fn display_line(&self, line: usize, tab_width: usize) -> DisplayLine {
        let r = self.line_content_range(line);
        let end = r.end.min(r.start + MAX_DISPLAY_LINE_BYTES + 1);
        let bytes = self.text.read(r.start..end);
        DisplayLine::new(&bytes, tab_width)
    }

    pub fn read(&self, range: Range<usize>) -> Vec<u8> {
        self.text.read(range)
    }

    pub fn selected_text(&self) -> String {
        String::from_utf8_lossy(&self.text.read(self.selection.range())).into_owned()
    }

    // ---------------------------------------------------- char boundaries

    fn prev_boundary(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        if pos >= 2 && self.text.byte_at(pos - 1) == Some(b'\n') && self.text.byte_at(pos - 2) == Some(b'\r') {
            return pos - 2;
        }
        let mut p = pos - 1;
        let mut steps = 0;
        while p > 0 && steps < 3 && self.text.byte_at(p).is_some_and(is_continuation) {
            p -= 1;
            steps += 1;
        }
        match self.text.byte_at(p) {
            Some(lead) if utf8_len(lead) == pos - p => p,
            _ => pos - 1, // invalid sequence: step over a single byte
        }
    }

    fn next_boundary(&self, pos: usize) -> usize {
        let len = self.text.len();
        let Some(lead) = self.text.byte_at(pos) else {
            return len;
        };
        if lead == b'\r' && self.text.byte_at(pos + 1) == Some(b'\n') {
            return pos + 2;
        }
        let n = utf8_len(lead);
        let valid = n > 1 && pos + n <= len && (1..n).all(|i| self.text.byte_at(pos + i).is_some_and(is_continuation));
        if valid { pos + n } else { pos + 1 }
    }

    // ------------------------------------------------------------ movement

    /// Moves the caret; with `extend` the selection anchor stays in place.
    pub fn move_caret(&mut self, motion: Motion, extend: bool, tab_width: usize) {
        let sel = self.selection;
        let head = sel.head;
        // Without `extend`, Left/Right on a selection collapse it to one side.
        let collapsed = match motion {
            Motion::Left if !extend && !sel.is_empty() => Some(sel.range().start),
            Motion::Right if !extend && !sel.is_empty() => Some(sel.range().end),
            _ => None,
        };
        let vertical = matches!(motion, Motion::Up(_) | Motion::Down(_));
        let target = collapsed.unwrap_or_else(|| match motion {
            Motion::Left => self.prev_boundary(head),
            Motion::Right => self.next_boundary(head),
            Motion::WordLeft => self.word_left(head),
            Motion::WordRight => self.word_right(head),
            Motion::Up(n) => self.vertical_target(head, -(n as isize), tab_width),
            Motion::Down(n) => self.vertical_target(head, n as isize, tab_width),
            Motion::LineHome => self.home_target(head),
            Motion::LineEnd => self.line_content_range(self.text.line_of(head)).end,
            Motion::DocStart => 0,
            Motion::DocEnd => self.text.len(),
        });
        if !vertical {
            self.desired_col = None;
        }
        self.set_head(target, extend);
    }

    fn set_head(&mut self, pos: usize, extend: bool) {
        let pos = pos.min(self.text.len());
        self.selection = if extend { Selection { anchor: self.selection.anchor, head: pos } } else { Selection::caret(pos) };
        self.merge_open = false;
    }

    /// Places the caret (e.g. from a mouse click).
    pub fn set_caret(&mut self, pos: usize, extend: bool) {
        self.desired_col = None;
        self.set_head(pos, extend);
    }

    pub fn set_selection(&mut self, selection: Selection) {
        let len = self.text.len();
        self.selection = Selection { anchor: selection.anchor.min(len), head: selection.head.min(len) };
        self.desired_col = None;
        self.merge_open = false;
    }

    pub fn select_all(&mut self) {
        self.set_selection(Selection { anchor: 0, head: self.text.len() });
    }

    /// Selects the word (or run of same-class characters) around `pos`.
    pub fn select_word_at(&mut self, pos: usize) {
        let line = self.text.line_of(pos);
        let range = self.line_content_range(line);
        let from = pos.saturating_sub(WORD_SCAN_BYTES).max(range.start);
        let to = (pos + WORD_SCAN_BYTES).min(range.end);
        let chars = decode_chars(&self.text.read(from..to), from);
        let Some(i) = chars.iter().position(|&(p, _)| p >= pos).or(chars.len().checked_sub(1)) else {
            return;
        };
        // Prefer the character after the click; fall back to the one before.
        let i = if chars[i].0 == pos || i == 0 { i } else { i - 1 };
        let class = char_class(chars[i].1);
        let mut start = i;
        while start > 0 && char_class(chars[start - 1].1) == class {
            start -= 1;
        }
        let mut end = i;
        while end + 1 < chars.len() && char_class(chars[end + 1].1) == class {
            end += 1;
        }
        let end_pos = chars[end].0 + chars[end].1.len_utf8();
        self.set_selection(Selection { anchor: chars[start].0, head: end_pos });
    }

    /// Selects a whole line including its line break.
    pub fn select_line(&mut self, line: usize) {
        let start = self.text.line_start(line);
        let end = self.text.line_start(line + 1);
        self.set_selection(Selection { anchor: start, head: end });
    }

    /// Moves the caret to the start of `line` (0-based, clamped).
    pub fn goto_line(&mut self, line: usize) {
        let line = line.min(self.line_count() - 1);
        self.set_caret(self.text.line_start(line), false);
    }

    fn vertical_target(&mut self, head: usize, delta: isize, tab_width: usize) -> usize {
        let line = self.text.line_of(head);
        let col = match self.desired_col {
            Some(col) => col,
            None => {
                let start = self.text.line_start(line);
                let col = self.display_line(line, tab_width).col_of_byte(head - start);
                self.desired_col = Some(col);
                col
            }
        };
        let last = self.line_count() - 1;
        let target_line = line as isize + delta;
        if target_line < 0 {
            return 0;
        }
        if target_line as usize > last {
            return self.text.len();
        }
        let target_line = target_line as usize;
        self.text.line_start(target_line) + self.display_line(target_line, tab_width).byte_of_col(col)
    }

    fn home_target(&self, head: usize) -> usize {
        let range = self.line_content_range(self.text.line_of(head));
        let scan_end = range.end.min(range.start + WORD_SCAN_BYTES);
        let indent = self.text.read(range.start..scan_end).iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
        let first_non_blank = range.start + indent;
        if head == first_non_blank { range.start } else { first_non_blank }
    }

    fn word_right(&self, pos: usize) -> usize {
        let range = self.line_content_range(self.text.line_of(pos));
        if pos >= range.end {
            return self.next_boundary(pos);
        }
        let to = (pos + WORD_SCAN_BYTES).min(range.end);
        let chars = decode_chars(&self.text.read(pos..to), pos);
        let first = char_class(chars[0].1);
        let mut i = chars.iter().position(|&(_, c)| char_class(c) != first).unwrap_or(chars.len());
        // Skip whitespace following the word.
        while i < chars.len() && char_class(chars[i].1) == CharClass::Space {
            i += 1;
        }
        chars.get(i).map_or(to, |&(p, _)| p)
    }

    fn word_left(&self, pos: usize) -> usize {
        let range = self.line_content_range(self.text.line_of(pos));
        if pos <= range.start {
            return self.prev_boundary(pos);
        }
        let from = pos.saturating_sub(WORD_SCAN_BYTES).max(range.start);
        let chars = decode_chars(&self.text.read(from..pos), from);
        let mut i = chars.len();
        while i > 0 && char_class(chars[i - 1].1) == CharClass::Space {
            i -= 1;
        }
        if i == 0 {
            return from;
        }
        let class = char_class(chars[i - 1].1);
        while i > 0 && char_class(chars[i - 1].1) == class {
            i -= 1;
        }
        chars.get(i).map_or(from, |&(p, _)| p)
    }

    // ------------------------------------------------------------- editing

    /// Applies replacements (sorted, non-overlapping, pre-edit coordinates),
    /// records them for undo and sets the resulting selection.
    fn apply_edits(&mut self, edits: Vec<(Range<usize>, Vec<u8>)>, after: Selection, kind: EditKind) {
        if self.read_only || edits.is_empty() {
            return;
        }
        let recorded: Vec<RecordedEdit> = edits
            .iter()
            .map(|(range, text)| RecordedEdit {
                pos: range.start,
                removed: self.text.read(range.clone()),
                inserted: text.clone(),
            })
            .collect();
        let batch: Vec<Edit<'_>> = edits.iter().map(|(range, text)| Edit { range: range.clone(), text }).collect();
        self.text.apply(&batch);

        let before = self.selection;
        if !self.try_merge(kind, &recorded, after) {
            let id = self.next_group_id;
            self.next_group_id += 1;
            self.undo.push(UndoGroup { id, kind, edits: recorded, before, after });
        }
        self.redo.clear();
        self.selection = after;
        self.desired_col = None;
        self.merge_open = kind != EditKind::Other;
        self.revision += 1;
    }

    /// Extends the last undo group for consecutive typing or deleting.
    fn try_merge(&mut self, kind: EditKind, recorded: &[RecordedEdit], after: Selection) -> bool {
        if !self.merge_open || kind == EditKind::Other || recorded.len() != 1 {
            return false;
        }
        let Some(group) = self.undo.last_mut() else {
            return false;
        };
        if group.kind != kind || group.edits.len() != 1 || group.after != self.selection {
            return false;
        }
        let new = &recorded[0];
        let last = &mut group.edits[0];
        let merged = match kind {
            EditKind::Typing => {
                let contiguous = new.removed.is_empty() && new.pos == last.pos + last.inserted.len();
                if contiguous && !new.inserted.contains(&b'\n') {
                    last.inserted.extend_from_slice(&new.inserted);
                    true
                } else {
                    false
                }
            }
            EditKind::Backspace => {
                let contiguous = last.inserted.is_empty() && new.pos + new.removed.len() == last.pos;
                if contiguous {
                    let mut removed = new.removed.clone();
                    removed.extend_from_slice(&last.removed);
                    last.removed = removed;
                    last.pos = new.pos;
                }
                contiguous
            }
            EditKind::DeleteForward => {
                let contiguous = last.inserted.is_empty() && new.pos == last.pos;
                if contiguous {
                    last.removed.extend_from_slice(&new.removed);
                }
                contiguous
            }
            EditKind::Other => false,
        };
        if merged {
            group.after = after;
        }
        merged
    }

    /// Replaces the selection with `text` (typed or pasted). Line breaks in
    /// `text` are converted to the document's line ending.
    pub fn insert_text(&mut self, text: &str) {
        let text = if text.contains(['\n', '\r']) { self.line_ending.normalise(text) } else { text.to_owned() };
        let range = self.selection.range();
        let kind = if range.is_empty() && !text.contains('\n') { EditKind::Typing } else { EditKind::Other };
        let caret = range.start + text.len();
        self.apply_edits(vec![(range, text.into_bytes())], Selection::caret(caret), kind);
    }

    /// Inserts a line break, copying the current line's indentation if enabled.
    pub fn insert_newline(&mut self, opts: EditOptions) {
        let mut text = self.line_ending.as_str().to_owned();
        if opts.auto_indent {
            let start = self.selection.range().start;
            let line_start = self.text.line_start(self.text.line_of(start));
            let scan_end = start.min(line_start + WORD_SCAN_BYTES);
            let indent: Vec<u8> =
                self.text.read(line_start..scan_end).into_iter().take_while(|b| matches!(b, b' ' | b'\t')).collect();
            text.push_str(std::str::from_utf8(&indent).unwrap_or(""));
        }
        let range = self.selection.range();
        let caret = range.start + text.len();
        self.apply_edits(vec![(range, text.into_bytes())], Selection::caret(caret), EditKind::Other);
    }

    /// Tab key: indents selected lines, or inserts a tab / spaces at the caret.
    pub fn insert_tab(&mut self, opts: EditOptions) {
        let range = self.selection.range();
        if self.text.line_of(range.start) != self.text.line_of(range.end) {
            return self.indent_lines(opts);
        }
        let unit = if opts.insert_spaces {
            let (_, col) = self.caret_line_col(opts.tab_width);
            let tab_width = opts.tab_width.max(1);
            " ".repeat(tab_width - col % tab_width)
        } else {
            "\t".to_owned()
        };
        self.insert_text(&unit);
    }

    /// Lines touched by the selection (a selection ending at column 0 does
    /// not include that last line).
    fn selected_lines(&self) -> Range<usize> {
        let range = self.selection.range();
        let first = self.text.line_of(range.start);
        let mut last = self.text.line_of(range.end);
        if last > first && self.text.line_start(last) == range.end {
            last -= 1;
        }
        first..last + 1
    }

    fn indent_lines(&mut self, opts: EditOptions) {
        let unit = if opts.insert_spaces { " ".repeat(opts.tab_width.max(1)) } else { "\t".to_owned() };
        let lines = self.selected_lines();
        let edits: Vec<(Range<usize>, Vec<u8>)> =
            lines.clone().map(|l| self.text.line_start(l)).map(|start| (start..start, unit.clone().into_bytes())).collect();
        let after = self.lines_selection_after(lines, unit.len() as isize, &edits);
        self.apply_edits(edits, after, EditKind::Other);
    }

    /// Shift+Tab: removes one level of indentation from the selected lines.
    pub fn outdent_lines(&mut self, opts: EditOptions) {
        let lines = self.selected_lines();
        let tab_width = opts.tab_width.max(1);
        let mut edits = Vec::new();
        for line in lines.clone() {
            let start = self.text.line_start(line);
            let head = self.text.read(start..(start + tab_width).min(self.text.len()));
            let n = if head.first() == Some(&b'\t') { 1 } else { head.iter().take_while(|&&b| b == b' ').count() };
            if n > 0 {
                edits.push((start..start + n, Vec::new()));
            }
        }
        if edits.is_empty() {
            return;
        }
        let first = self.text.line_start(lines.start);
        let removed: usize = edits.iter().map(|(r, _)| r.len()).sum();
        // Keep the touched lines selected (without the final line break).
        let end = self.line_content_range(lines.end - 1).end - removed;
        self.apply_edits(edits, Selection { anchor: first, head: end.max(first) }, EditKind::Other);
    }

    fn lines_selection_after(&self, lines: Range<usize>, per_line: isize, edits: &[(Range<usize>, Vec<u8>)]) -> Selection {
        let first = self.text.line_start(lines.start);
        let delta = per_line * edits.len() as isize;
        let end = self.line_content_range(lines.end - 1).end;
        Selection { anchor: first, head: (end as isize + delta) as usize }
    }

    pub fn backspace(&mut self) {
        let sel = self.selection;
        if !sel.is_empty() {
            return self.delete_selection();
        }
        let start = self.prev_boundary(sel.head);
        if start < sel.head {
            self.apply_edits(vec![(start..sel.head, Vec::new())], Selection::caret(start), EditKind::Backspace);
        }
    }

    pub fn delete_forward(&mut self) {
        let sel = self.selection;
        if !sel.is_empty() {
            return self.delete_selection();
        }
        let end = self.next_boundary(sel.head);
        if end > sel.head {
            self.apply_edits(vec![(sel.head..end, Vec::new())], Selection::caret(sel.head), EditKind::DeleteForward);
        }
    }

    pub fn delete_selection(&mut self) {
        let range = self.selection.range();
        if !range.is_empty() {
            let start = range.start;
            self.apply_edits(vec![(range, Vec::new())], Selection::caret(start), EditKind::Other);
        }
    }

    /// Replaces an arbitrary range and selects the inserted text.
    pub fn replace_range(&mut self, range: Range<usize>, text: &str) {
        let start = range.start;
        self.apply_edits(
            vec![(range, text.as_bytes().to_vec())],
            Selection { anchor: start, head: start + text.len() },
            EditKind::Other,
        );
    }

    /// Replaces every match of `query` with `replacement` as a single undo
    /// step. Returns the number of replacements.
    pub fn replace_all(&mut self, query: &SearchQuery, replacement: &str) -> usize {
        if self.read_only {
            return 0;
        }
        let hits = search::find_all(&self.text, query, REPLACE_ALL_LIMIT);
        let count = hits.len();
        let Some(last) = hits.last().cloned() else {
            return 0;
        };
        // Caret goes after the last replacement (in post-edit coordinates).
        let delta = (replacement.len() as isize - query.needle.len() as isize) * (count as isize - 1);
        let caret = (last.start as isize + delta) as usize + replacement.len();
        let edits: Vec<(Range<usize>, Vec<u8>)> = hits.into_iter().map(|r| (r, replacement.as_bytes().to_vec())).collect();
        self.apply_edits(edits, Selection::caret(caret), EditKind::Other);
        count
    }

    /// Converts every line break to `target` (one undo step) and makes it
    /// the ending for new lines. Returns the number of converted breaks.
    pub fn convert_line_endings(&mut self, target: LineEnding) -> usize {
        if self.read_only {
            return 0;
        }
        self.line_ending = target;
        let breaks = search::find_all(&self.text, &SearchQuery::new("\n", true), usize::MAX);
        let edits: Vec<(Range<usize>, Vec<u8>)> = breaks
            .into_iter()
            .filter_map(|r| {
                let has_cr = r.start > 0 && self.text.byte_at(r.start - 1) == Some(b'\r');
                match (target, has_cr) {
                    (LineEnding::Lf, true) => Some((r.start - 1..r.start, Vec::new())),
                    (LineEnding::CrLf, false) => Some((r.start..r.start, b"\r".to_vec())),
                    _ => None,
                }
            })
            .collect();
        let count = edits.len();
        if count > 0 {
            self.apply_edits(edits, Selection::caret(0), EditKind::Other);
        }
        count
    }

    // ------------------------------------------------------- undo / redo

    pub fn undo(&mut self) {
        let Some(group) = self.undo.pop() else { return };
        let mut delta: isize = 0;
        let edits: Vec<Edit<'_>> = group
            .edits
            .iter()
            .map(|e| {
                let start = (e.pos as isize + delta) as usize;
                delta += e.inserted.len() as isize - e.removed.len() as isize;
                Edit { range: start..start + e.inserted.len(), text: &e.removed }
            })
            .collect();
        self.text.apply(&edits);
        self.selection = group.before;
        self.redo.push(group);
        self.after_history_change();
    }

    pub fn redo(&mut self) {
        let Some(group) = self.redo.pop() else { return };
        let edits: Vec<Edit<'_>> =
            group.edits.iter().map(|e| Edit { range: e.pos..e.pos + e.removed.len(), text: &e.inserted }).collect();
        self.text.apply(&edits);
        self.selection = group.after;
        self.undo.push(group);
        self.after_history_change();
    }

    fn after_history_change(&mut self) {
        let len = self.text.len();
        self.selection = Selection { anchor: self.selection.anchor.min(len), head: self.selection.head.min(len) };
        self.desired_col = None;
        self.merge_open = false;
        self.revision += 1;
    }

    // -------------------------------------------------------------- search

    /// Selects the next (or previous) match, wrapping around the document.
    /// Returns `false` if there is no match at all.
    pub fn find(&mut self, query: &SearchQuery, forward: bool) -> bool {
        let sel = self.selection.range();
        let hit = if forward {
            search::find_next(&self.text, query, sel.end).or_else(|| search::find_next(&self.text, query, 0))
        } else {
            search::find_prev(&self.text, query, sel.start).or_else(|| search::find_prev(&self.text, query, self.text.len()))
        };
        match hit {
            Some(r) => {
                self.set_selection(Selection { anchor: r.start, head: r.end });
                true
            }
            None => false,
        }
    }

    /// Replaces the current selection if it is a match, then finds the next one.
    pub fn replace_next(&mut self, query: &SearchQuery, replacement: &str) -> bool {
        let range = self.selection.range();
        if !range.is_empty() && search::find_next(&self.text, query, range.start).is_some_and(|r| r == range) {
            self.replace_range(range, replacement);
            let end = self.selection.range().end;
            self.selection = Selection::caret(end);
        }
        self.find(query, true)
    }
}

// ------------------------------------------------------------ char helpers

#[inline]
fn is_continuation(b: u8) -> bool {
    b & 0xC0 == 0x80
}

/// Length of a UTF-8 sequence from its lead byte (1 for invalid leads).
#[inline]
fn utf8_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 1,
    }
}

/// Decodes bytes into `(absolute byte offset, char)`; invalid bytes become U+FFFD.
fn decode_chars(bytes: &[u8], base: usize) -> Vec<(usize, char)> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut pos = base;
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            out.push((pos, c));
            pos += c.len_utf8();
        }
        for _ in chunk.invalid() {
            out.push((pos, '\u{FFFD}'));
            pos += 1;
        }
    }
    out
}

/// Character classes for word movement, distinguishing Japanese scripts
/// so that e.g. "漢字かなカナ" stops between scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Hiragana,
    Katakana,
    Kanji,
    Punct,
}

fn char_class(c: char) -> CharClass {
    match c {
        c if c.is_whitespace() => CharClass::Space,
        '\u{3041}'..='\u{309F}' => CharClass::Hiragana,
        '\u{30A0}'..='\u{30FF}' | '\u{FF66}'..='\u{FF9F}' => CharClass::Katakana,
        '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}' | '々' | '〆' => CharClass::Kanji,
        c if c.is_alphanumeric() || c == '_' => CharClass::Word,
        _ => CharClass::Punct,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(s: &str) -> Document<Vec<u8>> {
        Document::new(PieceTable::new(s.as_bytes().to_vec()), TextEncoding::Utf8, LineEnding::Lf)
    }

    fn content(d: &Document<Vec<u8>>) -> String {
        String::from_utf8(d.text().to_vec()).unwrap()
    }

    #[test]
    fn typing_and_undo_groups() {
        let mut d = doc("");
        for c in ["h", "e", "l", "l", "o"] {
            d.insert_text(c);
        }
        assert_eq!(content(&d), "hello");
        assert!(d.is_modified());
        d.undo();
        assert_eq!(content(&d), "", "consecutive typing is one undo step");
        assert!(!d.is_modified());
        d.redo();
        assert_eq!(content(&d), "hello");
        assert_eq!(d.selection(), Selection::caret(5));
    }

    #[test]
    fn caret_move_breaks_undo_group() {
        let mut d = doc("");
        d.insert_text("ab");
        d.move_caret(Motion::Left, false, 4);
        d.insert_text("X");
        assert_eq!(content(&d), "aXb");
        d.undo();
        assert_eq!(content(&d), "ab");
        d.undo();
        assert_eq!(content(&d), "");
    }

    #[test]
    fn backspace_handles_multibyte_and_crlf() {
        let mut d = doc("a\r\nあ");
        d.set_caret(d.len(), false);
        d.backspace();
        assert_eq!(content(&d), "a\r\n");
        d.backspace();
        assert_eq!(content(&d), "a");
        d.undo();
        assert_eq!(content(&d), "a\r\nあ", "consecutive backspaces are one undo step");
    }

    #[test]
    fn delete_forward_and_movement_over_crlf() {
        let mut d = doc("a\r\nb");
        d.set_caret(1, false);
        d.move_caret(Motion::Right, false, 4);
        assert_eq!(d.selection().head, 3);
        d.move_caret(Motion::Left, false, 4);
        assert_eq!(d.selection().head, 1);
        d.delete_forward();
        assert_eq!(content(&d), "ab");
    }

    #[test]
    fn saved_state_tracks_undo() {
        let mut d = doc("x");
        d.set_caret(1, false);
        d.insert_text("y");
        d.mark_saved();
        assert!(!d.is_modified());
        d.insert_text("z");
        assert!(d.is_modified(), "typing after save must not merge into the saved group");
        d.undo();
        assert!(!d.is_modified());
        d.undo();
        assert!(d.is_modified());
    }

    #[test]
    fn vertical_movement_keeps_column() {
        let mut d = doc("abcdef\nab\nabcdef");
        d.set_caret(5, false);
        d.move_caret(Motion::Down(1), false, 4);
        assert_eq!(d.selection().head, 9, "clamped to the end of the short line");
        d.move_caret(Motion::Down(1), false, 4);
        assert_eq!(d.selection().head, 15, "desired column restored");
        d.move_caret(Motion::Up(10), false, 4);
        assert_eq!(d.selection().head, 0);
    }

    #[test]
    fn word_movement_and_selection() {
        let mut d = doc("foo_bar  baz 漢字かな");
        d.move_caret(Motion::WordRight, false, 4);
        assert_eq!(d.selection().head, 9);
        d.move_caret(Motion::WordRight, false, 4);
        assert_eq!(d.selection().head, 13);
        d.move_caret(Motion::WordRight, false, 4);
        assert_eq!(d.selection().head, 13 + 6, "stops between kanji and hiragana");
        d.move_caret(Motion::WordLeft, false, 4);
        assert_eq!(d.selection().head, 13);
        d.select_word_at(2);
        assert_eq!(d.selected_text(), "foo_bar");
    }

    #[test]
    fn smart_home() {
        let mut d = doc("    code");
        d.set_caret(8, false);
        d.move_caret(Motion::LineHome, false, 4);
        assert_eq!(d.selection().head, 4);
        d.move_caret(Motion::LineHome, false, 4);
        assert_eq!(d.selection().head, 0);
    }

    #[test]
    fn newline_auto_indent_and_paste_normalisation() {
        let mut d = Document::new(PieceTable::new(b"\tfoo".to_vec()), TextEncoding::Utf8, LineEnding::CrLf);
        d.set_caret(4, false);
        d.insert_newline(EditOptions::default());
        assert_eq!(d.text().to_vec(), b"\tfoo\r\n\t");
        d.insert_text("a\nb");
        assert_eq!(d.text().to_vec(), b"\tfoo\r\n\ta\r\nb");
    }

    #[test]
    fn indent_and_outdent_lines() {
        let mut d = doc("a\nb\nc");
        d.set_selection(Selection { anchor: 0, head: 3 });
        let opts = EditOptions { insert_spaces: true, tab_width: 2, auto_indent: true };
        d.insert_tab(opts);
        assert_eq!(content(&d), "  a\n  b\nc");
        d.outdent_lines(opts);
        assert_eq!(content(&d), "a\nb\nc");
        d.undo();
        d.undo();
        assert_eq!(content(&d), "a\nb\nc");
    }

    #[test]
    fn find_and_replace_all() {
        let mut d = doc("cat dog cat");
        let q = SearchQuery::new("cat", true);
        assert!(d.find(&q, true));
        assert_eq!(d.selection().range(), 0..3);
        assert!(d.find(&q, true));
        assert_eq!(d.selection().range(), 8..11);
        assert!(d.find(&q, true), "wraps around");
        assert_eq!(d.selection().range(), 0..3);
        assert_eq!(d.replace_all(&q, "bird"), 2);
        assert_eq!(content(&d), "bird dog bird");
        d.undo();
        assert_eq!(content(&d), "cat dog cat", "replace all is one undo step");
    }

    #[test]
    fn line_ending_conversion() {
        let mut d = doc("a\r\nb\nc");
        assert_eq!(d.convert_line_endings(LineEnding::CrLf), 1);
        assert_eq!(content(&d), "a\r\nb\r\nc");
        assert_eq!(d.convert_line_endings(LineEnding::Lf), 2);
        assert_eq!(content(&d), "a\nb\nc");
        d.undo();
        assert_eq!(content(&d), "a\r\nb\r\nc");
    }

    #[test]
    fn read_only_blocks_edits() {
        let mut d = doc("abc");
        d.read_only = true;
        d.insert_text("x");
        d.select_all();
        d.delete_selection();
        assert_eq!(content(&d), "abc");
        assert!(!d.is_modified());
    }

    #[test]
    fn caret_line_col_counts_wide_chars() {
        let mut d = doc("x\nあい\tz");
        d.set_caret(d.len(), false);
        assert_eq!(d.caret_line_col(4), (1, 9));
    }
}

//! Piece table text buffer.
//!
//! The original file content is never copied or modified: it stays in its
//! source (typically a memory-mapped file), and edits only append to a small
//! "add" buffer and rearrange a list of pieces pointing into both. Opening a
//! huge file is therefore O(1) in memory (besides the sparse line index), and
//! the OS pages in only the parts that are actually displayed or searched.

use std::ops::Range;

use super::line_index::{BlockLineIndex, count_newlines};

/// Which buffer a piece points into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Src {
    Original,
    Add,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    src: Src,
    start: usize,
    len: usize,
    /// Number of `\n` inside the piece, cached for line lookups.
    newlines: usize,
}

/// One replacement in a batch passed to [`PieceTable::apply`]: the bytes in
/// `range` (in pre-edit coordinates) are replaced by `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit<'a> {
    pub range: Range<usize>,
    pub text: &'a [u8],
}

/// A text buffer over an immutable original source `S` (an in-memory vector,
/// a memory-mapped file, ...) plus an append-only buffer for inserted text.
#[derive(Debug)]
pub struct PieceTable<S> {
    original: S,
    original_index: BlockLineIndex,
    add: Vec<u8>,
    add_index: BlockLineIndex,
    pieces: Vec<Piece>,
    /// `byte_starts[i]` = document offset of piece `i`; one extra entry = total length.
    byte_starts: Vec<usize>,
    /// `nl_starts[i]` = newlines before piece `i`; one extra entry = total newlines.
    nl_starts: Vec<usize>,
}

impl<S: AsRef<[u8]>> PieceTable<S> {
    /// Creates a table over `original`, building its line index synchronously.
    pub fn new(original: S) -> Self {
        let index = BlockLineIndex::build(original.as_ref());
        Self::with_index(original, index)
    }

    /// Creates a table from a source whose complete index was built beforehand
    /// (e.g. on a background thread while the file was loading).
    pub fn with_index(original: S, original_index: BlockLineIndex) -> Self {
        let bytes = original.as_ref();
        let pieces = if bytes.is_empty() {
            Vec::new()
        } else {
            vec![Piece {
                src: Src::Original,
                start: 0,
                len: bytes.len(),
                newlines: original_index.newlines_before(bytes, bytes.len()),
            }]
        };
        let mut table = Self {
            original,
            original_index,
            add: Vec::new(),
            add_index: BlockLineIndex::new(),
            pieces,
            byte_starts: Vec::new(),
            nl_starts: Vec::new(),
        };
        table.rebuild_prefix();
        table
    }

    /// Replaces the original source with `original`, whose content must equal
    /// the current text (used after saving, to point the buffer at the saved
    /// file). The add buffer is cleared.
    pub fn rebase(&mut self, original: S, original_index: BlockLineIndex) {
        debug_assert_eq!(original.as_ref().len(), self.len());
        *self = Self::with_index(original, original_index);
    }

    /// The original source the table was created from.
    pub fn original(&self) -> &S {
        &self.original
    }

    /// Total length in bytes.
    #[inline]
    pub fn len(&self) -> usize {
        *self.byte_starts.last().expect("prefix is never empty")
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of `\n` bytes in the text.
    #[inline]
    pub fn newline_count(&self) -> usize {
        *self.nl_starts.last().expect("prefix is never empty")
    }

    /// Number of lines (a trailing newline starts a final, empty line).
    #[inline]
    pub fn line_count(&self) -> usize {
        self.newline_count() + 1
    }

    /// Number of pieces; exposed for diagnostics and tests.
    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }

    /// Is the original source still referenced unchanged as a single piece?
    pub fn is_pristine(&self) -> bool {
        match self.pieces.as_slice() {
            [] => self.original.as_ref().is_empty(),
            [p] => p.src == Src::Original && p.start == 0 && p.len == self.original.as_ref().len(),
            _ => false,
        }
    }

    #[inline]
    fn src_bytes(&self, src: Src) -> &[u8] {
        match src {
            Src::Original => self.original.as_ref(),
            Src::Add => &self.add,
        }
    }

    #[inline]
    fn src_index(&self, src: Src) -> &BlockLineIndex {
        match src {
            Src::Original => &self.original_index,
            Src::Add => &self.add_index,
        }
    }

    fn newlines_in_src(&self, src: Src, start: usize, len: usize) -> usize {
        self.src_index(src).newlines_in(self.src_bytes(src), start, start + len)
    }

    fn rebuild_prefix(&mut self) {
        self.byte_starts.clear();
        self.nl_starts.clear();
        let (mut bytes, mut nls) = (0, 0);
        for p in &self.pieces {
            self.byte_starts.push(bytes);
            self.nl_starts.push(nls);
            bytes += p.len;
            nls += p.newlines;
        }
        self.byte_starts.push(bytes);
        self.nl_starts.push(nls);
    }

    /// Index of the piece containing `pos`, and the offset inside it.
    /// `pos == len()` maps to the end of the last piece.
    fn locate(&self, pos: usize) -> Option<(usize, usize)> {
        if self.pieces.is_empty() {
            return None;
        }
        let i = (self.byte_starts.partition_point(|&s| s <= pos) - 1).min(self.pieces.len() - 1);
        Some((i, pos - self.byte_starts[i]))
    }

    /// Byte offset where line `line` (0-based) starts; clamped to `len()`.
    pub fn line_start(&self, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        let n = line - 1; // ordinal of the newline that ends the previous line
        if n >= self.newline_count() {
            return self.len();
        }
        let i = self.nl_starts.partition_point(|&c| c <= n) - 1;
        let p = self.pieces[i];
        let bytes = self.src_bytes(p.src);
        let index = self.src_index(p.src);
        let ordinal = index.newlines_before(bytes, p.start) + (n - self.nl_starts[i]);
        let nl = index.nth_newline(bytes, ordinal).expect("newline counted in piece must exist");
        self.byte_starts[i] + (nl - p.start) + 1
    }

    /// Byte range of line `line`, excluding its `\n` (but including a `\r`).
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.line_start(line);
        let end = if line + 1 < self.line_count() { self.line_start(line + 1) - 1 } else { self.len() };
        start..end
    }

    /// Line number (0-based) containing byte offset `pos`.
    pub fn line_of(&self, pos: usize) -> usize {
        let Some((i, off)) = self.locate(pos.min(self.len())) else {
            return 0;
        };
        let p = self.pieces[i];
        self.nl_starts[i] + self.newlines_in_src(p.src, p.start, off)
    }

    /// Byte at `pos`, if in range.
    pub fn byte_at(&self, pos: usize) -> Option<u8> {
        if pos >= self.len() {
            return None;
        }
        let (i, off) = self.locate(pos)?;
        let p = self.pieces[i];
        Some(self.src_bytes(p.src)[p.start + off])
    }

    /// Iterates over the contiguous slices making up `range`.
    pub fn chunks(&self, range: Range<usize>) -> Chunks<'_, S> {
        let end = range.end.min(self.len());
        let start = range.start.min(end);
        let (piece, offset) = self.locate(start).unwrap_or((0, 0));
        Chunks { table: self, piece, offset, remaining: end - start }
    }

    /// Appends the bytes of `range` to `out`.
    pub fn read_into(&self, range: Range<usize>, out: &mut Vec<u8>) {
        for chunk in self.chunks(range) {
            out.extend_from_slice(chunk);
        }
    }

    /// Copies the bytes of `range` into a new vector.
    pub fn read(&self, range: Range<usize>) -> Vec<u8> {
        let mut out = Vec::with_capacity(range.len().min(self.len()));
        self.read_into(range, &mut out);
        out
    }

    /// Copies the whole text; intended for tests and small documents.
    pub fn to_vec(&self) -> Vec<u8> {
        self.read(0..self.len())
    }

    /// Applies a batch of edits in a single pass over the piece list.
    ///
    /// Edits use pre-edit coordinates and must be sorted and non-overlapping.
    /// Cost is O(pieces + edits + inserted bytes), independent of document
    /// size, so "replace all" with thousands of hits stays fast.
    pub fn apply(&mut self, edits: &[Edit<'_>]) {
        if edits.is_empty() {
            return;
        }
        let len = self.len();
        let old = std::mem::take(&mut self.pieces);
        let mut cursor = Cursor { piece: 0, offset: 0, pos: 0 };
        let mut new = Vec::with_capacity(old.len() + edits.len() * 2);

        for edit in edits {
            assert!(
                edit.range.start >= cursor.pos && edit.range.start <= edit.range.end && edit.range.end <= len,
                "edits must be sorted, non-overlapping and in bounds"
            );
            self.copy_pieces(&old, &mut cursor, edit.range.start, &mut new);
            Self::skip_pieces(&old, &mut cursor, edit.range.end);
            if !edit.text.is_empty() {
                let start = self.add.len();
                self.add.extend_from_slice(edit.text);
                self.add_index.extend_to(&self.add, usize::MAX);
                push_merged(&mut new, Piece { src: Src::Add, start, len: edit.text.len(), newlines: count_newlines(edit.text) });
            }
        }
        self.copy_pieces(&old, &mut cursor, len, &mut new);
        self.pieces = new;
        self.rebuild_prefix();
    }

    /// Replaces `range` with `text`.
    pub fn replace(&mut self, range: Range<usize>, text: &[u8]) {
        self.apply(&[Edit { range, text }]);
    }

    pub fn insert(&mut self, pos: usize, text: &[u8]) {
        self.replace(pos..pos, text);
    }

    pub fn delete(&mut self, range: Range<usize>) {
        self.replace(range, b"");
    }

    /// Copies (parts of) pieces from `cursor` up to document offset `target`.
    fn copy_pieces(&self, old: &[Piece], cursor: &mut Cursor, target: usize, out: &mut Vec<Piece>) {
        while cursor.pos < target {
            let p = old[cursor.piece];
            let take = (p.len - cursor.offset).min(target - cursor.pos);
            let newlines = if cursor.offset == 0 && take == p.len {
                p.newlines
            } else {
                self.newlines_in_src(p.src, p.start + cursor.offset, take)
            };
            push_merged(out, Piece { src: p.src, start: p.start + cursor.offset, len: take, newlines });
            cursor.advance(old, take);
        }
    }

    fn skip_pieces(old: &[Piece], cursor: &mut Cursor, target: usize) {
        while cursor.pos < target {
            let p = old[cursor.piece];
            let take = (p.len - cursor.offset).min(target - cursor.pos);
            cursor.advance(old, take);
        }
    }
}

/// Position while walking the old piece list in [`PieceTable::apply`].
struct Cursor {
    piece: usize,
    offset: usize,
    pos: usize,
}

impl Cursor {
    fn advance(&mut self, pieces: &[Piece], n: usize) {
        self.offset += n;
        self.pos += n;
        if self.offset == pieces[self.piece].len {
            self.piece += 1;
            self.offset = 0;
        }
    }
}

/// Pushes `piece`, merging it into the previous one when they are adjacent in
/// the same source. This keeps typing from fragmenting the piece list.
fn push_merged(out: &mut Vec<Piece>, piece: Piece) {
    if piece.len == 0 {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.src == piece.src
        && last.start + last.len == piece.start
    {
        last.len += piece.len;
        last.newlines += piece.newlines;
        return;
    }
    out.push(piece);
}

/// Iterator returned by [`PieceTable::chunks`].
pub struct Chunks<'a, S> {
    table: &'a PieceTable<S>,
    piece: usize,
    offset: usize,
    remaining: usize,
}

impl<'a, S: AsRef<[u8]>> Iterator for Chunks<'a, S> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        if self.remaining == 0 {
            return None;
        }
        let p = self.table.pieces[self.piece];
        let take = (p.len - self.offset).min(self.remaining);
        let start = p.start + self.offset;
        let slice = &self.table.src_bytes(p.src)[start..start + take];
        self.remaining -= take;
        self.piece += 1;
        self.offset = 0;
        Some(slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::line_index::BLOCK_SIZE;

    /// Reference model: a plain byte vector.
    fn lines_of(bytes: &[u8]) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut start = 0;
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                out.push(start..i);
                start = i + 1;
            }
        }
        out.push(start..bytes.len());
        out
    }

    fn check_consistency(table: &PieceTable<Vec<u8>>, model: &[u8]) {
        assert_eq!(table.to_vec(), model);
        assert_eq!(table.len(), model.len());
        let lines = lines_of(model);
        assert_eq!(table.line_count(), lines.len());
        for (i, r) in lines.iter().enumerate() {
            assert_eq!(table.line_range(i), *r, "line {i}");
            assert_eq!(table.line_of(r.start), i);
            assert_eq!(table.line_of(r.end), i);
        }
    }

    #[test]
    fn empty_table() {
        let t = PieceTable::new(Vec::new());
        assert_eq!(t.len(), 0);
        assert_eq!(t.line_count(), 1);
        assert_eq!(t.line_range(0), 0..0);
        assert_eq!(t.line_of(0), 0);
        assert!(t.is_pristine());
    }

    #[test]
    fn edits_match_model() {
        let mut model = b"hello\nworld\n\nfoo".to_vec();
        let mut t = PieceTable::new(model.clone());
        check_consistency(&t, &model);

        let ops: &[(Range<usize>, &[u8])] = &[(5..5, b", there"), (0..0, b"\n"), (3..9, b""), (2..2, b"a\nb\nc"), (0..3, b"XYZ")];
        for (range, text) in ops {
            t.replace(range.clone(), text);
            model.splice(range.clone(), text.iter().copied());
            check_consistency(&t, &model);
        }
        // Delete everything, then type again.
        let len = t.len();
        t.delete(0..len);
        model.clear();
        check_consistency(&t, &model);
        t.insert(0, b"x\ny");
        model.extend_from_slice(b"x\ny");
        check_consistency(&t, &model);
    }

    #[test]
    fn sequential_typing_does_not_fragment() {
        let mut t = PieceTable::new(b"abc".to_vec());
        for (i, c) in b"hello world".iter().enumerate() {
            t.insert(1 + i, &[*c]);
        }
        assert_eq!(t.to_vec(), b"ahello worldbc");
        assert_eq!(t.piece_count(), 3);
    }

    #[test]
    fn batch_edits_match_sequential_edits() {
        let original = b"one two one three one\none".to_vec();
        let mut t = PieceTable::new(original.clone());
        t.apply(&[
            Edit { range: 0..3, text: b"1" },
            Edit { range: 8..11, text: b"ONE!" },
            Edit { range: 18..21, text: b"" },
            Edit { range: 22..25, text: b"1\n" },
        ]);
        assert_eq!(t.to_vec(), b"1 two ONE! three \n1\n");
        check_consistency(&t, b"1 two ONE! three \n1\n");
    }

    #[test]
    fn large_original_with_edits_across_blocks() {
        let mut model: Vec<u8> =
            (0..BLOCK_SIZE * 3 + 500).map(|i| if i % 37 == 0 { b'\n' } else { b'a' + (i % 26) as u8 }).collect();
        let mut t = PieceTable::new(model.clone());
        let ops: Vec<(Range<usize>, Vec<u8>)> = vec![
            (BLOCK_SIZE - 3..BLOCK_SIZE + 3, b"<<\n>>".to_vec()),
            (10..BLOCK_SIZE * 2, Vec::new()),
            (5..5, vec![b'\n'; 1000]),
        ];
        for (range, text) in ops {
            t.replace(range.clone(), &text);
            model.splice(range, text);
            check_consistency(&t, &model);
        }
    }

    #[test]
    fn rebase_resets_pieces() {
        let mut t = PieceTable::new(b"abc".to_vec());
        t.insert(3, b"\ndef");
        assert!(!t.is_pristine());
        let content = t.to_vec();
        let index = BlockLineIndex::build(&content);
        t.rebase(content, index);
        assert!(t.is_pristine());
        assert_eq!(t.to_vec(), b"abc\ndef");
        assert_eq!(t.line_count(), 2);
    }

    #[test]
    fn chunks_cover_requested_range() {
        let mut t = PieceTable::new(b"0123456789".to_vec());
        t.insert(5, b"abc");
        let got: Vec<u8> = t.chunks(3..9).flatten().copied().collect();
        assert_eq!(got, b"34abc5");
        assert_eq!(t.byte_at(5), Some(b'a'));
        assert_eq!(t.byte_at(13), None);
    }
}

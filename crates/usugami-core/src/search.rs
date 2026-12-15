//! Plain-text search over a [`PieceTable`] without materialising the document.
//!
//! The text is scanned through a fixed-size window, so searching a file of
//! several gigabytes needs only about one window of extra memory.

use std::ops::Range;

use memchr::memmem;

use crate::text::PieceTable;

/// Size of the window copied out of the buffer per search step.
const WINDOW: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    pub needle: String,
    /// When `false`, ASCII letters match regardless of case.
    /// (Case folding for non-ASCII scripts is not supported.)
    pub case_sensitive: bool,
}

impl SearchQuery {
    pub fn new(needle: impl Into<String>, case_sensitive: bool) -> Self {
        Self { needle: needle.into(), case_sensitive }
    }

    fn pattern(&self) -> Vec<u8> {
        if self.case_sensitive { self.needle.as_bytes().to_vec() } else { self.needle.as_bytes().to_ascii_lowercase() }
    }

    fn normalise(&self, window: &mut [u8]) {
        if !self.case_sensitive {
            window.make_ascii_lowercase();
        }
    }
}

/// First match starting at or after `from`.
pub fn find_next<S: AsRef<[u8]>>(text: &PieceTable<S>, query: &SearchQuery, from: usize) -> Option<Range<usize>> {
    let pattern = query.pattern();
    if pattern.is_empty() {
        return None;
    }
    let finder = memmem::Finder::new(&pattern);
    let mut window = Vec::with_capacity(WINDOW + pattern.len());
    let mut start = from;
    while start + pattern.len() <= text.len() {
        // Overlap windows by `pattern.len() - 1` bytes so matches spanning a
        // window boundary are found.
        let end = (start + WINDOW + pattern.len() - 1).min(text.len());
        window.clear();
        text.read_into(start..end, &mut window);
        query.normalise(&mut window);
        if let Some(i) = finder.find(&window) {
            return Some(start + i..start + i + pattern.len());
        }
        start += WINDOW;
    }
    None
}

/// Last match ending at or before `before`.
pub fn find_prev<S: AsRef<[u8]>>(text: &PieceTable<S>, query: &SearchQuery, before: usize) -> Option<Range<usize>> {
    let pattern = query.pattern();
    if pattern.is_empty() {
        return None;
    }
    let finder = memmem::FinderRev::new(&pattern);
    let mut window = Vec::with_capacity(WINDOW + pattern.len());
    let mut end = before.min(text.len());
    while end >= pattern.len() {
        let start = end.saturating_sub(WINDOW + pattern.len() - 1);
        window.clear();
        text.read_into(start..end, &mut window);
        query.normalise(&mut window);
        if let Some(i) = finder.rfind(&window) {
            return Some(start + i..start + i + pattern.len());
        }
        if start == 0 {
            break;
        }
        end = start + pattern.len() - 1;
    }
    None
}

/// All non-overlapping matches in document order, at most `limit` of them.
pub fn find_all<S: AsRef<[u8]>>(text: &PieceTable<S>, query: &SearchQuery, limit: usize) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while out.len() < limit {
        match find_next(text, query, from) {
            Some(r) => {
                from = r.end;
                out.push(r);
            }
            None => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(s: &str) -> PieceTable<Vec<u8>> {
        PieceTable::new(s.as_bytes().to_vec())
    }

    #[test]
    fn finds_forward_and_backward() {
        let t = table("abc ABC abc");
        let q = SearchQuery::new("abc", true);
        assert_eq!(find_next(&t, &q, 0), Some(0..3));
        assert_eq!(find_next(&t, &q, 1), Some(8..11));
        assert_eq!(find_next(&t, &q, 9), None);
        assert_eq!(find_prev(&t, &q, 11), Some(8..11));
        assert_eq!(find_prev(&t, &q, 10), Some(0..3));
        assert_eq!(find_prev(&t, &q, 2), None);
    }

    #[test]
    fn case_insensitive_ascii() {
        let t = table("abc ABC");
        let q = SearchQuery::new("aBc", false);
        assert_eq!(find_all(&t, &q, 10), vec![0..3, 4..7]);
    }

    #[test]
    fn matches_across_pieces_and_windows() {
        let mut bytes = vec![b'.'; WINDOW * 2 + 10];
        bytes[WINDOW - 2..WINDOW + 2].copy_from_slice(b"needle"[..4].as_ref());
        let mut t = PieceTable::new(bytes);
        // Split the match across a piece boundary as well.
        t.insert(WINDOW + 2, b"le");
        let q = SearchQuery::new("needle", true);
        assert_eq!(find_next(&t, &q, 0), Some(WINDOW - 2..WINDOW + 4));
        assert_eq!(find_prev(&t, &q, t.len()), Some(WINDOW - 2..WINDOW + 4));
    }

    #[test]
    fn japanese_text() {
        let t = table("今日は良い天気。明日も良い天気。");
        let q = SearchQuery::new("天気", true);
        assert_eq!(find_all(&t, &q, 10).len(), 2);
    }
}

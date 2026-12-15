//! Conversion of raw line bytes into displayable text.
//!
//! The buffer stores raw bytes (which may contain invalid UTF-8, tabs and
//! control characters); the view needs a `String` plus a way to map between
//! byte offsets and positions in that string. Tabs are expanded to spaces so
//! that tab stops line up regardless of the renderer.

use unicode_width::UnicodeWidthChar;

/// Lines longer than this are shown truncated. Laying out megabytes of a
/// single line (minified JSON, logs without breaks) every frame would freeze
/// the UI; the full content is still kept, searched and saved.
pub const MAX_DISPLAY_LINE_BYTES: usize = 32 * 1024;

/// A line prepared for display.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisplayLine {
    /// Text to render (tabs expanded, control characters made visible).
    pub text: String,
    /// For each `char` of `text`: byte offset of its source byte(s) in the line.
    /// Has one extra entry for the end of the line.
    char_bytes: Vec<usize>,
    /// For each `char` of `text`: visual column (wide CJK characters count 2).
    /// Has one extra entry for the end of the line.
    char_cols: Vec<usize>,
    /// Whether the source line was longer than [`MAX_DISPLAY_LINE_BYTES`].
    pub truncated: bool,
}

impl DisplayLine {
    /// Builds the display form of `bytes` (one line, without its line break).
    pub fn new(bytes: &[u8], tab_width: usize) -> Self {
        let truncated = bytes.len() > MAX_DISPLAY_LINE_BYTES;
        let bytes = if truncated { &bytes[..MAX_DISPLAY_LINE_BYTES] } else { bytes };
        let tab_width = tab_width.max(1);

        let mut line = DisplayLine {
            text: String::with_capacity(bytes.len()),
            char_bytes: Vec::with_capacity(bytes.len() + 1),
            char_cols: Vec::with_capacity(bytes.len() + 1),
            truncated,
        };
        let mut col = 0;
        let mut byte = 0;
        for chunk in bytes.utf8_chunks() {
            for c in chunk.valid().chars() {
                match c {
                    '\t' => {
                        let spaces = tab_width - col % tab_width;
                        for _ in 0..spaces {
                            line.push(' ', byte, col);
                            col += 1;
                        }
                    }
                    c if (c as u32) < 0x20 || c == '\u{7f}' => {
                        // Control Pictures block: U+2400 + code (DEL -> U+2421).
                        let shown = if c == '\u{7f}' { '\u{2421}' } else { char::from_u32(0x2400 + c as u32).unwrap_or('?') };
                        line.push(shown, byte, col);
                        col += 1;
                    }
                    c => {
                        line.push(c, byte, col);
                        col += c.width().unwrap_or(0).max(1);
                    }
                }
                byte += c.len_utf8();
            }
            for _ in chunk.invalid() {
                line.push('\u{FFFD}', byte, col);
                col += 1;
                byte += 1;
            }
        }
        line.char_bytes.push(byte);
        line.char_cols.push(col);
        line
    }

    fn push(&mut self, c: char, byte: usize, col: usize) {
        self.text.push(c);
        self.char_bytes.push(byte);
        self.char_cols.push(col);
    }

    /// Number of `char`s in [`Self::text`].
    pub fn char_len(&self) -> usize {
        self.char_bytes.len() - 1
    }

    /// Visual width of the line in columns.
    pub fn width_cols(&self) -> usize {
        *self.char_cols.last().expect("never empty")
    }

    /// Byte length of the source covered by this display line.
    pub fn byte_len(&self) -> usize {
        *self.char_bytes.last().expect("never empty")
    }

    /// Char index in [`Self::text`] at which the caret for byte offset `byte`
    /// is drawn. Offsets past a truncated line map to its end.
    pub fn char_of_byte(&self, byte: usize) -> usize {
        self.char_bytes.partition_point(|&b| b < byte).min(self.char_len())
    }

    /// Byte offset for a caret placed before char `index` of [`Self::text`].
    /// A caret inside an expanded tab snaps to the nearer side of the tab.
    pub fn byte_of_char(&self, index: usize) -> usize {
        let index = index.min(self.char_len());
        let byte = self.char_bytes[index];
        if index > 0 && self.char_bytes[index - 1] == byte {
            // Inside an expanded tab: find the tab's extent.
            let first = self.char_bytes[..index].partition_point(|&b| b < byte);
            let last = self.char_bytes.partition_point(|&b| b <= byte);
            if index - first <= last - index {
                return byte;
            }
            return self.char_bytes[last.min(self.char_len())];
        }
        byte
    }

    /// Visual column of byte offset `byte`.
    pub fn col_of_byte(&self, byte: usize) -> usize {
        self.char_cols[self.char_of_byte(byte)]
    }

    /// Byte offset of the caret position nearest to visual column `col`.
    pub fn byte_of_col(&self, col: usize) -> usize {
        let i = self.char_cols.partition_point(|&c| c < col).min(self.char_len());
        // Choose between i-1 and i, whichever column is closer.
        if i > 0 && col - self.char_cols[i - 1] <= self.char_cols[i].saturating_sub(col) {
            self.byte_of_char(i - 1)
        } else {
            self.byte_of_char(i)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_maps_one_to_one() {
        let l = DisplayLine::new(b"abc", 4);
        assert_eq!(l.text, "abc");
        assert_eq!(l.char_of_byte(2), 2);
        assert_eq!(l.byte_of_char(3), 3);
        assert_eq!(l.width_cols(), 3);
    }

    #[test]
    fn tabs_expand_to_stops() {
        let l = DisplayLine::new(b"a\tb", 4);
        assert_eq!(l.text, "a   b");
        assert_eq!(l.char_of_byte(1), 1); // before tab
        assert_eq!(l.char_of_byte(2), 4); // after tab
        assert_eq!(l.byte_of_char(2), 1); // nearer the start of the tab
        assert_eq!(l.byte_of_char(3), 2); // nearer the end of the tab
        assert_eq!(l.col_of_byte(2), 4);
    }

    #[test]
    fn wide_chars_take_two_columns() {
        let l = DisplayLine::new("あa\tb".as_bytes(), 4);
        assert_eq!(l.text, "あa b");
        assert_eq!(l.col_of_byte(3), 2); // after あ
        assert_eq!(l.col_of_byte(5), 4); // after tab
        assert_eq!(l.byte_of_col(1), 0); // ties go to the earlier position
        assert_eq!(l.byte_of_col(2), 3);
    }

    #[test]
    fn invalid_utf8_and_controls_are_visible() {
        let l = DisplayLine::new(b"a\xffb\x00\r", 4);
        assert_eq!(l.text, "a\u{FFFD}b\u{2400}\u{240D}");
        assert_eq!(l.char_of_byte(2), 2);
        assert_eq!(l.byte_len(), 5);
    }

    #[test]
    fn long_lines_are_truncated() {
        let bytes = vec![b'x'; MAX_DISPLAY_LINE_BYTES + 10];
        let l = DisplayLine::new(&bytes, 4);
        assert!(l.truncated);
        assert_eq!(l.char_len(), MAX_DISPLAY_LINE_BYTES);
        assert_eq!(l.char_of_byte(MAX_DISPLAY_LINE_BYTES + 5), MAX_DISPLAY_LINE_BYTES);
    }
}

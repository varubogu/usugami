//! Character encodings and line endings.
//!
//! Documents are always held as UTF-8 internally. UTF-8 files are used as-is
//! (which allows memory-mapping them); other encodings are decoded on load and
//! encoded again on save.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TextEncoding {
    Utf8,
    /// UTF-8 with a byte order mark.
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    ShiftJis,
    EucJp,
}

impl TextEncoding {
    pub const ALL: [TextEncoding; 6] = [
        TextEncoding::Utf8,
        TextEncoding::Utf8Bom,
        TextEncoding::ShiftJis,
        TextEncoding::EucJp,
        TextEncoding::Utf16Le,
        TextEncoding::Utf16Be,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TextEncoding::Utf8 => "UTF-8",
            TextEncoding::Utf8Bom => "UTF-8 (BOM)",
            TextEncoding::Utf16Le => "UTF-16LE",
            TextEncoding::Utf16Be => "UTF-16BE",
            TextEncoding::ShiftJis => "Shift_JIS",
            TextEncoding::EucJp => "EUC-JP",
        }
    }

    /// Whether the file bytes (after the BOM) are already the internal UTF-8.
    pub fn is_utf8(self) -> bool {
        matches!(self, TextEncoding::Utf8 | TextEncoding::Utf8Bom)
    }

    /// The byte order mark written in front of the content, if any.
    pub fn bom(self) -> &'static [u8] {
        match self {
            TextEncoding::Utf8Bom => b"\xEF\xBB\xBF",
            TextEncoding::Utf16Le => b"\xFF\xFE",
            TextEncoding::Utf16Be => b"\xFE\xFF",
            _ => b"",
        }
    }

    fn codec(self) -> &'static encoding_rs::Encoding {
        match self {
            TextEncoding::Utf8 | TextEncoding::Utf8Bom => encoding_rs::UTF_8,
            TextEncoding::Utf16Le => encoding_rs::UTF_16LE,
            TextEncoding::Utf16Be => encoding_rs::UTF_16BE,
            TextEncoding::ShiftJis => encoding_rs::SHIFT_JIS,
            TextEncoding::EucJp => encoding_rs::EUC_JP,
        }
    }
}

/// Guesses the encoding from the first bytes of a file.
///
/// BOMs win; otherwise valid UTF-8 is preferred, then Shift_JIS and EUC-JP if
/// they decode without errors. Undecidable input falls back to UTF-8, which
/// is displayed with replacement characters but saved byte-for-byte.
pub fn detect(sample: &[u8]) -> TextEncoding {
    if sample.starts_with(b"\xEF\xBB\xBF") {
        return TextEncoding::Utf8Bom;
    }
    if sample.starts_with(b"\xFF\xFE") {
        return TextEncoding::Utf16Le;
    }
    if sample.starts_with(b"\xFE\xFF") {
        return TextEncoding::Utf16Be;
    }
    if is_utf8_prefix(sample) {
        return TextEncoding::Utf8;
    }
    for candidate in [TextEncoding::ShiftJis, TextEncoding::EucJp] {
        let (_, had_errors) = candidate.codec().decode_without_bom_handling(trim_partial_tail(sample));
        if !had_errors {
            return candidate;
        }
    }
    TextEncoding::Utf8
}

/// Is `sample` valid UTF-8, allowing a multi-byte sequence cut off at the end?
fn is_utf8_prefix(sample: &[u8]) -> bool {
    match std::str::from_utf8(sample) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && sample.len() - e.valid_up_to() < 4,
    }
}

/// Drops a possibly cut-off double-byte character at the end of a sample.
fn trim_partial_tail(sample: &[u8]) -> &[u8] {
    match sample.last() {
        Some(&b) if b >= 0x80 => &sample[..sample.len() - 1],
        _ => sample,
    }
}

/// Decodes file bytes (including any BOM) to UTF-8.
/// Returns the text and whether malformed sequences were replaced.
pub fn decode(bytes: &[u8], encoding: TextEncoding) -> (String, bool) {
    let body = bytes.strip_prefix(encoding.bom()).unwrap_or(bytes);
    let (text, had_errors) = encoding.codec().decode_without_bom_handling(body);
    (text.into_owned(), had_errors)
}

/// Encodes UTF-8 text for writing, including the BOM.
/// Returns the bytes and whether some characters were not representable
/// (they are written as HTML numeric references by `encoding_rs`).
pub fn encode(text: &str, encoding: TextEncoding) -> (Vec<u8>, bool) {
    let mut out = encoding.bom().to_vec();
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
            out.extend_from_slice(text.as_bytes());
            (out, false)
        }
        // encoding_rs only decodes UTF-16, so encode it by hand.
        TextEncoding::Utf16Le => {
            out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            (out, false)
        }
        TextEncoding::Utf16Be => {
            out.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
            (out, false)
        }
        TextEncoding::ShiftJis | TextEncoding::EucJp => {
            let (bytes, _, unmappable) = encoding.codec().encode(text);
            out.extend_from_slice(&bytes);
            (out, unmappable)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
        }
    }

    /// The conventional line ending of the platform this binary was built for.
    pub fn platform_default() -> Self {
        if cfg!(windows) { LineEnding::CrLf } else { LineEnding::Lf }
    }

    /// Detects the line ending from the first line break in `sample`.
    pub fn detect(sample: &[u8]) -> Option<Self> {
        let i = memchr::memchr(b'\n', sample)?;
        Some(if i > 0 && sample[i - 1] == b'\r' { LineEnding::CrLf } else { LineEnding::Lf })
    }

    /// Converts any `\r\n` / `\n` / lone `\r` in `text` to this line ending.
    pub fn normalise(self, text: &str) -> String {
        let unified = text.replace("\r\n", "\n").replace('\r', "\n");
        match self {
            LineEnding::Lf => unified,
            LineEnding::CrLf => unified.replace('\n', "\r\n"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_boms_and_utf8() {
        assert_eq!(detect(b"\xEF\xBB\xBFabc"), TextEncoding::Utf8Bom);
        assert_eq!(detect(b"\xFF\xFEa\0"), TextEncoding::Utf16Le);
        assert_eq!(detect("日本語".as_bytes()), TextEncoding::Utf8);
        // A sample cut in the middle of a UTF-8 sequence is still UTF-8.
        assert_eq!(detect(&"日本語".as_bytes()[..4]), TextEncoding::Utf8);
        assert_eq!(detect(b"plain ascii"), TextEncoding::Utf8);
    }

    #[test]
    fn detects_and_round_trips_shift_jis() {
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("こんにちは、世界");
        assert_eq!(detect(&sjis), TextEncoding::ShiftJis);
        let (text, errors) = decode(&sjis, TextEncoding::ShiftJis);
        assert!(!errors);
        assert_eq!(text, "こんにちは、世界");
        let (bytes, unmappable) = encode(&text, TextEncoding::ShiftJis);
        assert!(!unmappable);
        assert_eq!(bytes, sjis.as_ref());
    }

    #[test]
    fn utf16_round_trip() {
        for enc in [TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
            let (bytes, _) = encode("aあ\n", enc);
            assert_eq!(detect(&bytes), enc);
            assert_eq!(decode(&bytes, enc).0, "aあ\n");
        }
    }

    #[test]
    fn line_endings() {
        assert_eq!(LineEnding::detect(b"a\r\nb\n"), Some(LineEnding::CrLf));
        assert_eq!(LineEnding::detect(b"a\nb\r\n"), Some(LineEnding::Lf));
        assert_eq!(LineEnding::detect(b"ab"), None);
        assert_eq!(LineEnding::CrLf.normalise("a\nb\r\nc\rd"), "a\r\nb\r\nc\r\nd");
        assert_eq!(LineEnding::Lf.normalise("a\r\nb"), "a\nb");
    }
}

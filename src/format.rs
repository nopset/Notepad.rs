//! How text is stored in a file: encoding and line endings.
//!
//! Opening and saving a file without editing it must give back the same bytes.

use encoding_rs::WINDOWS_1252;
use memchr::memchr_iter;
use ropey::Rope;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    io::{self, Write},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// Windows-1252. Every byte is valid in it, so it is also the fallback.
    Ansi,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineEnding {
    #[default]
    CrLf,
    Lf,
    Cr,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CrLf => "\r\n",
            Self::Lf => "\n",
            Self::Cr => "\r",
        }
    }
}

/// Counts the line endings of a text that comes in parts.
#[derive(Clone, Copy, Debug, Default)]
pub struct LineEndings {
    pairs: usize,
    feeds: usize,
    returns: usize,
    after_return: bool,
}

impl LineEndings {
    pub fn see(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let Some(last) = bytes.last() else { return };
        // Files have one kind of line ending, nearly always, so one of these finds nothing.
        let mut pairs = 0;
        for at in memchr_iter(b'\r', bytes) {
            pairs += usize::from(bytes.get(at + 1) == Some(&b'\n'));
            self.returns += 1;
        }
        if self.after_return && bytes[0] == b'\n' {
            pairs += 1;
        }
        self.returns -= pairs;
        self.pairs += pairs;
        self.feeds += memchr_iter(b'\n', bytes).count() - pairs;
        self.after_return = *last == b'\r';
    }

    /// With the ones of the text that comes next, which does not start inside a pair.
    pub fn and(self, next: Self) -> Self {
        Self {
            pairs: self.pairs + next.pairs,
            feeds: self.feeds + next.feeds,
            returns: self.returns + next.returns,
            after_return: next.after_return,
        }
    }

    /// The most common one, used for new lines. CRLF when there is none.
    pub fn most(self) -> LineEnding {
        if self.pairs >= self.feeds && self.pairs >= self.returns {
            LineEnding::CrLf
        } else if self.feeds >= self.returns {
            LineEnding::Lf
        } else {
            LineEnding::Cr
        }
    }
}

/// The text of a file. Line endings stay in `text` as they were, even when mixed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    pub text: String,
    pub encoding: Encoding,
    pub line_ending: LineEnding,
}

/// The text has characters that the encoding cannot store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unrepresentable;

impl fmt::Display for Unrepresentable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the text has characters that this encoding cannot store")
    }
}

impl std::error::Error for Unrepresentable {}

pub fn decode(bytes: &[u8]) -> Decoded {
    let (text, encoding) = decode_unicode(bytes).unwrap_or_else(|| {
        let (text, _) = WINDOWS_1252.decode_without_bom_handling(bytes);
        (text.into_owned(), Encoding::Ansi)
    });
    let mut line_endings = LineEndings::default();
    line_endings.see(&text);
    Decoded {
        text,
        encoding,
        line_ending: line_endings.most(),
    }
}

fn decode_unicode(bytes: &[u8]) -> Option<(String, Encoding)> {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        Some((utf8(rest)?, Encoding::Utf8Bom))
    } else if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        Some((utf16(rest, u16::from_le_bytes)?, Encoding::Utf16Le))
    } else if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        Some((utf16(rest, u16::from_be_bytes)?, Encoding::Utf16Be))
    } else {
        Some((utf8(bytes)?, Encoding::Utf8))
    }
}

fn utf8(bytes: &[u8]) -> Option<String> {
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Option<String> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    char::decode_utf16(pairs.iter().map(|&pair| unit(pair)))
        .collect::<Result<_, _>>()
        .ok()
}

/// How many bytes `write` gives. Fails instead of replacing characters, so that saving never loses
/// text silently.
pub fn size(text: &Rope, encoding: Encoding) -> Result<u64, Unrepresentable> {
    Ok(match encoding {
        Encoding::Utf8 => text.len_bytes() as u64,
        Encoding::Utf8Bom => text.len_bytes() as u64 + 3,
        Encoding::Utf16Le | Encoding::Utf16Be => text.len_utf16_cu() as u64 * 2 + 2,
        Encoding::Ansi => {
            if text.chunks().any(|chunk| WINDOWS_1252.encode(chunk).2) {
                return Err(Unrepresentable);
            }
            text.len_chars() as u64
        }
    })
}

/// Writes the text as a file has it, in small parts.
pub fn write(text: &Rope, encoding: Encoding, to: &mut impl Write) -> io::Result<()> {
    let mut wide = |unit: fn(u16) -> [u8; 2]| {
        to.write_all(&unit(0xFEFF))?;
        let mut bytes = Vec::new();
        for chunk in text.chunks() {
            bytes.clear();
            bytes.extend(chunk.encode_utf16().flat_map(unit));
            to.write_all(&bytes)?;
        }
        Ok(())
    };
    match encoding {
        Encoding::Utf16Le => return wide(u16::to_le_bytes),
        Encoding::Utf16Be => return wide(u16::to_be_bytes),
        Encoding::Ansi => {
            for chunk in text.chunks() {
                let (bytes, _, lossy) = WINDOWS_1252.encode(chunk);
                if lossy {
                    return Err(io::Error::other(Unrepresentable));
                }
                to.write_all(&bytes)?;
            }
            return Ok(());
        }
        Encoding::Utf8Bom => to.write_all(b"\xEF\xBB\xBF")?,
        Encoding::Utf8 => {}
    }
    text.chunks().try_for_each(|chunk| to.write_all(chunk.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn round_trip(bytes: &[u8], encoding: Encoding) -> String {
        let decoded = decode(bytes);
        assert_eq!(decoded.encoding, encoding);
        // Long enough for the rope to have it in parts.
        for times in [1, 1000] {
            let text = Rope::from_str(&decoded.text.repeat(times));
            let mut written = Vec::new();
            write(&text, encoding, &mut written).unwrap();
            assert_eq!(size(&text, encoding), Ok(written.len() as u64));
            let mark = bytes.len() - decoded_bytes(bytes, encoding).len();
            assert_eq!(written, [&bytes[..mark], &bytes[mark..].repeat(times)].concat());
        }
        decoded.text
    }

    /// Without the mark at the start.
    fn decoded_bytes(bytes: &[u8], encoding: Encoding) -> &[u8] {
        match encoding {
            Encoding::Utf8Bom => &bytes[3..],
            Encoding::Utf16Le | Encoding::Utf16Be => &bytes[2..],
            _ => bytes,
        }
    }

    #[test]
    fn unicode_files_keep_their_bytes() {
        assert_eq!(round_trip(b"", Encoding::Utf8), "");
        assert_eq!(round_trip("ação 😀".as_bytes(), Encoding::Utf8), "ação 😀");
        assert_eq!(round_trip(b"\xEF\xBB\xBFhi", Encoding::Utf8Bom), "hi");
        assert_eq!(round_trip(b"\xFF\xFEh\0\x3D\xD8\0\xDE", Encoding::Utf16Le), "h😀");
        assert_eq!(round_trip(b"\xFE\xFF\0h\xD8\x3D\xDE\0", Encoding::Utf16Be), "h😀");
    }

    #[test]
    fn every_byte_survives_as_ansi() {
        let all: Vec<u8> = (0..=255).collect();
        round_trip(&all, Encoding::Ansi);
        assert_eq!(round_trip(b"a\xE7\xE3o", Encoding::Ansi), "ação");
    }

    #[test]
    fn broken_unicode_falls_back_without_loss() {
        round_trip(b"\xFF\xFEa", Encoding::Ansi); // half a unit
        round_trip(b"\xFF\xFE\x3D\xD8", Encoding::Ansi); // half a surrogate pair
        round_trip(b"\xEF\xBB\xBF\xFF", Encoding::Ansi);
    }

    #[test]
    fn ansi_refuses_what_it_cannot_store() {
        let text = Rope::from_str(&("ação ".repeat(2000) + "😀"));
        assert_eq!(size(&text, Encoding::Ansi), Err(Unrepresentable));
        assert!(write(&text, Encoding::Ansi, &mut Vec::new()).is_err());
    }

    #[test]
    fn line_endings() {
        for (text, most) in [
            ("one line", LineEnding::CrLf),
            ("a\r\nb\r\nc\n", LineEnding::CrLf),
            ("a\nb\nc\r\n", LineEnding::Lf),
            ("a\rb\r", LineEnding::Cr),
            ("\r\n\r\n\r\r\r", LineEnding::Cr),
        ] {
            for size in 1..=text.len() {
                let mut seen = LineEndings::default();
                for part in text.as_bytes().chunks(size) {
                    seen.see(std::str::from_utf8(part).unwrap());
                    seen.see("");
                }
                assert_eq!(seen.most(), most, "{text:?} in parts of {size}");
            }
        }
        assert_eq!(round_trip(b"a\r\nb\nc\r", Encoding::Utf8), "a\r\nb\nc\r");
    }
}

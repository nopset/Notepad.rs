//! How text is stored in a file: encoding and line endings.
//!
//! Opening and saving a file without editing it must give back the same bytes.

use encoding_rs::WINDOWS_1252;
use memchr::memchr2_iter;
use serde::{Deserialize, Serialize};
use std::fmt;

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

    /// The most common line ending, used for new lines. CRLF when there is none.
    pub fn detect(text: &str) -> Self {
        let (mut crlf, mut lf, mut cr) = (0usize, 0usize, 0usize);
        let bytes = text.as_bytes();
        for at in memchr2_iter(b'\r', b'\n', bytes) {
            match bytes[at] {
                b'\r' if bytes.get(at + 1) == Some(&b'\n') => crlf += 1,
                b'\r' => cr += 1,
                _ if at > 0 && bytes[at - 1] == b'\r' => {}
                _ => lf += 1,
            }
        }
        Self::most(crlf, lf, cr)
    }

    /// From how many there are of each.
    pub fn most(crlf: usize, lf: usize, cr: usize) -> Self {
        if crlf >= lf && crlf >= cr {
            Self::CrLf
        } else if lf >= cr {
            Self::Lf
        } else {
            Self::Cr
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
    let line_ending = LineEnding::detect(&text);
    Decoded {
        text,
        encoding,
        line_ending,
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

/// Fails instead of replacing characters, so that saving never loses text silently.
pub fn encode(text: &str, encoding: Encoding) -> Result<Vec<u8>, Unrepresentable> {
    Ok(match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => [b"\xEF\xBB\xBF", text.as_bytes()].concat(),
        Encoding::Utf16Le => with_bom(text).flat_map(u16::to_le_bytes).collect(),
        Encoding::Utf16Be => with_bom(text).flat_map(u16::to_be_bytes).collect(),
        Encoding::Ansi => {
            let (bytes, _, lossy) = WINDOWS_1252.encode(text);
            if lossy {
                return Err(Unrepresentable);
            }
            bytes.into_owned()
        }
    })
}

fn with_bom(text: &str) -> impl Iterator<Item = u16> {
    std::iter::once(0xFEFF).chain(text.encode_utf16())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn round_trip(bytes: &[u8], encoding: Encoding) -> String {
        let decoded = decode(bytes);
        assert_eq!(decoded.encoding, encoding);
        assert_eq!(encode(&decoded.text, encoding).unwrap(), bytes);
        decoded.text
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
        assert_eq!(encode("😀", Encoding::Ansi), Err(Unrepresentable));
    }

    #[test]
    fn line_endings() {
        assert_eq!(LineEnding::detect("one line"), LineEnding::CrLf);
        assert_eq!(LineEnding::detect("a\r\nb\r\nc\n"), LineEnding::CrLf);
        assert_eq!(LineEnding::detect("a\nb\nc\r\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("a\rb\r"), LineEnding::Cr);
        assert_eq!(round_trip(b"a\r\nb\nc\r", Encoding::Utf8), "a\r\nb\nc\r");
    }
}

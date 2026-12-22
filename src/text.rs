//! Pieces of text that go into a document or come out of it. A long one is a rope, which shares
//! memory with the document instead of being a copy.

use ropey::{Rope, RopeBuilder, RopeSlice};
use std::ops::Range;

/// In bytes. A rope takes 1 KB even with nothing in it, so shorter texts are strings. Tests of
/// debug builds go through ropes with nearly any text.
const LONG: usize = if cfg!(debug_assertions) { 16 } else { 4096 };
/// Sharing a part copies some nodes of the rope, about as much as this.
const SHARED: usize = if cfg!(debug_assertions) { 100 } else { 64 * 1024 };

#[derive(Clone, Debug)]
pub enum Text {
    Short(String),
    Long(Rope),
}

impl Default for Text {
    fn default() -> Self {
        Self::Short(String::new())
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        if text.len() < LONG {
            Self::Short(text.to_owned())
        } else {
            Self::Long(Rope::from_str(text))
        }
    }
}

impl From<RopeSlice<'_>> for Text {
    fn from(text: RopeSlice) -> Self {
        if text.len_bytes() < LONG {
            Self::Short(text.to_string())
        } else {
            Self::Long(text.into())
        }
    }
}

impl From<Rope> for Text {
    fn from(text: Rope) -> Self {
        if text.len_bytes() < LONG {
            Self::Short(text.to_string())
        } else {
            Self::Long(text)
        }
    }
}

impl Text {
    pub fn is_empty(&self) -> bool {
        self.bytes() == 0
    }

    pub fn bytes(&self) -> usize {
        match self {
            Self::Short(text) => text.len(),
            Self::Long(text) => text.len_bytes(),
        }
    }

    pub fn chars(&self) -> usize {
        match self {
            Self::Short(text) => text.chars().count(),
            Self::Long(text) => text.len_chars(),
        }
    }

    pub fn has_line_endings(&self) -> bool {
        match self {
            Self::Short(text) => text.contains(['\r', '\n']),
            Self::Long(text) => text.len_lines() > 1,
        }
    }

    pub fn insert_into(&self, rope: &mut Rope, at: usize) {
        match self {
            Self::Short(text) => rope.insert(at, text),
            Self::Long(text) => {
                let after = rope.split_off(at);
                rope.append(text.clone());
                rope.append(after);
            }
        }
    }
}

/// Puts a text together from parts.
#[derive(Default)]
pub struct Builder {
    ready: Rope,
    open: RopeBuilder,
    len: usize,
    copied: usize,
}

impl Builder {
    /// In bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes that are not shared with another text.
    pub fn copied(&self) -> usize {
        self.copied
    }

    pub fn push(&mut self, text: &str) {
        self.open.append(text);
        self.len += text.len();
        self.copied += text.len();
    }

    /// Adds some bytes of another text.
    pub fn share(&mut self, text: &Rope, bytes: Range<usize>) {
        let part = text.byte_slice(bytes);
        if part.len_bytes() < SHARED {
            part.chunks().for_each(|chunk| self.push(chunk));
            return;
        }
        self.close();
        self.len += part.len_bytes();
        self.ready.append(part.into());
    }

    fn close(&mut self) {
        self.ready.append(std::mem::take(&mut self.open).finish());
    }

    pub fn finish(mut self) -> Rope {
        self.close();
        self.ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_and_short_parts_make_the_same_text() {
        let from: String = (0..400).map(|n| format!("{n}ção\r\n")).collect();
        let rope = Rope::from_str(&from);
        let ends: Vec<usize> = from.char_indices().map(|(at, _)| at).collect();
        for step in [1, 7, 60, 333] {
            let (mut builder, mut expected) = (Builder::default(), String::new());
            for two in ends.iter().step_by(step).collect::<Vec<_>>().windows(2) {
                builder.share(&rope, *two[0]..*two[1]);
                builder.push("\r");
                expected += &from[*two[0]..*two[1]];
                expected += "\r";
            }
            assert_eq!(builder.len(), expected.len());
            assert_eq!(builder.copied() < expected.len() / 2, step == 333);
            let built = builder.finish();
            built.assert_integrity();
            built.assert_invariants();
            assert_eq!(built, expected);
            assert_eq!(built.len_lines(), Rope::from_str(&expected).len_lines());
        }
    }

    #[test]
    fn a_piece_goes_in_at_any_place() {
        for new in ["\n", "\r", "a\r\n", &"long ção\r".repeat(400), &"\n".repeat(3000)] {
            for at in [0, 1, 2, 3, 1500, 2999, 3000] {
                let before = "b\r\n".repeat(1000);
                let mut rope = Rope::from_str(&before);
                let text = Text::from(new);
                text.insert_into(&mut rope, at);
                rope.assert_integrity();
                let expected = [&before[..at], new, &before[at..]].concat();
                assert_eq!(rope, expected);
                assert_eq!(rope.len_lines(), Rope::from_str(&expected).len_lines());
                assert_eq!(text.chars(), new.chars().count());
                assert!(text.has_line_endings());
                assert_eq!(Text::from(rope.slice(at..at + text.chars())).bytes(), new.len());
            }
        }
    }
}

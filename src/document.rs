//! The text of a tab: editing, selection, movement and undo.
//!
//! Positions count characters. Text is kept in a rope, so an edit costs the same in a short note
//! and in a very long file.

use crate::{
    format::{Decoded, Encoding, LineEnding},
    load::Loaded,
    search::Replaced,
    text::{Builder, Text},
};
use memchr::memchr2_iter;
use ropey::{Rope, RopeSlice};
use std::{collections::VecDeque, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

/// How far to look for the edge of one visible character.
const NEAR: usize = 64;
/// Bytes that are in memory only for undo.
const HISTORY: usize = if cfg!(test) { 6_500 } else { 256 << 20 };

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self { anchor: at, head: at }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }
}

/// Edits of the same kind that follow each other are undone together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Typing,
    Backspace,
    Delete,
    Other,
}

struct Edit {
    at: usize,
    removed: Text,
    inserted: Text,
    before: Selection,
    after: Selection,
    kind: Kind,
    /// Bytes that are only in memory because of this step.
    held: usize,
}

/// What an edit touched, so that only that is drawn again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub line: usize,
    /// Lines were added, removed or joined: everything below moved.
    pub lines_moved: bool,
}

pub struct Document {
    text: Rope,
    pub encoding: Encoding,
    pub line_ending: LineEnding,
    selection: Selection,
    done: VecDeque<Edit>,
    /// Bytes of text that only the steps in `done` have.
    held: usize,
    undone: Vec<Edit>,
    /// How many edits were done when the file was saved. None when undo cannot get back there.
    saved: Option<usize>,
    /// The next edit starts a new step of undo.
    closed: bool,
    revision: u64,
}

impl Default for Document {
    fn default() -> Self {
        Self::new(Decoded {
            text: String::new(),
            encoding: Encoding::default(),
            line_ending: LineEnding::default(),
        })
    }
}

impl Document {
    pub fn new(file: Decoded) -> Self {
        Self::loaded(Loaded {
            text: Rope::from_str(&file.text),
            encoding: file.encoding,
            line_ending: file.line_ending,
        })
    }

    pub fn loaded(file: Loaded) -> Self {
        Self {
            text: file.text,
            encoding: file.encoding,
            line_ending: file.line_ending,
            selection: Selection::default(),
            done: VecDeque::new(),
            held: 0,
            undone: Vec::new(),
            saved: Some(0),
            closed: true,
            revision: 0,
        }
    }

    /// Text that was kept without being saved to its file.
    pub fn unsaved(file: Loaded) -> Self {
        Self {
            saved: None,
            ..Self::loaded(file)
        }
    }

    pub fn text(&self) -> &Rope {
        &self.text
    }

    pub fn len(&self) -> usize {
        self.text.len_chars()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Changes with every edit.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_modified(&self) -> bool {
        self.saved != Some(self.done.len())
    }

    pub fn mark_saved(&mut self) {
        self.saved = Some(self.done.len());
        self.closed = true;
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn select(&mut self, selection: Selection) {
        let end = self.len();
        self.selection = Selection {
            anchor: selection.anchor.min(end),
            head: selection.head.min(end),
        };
        self.closed = true;
    }

    /// Moves the caret, keeping the other end of the selection when `extend`.
    pub fn move_to(&mut self, at: usize, extend: bool) {
        let anchor = if extend { self.selection.anchor } else { at };
        self.select(Selection { anchor, head: at });
    }

    /// Puts the selection where it was in another run. The file may be another one since then.
    pub fn restore(&mut self, selection: Selection) {
        let inside_ending = |at: usize| {
            let around = (at > 0).then(|| self.text.get_char(at - 1).zip(self.text.get_char(at)));
            around.flatten() == Some(('\r', '\n'))
        };
        let whole = |at| if inside_ending(at) { at - 1 } else { at };
        self.select(Selection {
            anchor: whole(selection.anchor),
            head: whole(selection.head),
        });
    }

    pub fn selected_text(&self) -> RopeSlice<'_> {
        self.text.slice(self.selection.range())
    }

    // Editing

    /// Replaces the selection. Line endings in `text` become the ones of the file.
    pub fn insert(&mut self, text: &str, kind: Kind) -> Change {
        let text = if text.contains(['\r', '\n']) {
            let mut own = self.paste();
            own.push(text);
            own.finish()
        } else {
            text.into()
        };
        self.insert_text(text, kind)
    }

    pub fn insert_text(&mut self, text: Text, kind: Kind) -> Change {
        self.replace(self.selection.range(), text, kind, None)
    }

    /// Takes a text that comes in parts, to be inserted after the last one.
    pub fn paste(&self) -> Paste {
        Paste {
            text: Builder::default(),
            ending: self.line_ending.as_str(),
            after_return: false,
        }
    }

    /// Deletes the selection or, without one, the text between the caret and `to`.
    pub fn delete_to(&mut self, to: usize) -> Option<Change> {
        let caret = self.selection.head;
        let (range, kind) = if !self.selection.is_empty() {
            (self.selection.range(), Kind::Other)
        } else if to < caret {
            (to..caret, Kind::Backspace)
        } else {
            (caret..to.min(self.len()), Kind::Delete)
        };
        (!range.is_empty()).then(|| self.replace(range, Text::default(), kind, None))
    }

    /// Puts in what a search worked out, in one step of undo.
    pub fn replace_all(&mut self, replaced: Replaced) -> Option<Change> {
        let held = Some(replaced.copied);
        let change = self.replace(replaced.range, replaced.text?.into(), Kind::Other, held);
        self.selection = Selection::caret(replaced.caret);
        if let Some(edit) = self.done.back_mut() {
            edit.after = self.selection;
        }
        self.closed = true;
        Some(change)
    }

    /// `held` is for a text that shares part of the one it replaces.
    fn replace(&mut self, range: Range<usize>, inserted: Text, kind: Kind, held: Option<usize>) -> Change {
        let removed = Text::from(self.text.slice(range.clone()));
        // A long text shares its memory with the document.
        let copy = if let Text::Short(text) = &inserted {
            text.len()
        } else {
            0
        };
        let edit = Edit {
            at: range.start,
            after: Selection::caret(range.start + inserted.chars()),
            before: self.selection,
            held: held.unwrap_or(removed.bytes()) + copy,
            removed,
            inserted,
            kind,
        };
        let change = self.apply(edit.at, &edit.removed, &edit.inserted);
        self.selection = edit.after;
        if edit.removed.is_empty() && edit.inserted.is_empty() {
            return change;
        }
        self.undone.clear();
        if self.saved.is_some_and(|saved| saved > self.done.len()) {
            self.saved = None;
        }
        self.held += edit.held;
        if let Some(edit) = self.join(edit) {
            self.done.push_back(edit);
        }
        self.forget_oldest();
        self.closed = false;
        change
    }

    /// Adds the edit to the last step of undo, or gives it back when it needs its own.
    fn join(&mut self, edit: Edit) -> Option<Edit> {
        if self.closed || self.saved == Some(self.done.len()) {
            return Some(edit);
        }
        let Some(last) = self.done.back_mut().filter(|last| last.kind == edit.kind) else {
            return Some(edit);
        };
        let follows = edit.at == last.at + last.inserted.chars();
        let precedes = edit.at + edit.removed.chars() == last.at;
        match (&mut last.removed, &mut last.inserted, &edit.removed, &edit.inserted) {
            (_, Text::Short(typed), removed, Text::Short(new)) if edit.kind == Kind::Typing => {
                let starts_word = typed.ends_with(char::is_whitespace) && !new.starts_with(char::is_whitespace);
                if !follows || starts_word || !removed.is_empty() {
                    return Some(edit);
                }
                typed.push_str(new);
            }
            (Text::Short(gone), _, Text::Short(removed), _) if edit.kind == Kind::Backspace && precedes => {
                last.at = edit.at;
                gone.insert_str(0, removed);
            }
            (Text::Short(gone), _, Text::Short(removed), _) if edit.kind == Kind::Delete && edit.at == last.at => {
                gone.push_str(removed);
            }
            _ => return Some(edit),
        }
        last.held += edit.held;
        last.after = edit.after;
        None
    }

    /// Frees the first steps of undo when they take too much memory. The last one stays.
    fn forget_oldest(&mut self) {
        while self.held + self.done.len() * size_of::<Edit>() > HISTORY && self.done.len() > 1 {
            self.held -= self.done.pop_front().map_or(0, |edit| edit.held);
            self.saved = self.saved.and_then(|saved| saved.checked_sub(1));
        }
    }

    /// Puts `new` in the place of `old`, which is the text at `at`.
    fn apply(&mut self, at: usize, old: &Text, new: &Text) -> Change {
        let lines = self.text.len_lines();
        let line = self.text.char_to_line(at);
        self.text.remove(at..at + old.chars());
        new.insert_into(&mut self.text, at);
        self.revision += 1;
        // An edit between \r and \n also changes the line before.
        let first = line.min(self.text.char_to_line(at));
        Change {
            line: first,
            lines_moved: lines != self.text.len_lines() || old.has_line_endings() || new.has_line_endings(),
        }
    }

    pub fn undo(&mut self) -> Option<Change> {
        let edit = self.done.pop_back()?;
        let change = self.apply(edit.at, &edit.inserted, &edit.removed);
        self.held -= edit.held;
        self.selection = edit.before;
        self.undone.push(edit);
        self.closed = true;
        Some(change)
    }

    pub fn redo(&mut self) -> Option<Change> {
        let edit = self.undone.pop()?;
        let change = self.apply(edit.at, &edit.removed, &edit.inserted);
        self.held += edit.held;
        self.selection = edit.after;
        self.done.push_back(edit);
        self.closed = true;
        Some(change)
    }

    // Lines and movement

    pub fn lines(&self) -> usize {
        self.text.len_lines()
    }

    pub fn line_of(&self, at: usize) -> usize {
        self.text.char_to_line(at)
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.text.line_to_char(line)
    }

    /// The end of a line, before its line ending.
    pub fn line_end(&self, line: usize) -> usize {
        let slice = self.text.line(line);
        let len = slice.len_chars();
        let ending = match len.checked_sub(1).map(|last| slice.char(last)) {
            Some('\n') if len > 1 && slice.char(len - 2) == '\r' => 2,
            Some('\n' | '\r') => 1,
            _ => 0,
        };
        self.line_start(line) + len - ending
    }

    /// The position before the visible character on the left. An emoji or a line ending is one.
    pub fn previous(&self, at: usize) -> usize {
        let line = self.line_of(at);
        let start = self.line_start(line);
        if at == start {
            return line.checked_sub(1).map_or(0, |line| self.line_end(line));
        }
        let near = self.text.slice(at.saturating_sub(NEAR).max(start)..at);
        let near = near.to_string();
        let last = near.graphemes(true).next_back();
        at - last.map_or(1, |last| last.chars().count())
    }

    pub fn next(&self, at: usize) -> usize {
        let line = self.line_of(at);
        let end = self.line_end(line);
        if at >= end {
            return if line + 1 < self.lines() {
                self.line_start(line + 1)
            } else {
                self.len()
            };
        }
        let near = self.text.slice(at..(at + NEAR).min(end)).to_string();
        let first = near.graphemes(true).next();
        at + first.map_or(1, |first| first.chars().count())
    }

    pub fn previous_word(&self, at: usize) -> usize {
        let line = self.line_of(at);
        let start = self.line_start(line);
        if at == start {
            return self.previous(at);
        }
        let mut chars = self.text.chars_at(at);
        let mut at = at;
        let mut kind = Class::Space;
        while at > start {
            let next = Class::of(chars.prev().expect("inside the text"));
            if kind != Class::Space && next != kind {
                break;
            }
            kind = next;
            at -= 1;
        }
        at
    }

    pub fn next_word(&self, at: usize) -> usize {
        let end = self.line_end(self.line_of(at));
        if at >= end {
            return self.next(at);
        }
        let mut kind = Class::of(self.text.char(at));
        let mut at = at;
        for next in self.text.chars_at(at).map(Class::of) {
            if at == end || (next != kind && next != Class::Space) {
                break;
            }
            kind = next;
            at += 1;
        }
        at
    }

    /// The word, or run of spaces or signs, at a position.
    pub fn word_at(&self, at: usize) -> Range<usize> {
        let line = self.line_of(at);
        let (start, end) = (self.line_start(line), self.line_end(line));
        if start == end {
            return at..at;
        }
        let kind = Class::of(self.text.char(at.min(end - 1)));
        let same = |c: &char| Class::of(*c) == kind;
        let at = at.min(end - 1);
        let after = self.text.chars_at(at).take(end - at).take_while(same);
        let mut before = self.text.chars_at(at);
        let mut first = at;
        while first > start && before.prev().is_some_and(|c| same(&c)) {
            first -= 1;
        }
        first..at + after.count()
    }
}

/// A text with the line endings of the document that it goes to.
pub struct Paste {
    text: Builder,
    ending: &'static str,
    after_return: bool,
}

impl Paste {
    pub fn push(&mut self, part: &str) {
        // A pair may be split between two parts.
        let mut from = usize::from(self.after_return && part.starts_with('\n'));
        for at in memchr2_iter(b'\r', b'\n', part.as_bytes()) {
            if at < from {
                continue;
            }
            self.text.push(&part[from..at]);
            self.text.push(self.ending);
            from = at + if part[at..].starts_with("\r\n") { 2 } else { 1 };
        }
        self.text.push(&part[from..]);
        if !part.is_empty() {
            self.after_return = part.ends_with('\r');
        }
    }

    pub fn finish(self) -> Text {
        self.text.finish().into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Sign,
}

impl Class {
    fn of(c: char) -> Self {
        if c.is_whitespace() {
            Self::Space
        } else if c.is_alphanumeric() || c == '_' || !c.is_ascii() {
            Self::Word
        } else {
            Self::Sign
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::{Options, Query};

    fn document(text: &str) -> Document {
        Document::new(crate::format::decode(text.as_bytes()))
    }

    fn type_in(document: &mut Document, text: &str) {
        for c in text.chars() {
            document.insert(&c.to_string(), Kind::Typing);
        }
    }

    #[test]
    fn typing_is_undone_word_by_word() {
        let mut d = Document::default();
        type_in(&mut d, "one two");
        d.undo();
        assert_eq!(d.text(), "one ");
        d.undo();
        assert_eq!(d.text(), "");
        assert!(d.undo().is_none());
        d.redo();
        d.redo();
        assert_eq!(d.text(), "one two");
        assert_eq!(d.selection(), Selection::caret(7));
    }

    #[test]
    fn moving_the_caret_starts_a_new_step() {
        let mut d = Document::default();
        type_in(&mut d, "ab");
        d.move_to(0, false);
        d.move_to(2, false);
        type_in(&mut d, "c");
        d.undo();
        assert_eq!(d.text(), "ab");
    }

    #[test]
    fn deleting_both_ways() {
        let mut d = document("abcdef");
        d.move_to(3, false);
        d.delete_to(d.previous(3));
        d.delete_to(d.previous(2));
        assert_eq!(d.text(), "adef");
        d.delete_to(d.next(1));
        d.delete_to(d.next(1));
        assert_eq!(d.text(), "af");
        d.undo();
        assert_eq!(d.text(), "adef");
        d.undo();
        assert_eq!(d.text(), "abcdef");
        assert_eq!(d.selection(), Selection::caret(3));
        d.move_to(6, false);
        assert!(d.delete_to(d.next(6)).is_none());
    }

    #[test]
    fn modified_follows_undo() {
        let mut d = document("a");
        assert!(!d.is_modified());
        type_in(&mut d, "x");
        assert!(d.is_modified());
        d.mark_saved();
        type_in(&mut d, "y");
        assert!(d.is_modified());
        d.undo();
        assert!(!d.is_modified());
        d.undo();
        assert!(d.is_modified());
        // The saved text can no longer be reached.
        type_in(&mut d, "z");
        assert!(d.is_modified());
        d.undo();
        assert!(d.is_modified());
        assert!(
            Document {
                saved: None,
                ..document("a")
            }
            .is_modified()
        );
    }

    #[test]
    fn pasted_lines_take_the_line_ending_of_the_file() {
        let mut d = document("a\nb\n");
        d.insert("1\r\n2\r3\n", Kind::Other);
        assert_eq!(d.text(), "1\n2\n3\na\nb\n");
        d.undo();
        assert_eq!(d.text(), "a\nb\n");
        // A long text comes in parts, which may end anywhere.
        let text = "ção\r\n\r\r\n\n".repeat(50);
        let expected = "ção\r\n\r\n\r\n\r\n".repeat(50);
        for size in 1..9 {
            let mut d = Document::default();
            let mut paste = d.paste();
            let chars: Vec<char> = text.chars().collect();
            for part in chars.chunks(size) {
                paste.push(&part.iter().collect::<String>());
                paste.push("");
            }
            d.insert_text(paste.finish(), Kind::Other);
            assert_eq!(d.text(), expected.as_str(), "in parts of {size}");
        }
    }

    #[test]
    fn a_visible_character_is_one_step() {
        let d = document("a\r\n👨‍👩‍👧e\u{301}");
        assert_eq!(d.next(1), 3);
        assert_eq!(d.previous(3), 1);
        assert_eq!(d.next(3), 8);
        assert_eq!(d.next(8), 10);
        assert_eq!(d.previous(10), 8);
        assert_eq!(d.previous(8), 3);
        assert_eq!((d.previous(0), d.next(10)), (0, 10));
    }

    #[test]
    fn words() {
        let d = document("let ação = f(x);\nend");
        assert_eq!(d.next_word(0), 4);
        assert_eq!(d.next_word(4), 9);
        assert_eq!(d.previous_word(9), 4);
        assert_eq!(d.previous_word(6), 4);
        assert_eq!(d.word_at(5), 4..8);
        assert_eq!(d.word_at(16), 14..16);
        assert_eq!(d.next_word(16), 17);
        assert_eq!(d.previous_word(17), 16);
        assert_eq!(d.word_at(20), 17..20);
    }

    #[test]
    fn changes_say_what_to_draw() {
        let mut d = document("a\nb\nc");
        d.move_to(2, false);
        let same = Change {
            line: 1,
            lines_moved: false,
        };
        assert_eq!(d.insert("x", Kind::Typing), same);
        assert!(d.insert("\n", Kind::Typing).lines_moved);
        assert!(d.undo().unwrap().lines_moved || d.text() == "a\nb\nc");
    }

    #[test]
    fn replacing_all_is_one_step_and_keeps_the_caret() {
        let mut d = document("Ação, ação\nreAÇÃO fim");
        d.move_to(19, false);
        let query = Query::new("ação", Options::default()).unwrap();
        let work = |d: &Document, with| {
            let with = query.with(with, "\n");
            query
                .replace_all(d.text(), &with, d.selection().head, &|| false)
                .unwrap()
        };
        let replaced = work(&d, "é").unwrap();
        assert_eq!(replaced.count, 3);
        assert!(d.replace_all(replaced).unwrap().lines_moved);
        assert_eq!(d.text(), "é, é\nreé fim");
        assert_eq!(d.selection(), Selection::caret(10));
        d.undo();
        assert_eq!(d.text(), "Ação, ação\nreAÇÃO fim");
        assert_eq!(d.selection(), Selection::caret(19));
        d.redo();
        assert_eq!(d.selection(), Selection::caret(10));
        // Inside a match, the caret goes to its start.
        d.undo();
        d.move_to(8, false);
        let replaced = work(&d, "").unwrap();
        d.replace_all(replaced);
        assert_eq!((d.text().to_string().as_str(), d.selection().head), (", \nre fim", 2));
        assert_eq!(work(&d, "x"), None);
    }

    #[test]
    fn the_history_does_not_grow_without_end() {
        let mut d = document("");
        type_in(&mut d, "ab ");
        d.mark_saved();
        for n in 0..10 {
            d.select(Selection {
                anchor: 0,
                head: d.len(),
            });
            d.insert(&char::from(b'a' + n).to_string().repeat(1500), Kind::Other);
        }
        // Four times 1500 bytes fit, and the text itself does not count.
        for n in (5..9).rev() {
            assert!(d.undo().is_some());
            assert_eq!(d.text().char(0), char::from(b'a' + n));
        }
        assert!(d.undo().is_none());
        assert!(d.is_modified(), "the saved text cannot come back");
        for _ in 0..4 {
            assert!(d.redo().is_some());
        }
        assert_eq!((d.text().char(0), d.len()), ('j', 1500));

        // The last step can be undone, whatever its size is.
        let mut d = document(&"line\n".repeat(5000));
        d.select(Selection {
            anchor: 0,
            head: 25_000,
        });
        d.insert("x", Kind::Typing);
        assert_eq!(d.text(), "x");
        d.undo();
        assert_eq!(d.len(), 25_000);
        assert!(!d.is_modified());
    }

    #[test]
    fn nothing_for_nothing_is_not_an_edit() {
        let mut d = document("a");
        d.insert("", Kind::Other);
        assert!(!d.is_modified() && d.undo().is_none());
    }

    #[test]
    fn a_selection_comes_back_to_a_file_that_changed() {
        let mut d = document("ab\r\ncd");
        for (at, expected) in [(0, 0), (2, 2), (3, 2), (4, 4), (6, 6), (7, 6), (usize::MAX, 6)] {
            d.restore(Selection::caret(at));
            assert_eq!(d.selection(), Selection::caret(expected));
        }
    }

    #[test]
    fn line_ends() {
        let d = document("ab\r\nc\rd\n");
        let ends: Vec<_> = (0..d.lines()).map(|l| d.line_end(l)).collect();
        assert_eq!(ends, [2, 5, 7, 8]);
    }
}

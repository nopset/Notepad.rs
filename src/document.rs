//! The text of a tab: editing, selection, movement and undo.
//!
//! Positions count characters. Text is kept in a rope, so an edit costs the same in a short note
//! and in a very long file.

use crate::{
    format::{self, Decoded, Encoding, LineEnding, Unrepresentable},
    search::Query,
};
use ropey::Rope;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// How far to look for the edge of one visible character.
const NEAR: usize = 64;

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
    removed: String,
    inserted: String,
    before: Selection,
    after: Selection,
    kind: Kind,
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
    done: Vec<Edit>,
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
        Self {
            text: Rope::from_str(&file.text),
            encoding: file.encoding,
            line_ending: file.line_ending,
            selection: Selection::default(),
            done: Vec::new(),
            undone: Vec::new(),
            saved: Some(0),
            closed: true,
            revision: 0,
        }
    }

    /// Text that was kept without being saved to its file.
    pub fn unsaved(file: Decoded) -> Self {
        Self {
            saved: None,
            ..Self::new(file)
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

    pub fn encode(&self, encoding: Encoding) -> Result<Vec<u8>, Unrepresentable> {
        format::encode(&self.text.to_string(), encoding)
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

    pub fn selected_text(&self) -> String {
        self.text.slice(self.selection.range()).to_string()
    }

    // Editing

    /// Replaces the selection. Line endings in `text` become the ones of the file.
    pub fn insert(&mut self, text: &str, kind: Kind) -> Change {
        let text = self.with_own_line_endings(text);
        self.replace(self.selection.range(), text, kind)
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
        (!range.is_empty()).then(|| self.replace(range, String::new(), kind))
    }

    /// Replaces every match in one step of undo, and says how many there were. The caret stays at
    /// the same text.
    pub fn replace_all(&mut self, query: &Query, with: &str) -> (usize, Option<Change>) {
        let mut caret = self.text.char_to_byte(self.selection.head);
        let (mut count, mut first, mut last) = (0, 0, 0);
        let (mut added, mut taken) = (0, 0);
        let mut text = String::new();
        let with = query.with(with, self.line_ending.as_str());
        query.each(&self.text, &with, |found, with| {
            if count == 0 {
                first = found.start;
            } else {
                text.extend(self.text.byte_slice(last..found.start).chunks());
            }
            text.push_str(with);
            if found.end <= caret {
                added += with.len();
                taken += found.len();
            } else if found.start < caret {
                caret = found.start;
            }
            last = found.end;
            count += 1;
        });
        if count == 0 {
            return (0, None);
        }
        let range = self.text.byte_to_char(first)..self.text.byte_to_char(last);
        let change = self.replace(range, text, Kind::Other);
        self.selection = Selection::caret(self.text.byte_to_char(caret + added - taken));
        if let Some(edit) = self.done.last_mut() {
            edit.after = self.selection;
        }
        self.closed = true;
        (count, Some(change))
    }

    fn with_own_line_endings(&self, text: &str) -> String {
        if !text.contains(['\r', '\n']) {
            return text.to_owned();
        }
        let ending = self.line_ending.as_str();
        text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', ending)
    }

    fn replace(&mut self, range: Range<usize>, inserted: String, kind: Kind) -> Change {
        let removed = self.text.slice(range.clone()).to_string();
        let edit = Edit {
            at: range.start,
            after: Selection::caret(range.start + inserted.chars().count()),
            before: self.selection,
            removed,
            inserted,
            kind,
        };
        let change = self.apply(edit.at, &edit.removed, &edit.inserted);
        self.selection = edit.after;
        self.undone.clear();
        if self.saved.is_some_and(|saved| saved > self.done.len()) {
            self.saved = None;
        }
        if let Some(edit) = self.join(edit) {
            self.done.push(edit);
        }
        self.closed = false;
        change
    }

    /// Adds the edit to the last step of undo, or gives it back when it needs its own.
    fn join(&mut self, edit: Edit) -> Option<Edit> {
        if self.closed || self.saved == Some(self.done.len()) {
            return Some(edit);
        }
        let Some(last) = self.done.last_mut().filter(|last| last.kind == edit.kind) else {
            return Some(edit);
        };
        match edit.kind {
            Kind::Typing => {
                let starts_word =
                    last.inserted.ends_with(char::is_whitespace) && !edit.inserted.starts_with(char::is_whitespace);
                let follows = edit.at == last.at + last.inserted.chars().count();
                if !follows || starts_word || !edit.removed.is_empty() {
                    return Some(edit);
                }
                last.inserted.push_str(&edit.inserted);
            }
            Kind::Backspace if edit.at + edit.removed.chars().count() == last.at => {
                last.at = edit.at;
                last.removed.insert_str(0, &edit.removed);
            }
            Kind::Delete if edit.at == last.at => last.removed.push_str(&edit.removed),
            _ => return Some(edit),
        }
        last.after = edit.after;
        None
    }

    /// Puts `new` in the place of `old`, which is the text at `at`.
    fn apply(&mut self, at: usize, old: &str, new: &str) -> Change {
        let lines = self.text.len_lines();
        let line = self.text.char_to_line(at);
        self.text.remove(at..at + old.chars().count());
        self.text.insert(at, new);
        self.revision += 1;
        // An edit between \r and \n also changes the line before.
        let first = line.min(self.text.char_to_line(at));
        let breaks = |text: &str| text.contains(['\r', '\n']);
        Change {
            line: first,
            lines_moved: lines != self.text.len_lines() || breaks(old) || breaks(new),
        }
    }

    pub fn undo(&mut self) -> Option<Change> {
        let edit = self.done.pop()?;
        let change = self.apply(edit.at, &edit.inserted, &edit.removed);
        self.selection = edit.before;
        self.undone.push(edit);
        self.closed = true;
        Some(change)
    }

    pub fn redo(&mut self) -> Option<Change> {
        let edit = self.undone.pop()?;
        let change = self.apply(edit.at, &edit.removed, &edit.inserted);
        self.selection = edit.after;
        self.done.push(edit);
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
    use crate::search::Options;

    fn document(text: &str) -> Document {
        Document::new(format::decode(text.as_bytes()))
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
        assert!(Document::unsaved(format::decode(b"a")).is_modified());
    }

    #[test]
    fn pasted_lines_take_the_line_ending_of_the_file() {
        let mut d = document("a\nb\n");
        d.insert("1\r\n2\r3\n", Kind::Other);
        assert_eq!(d.text(), "1\n2\n3\na\nb\n");
        assert_eq!(Document::default().with_own_line_endings("\n"), "\r\n");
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
        let (count, change) = d.replace_all(&query, "é");
        assert_eq!((count, change.unwrap().lines_moved), (3, true));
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
        d.replace_all(&query, "");
        assert_eq!((d.text().to_string().as_str(), d.selection().head), (", \nre fim", 2));
        assert_eq!(d.replace_all(&query, "x"), (0, None));
    }

    #[test]
    fn line_ends() {
        let d = document("ab\r\nc\rd\n");
        let ends: Vec<_> = (0..d.lines()).map(|l| d.line_end(l)).collect();
        assert_eq!(ends, [2, 5, 7, 8]);
    }
}

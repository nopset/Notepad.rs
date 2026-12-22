//! Finding and replacing in the active tab. The panel only shows what is here.

use super::{ANSWER, App, COUNT, post};
use notepad_rs::{
    document::{Kind, Selection},
    search::{Answer, Finder, Options, Query, Step},
};
use std::{ops::Range, sync::Arc, time::Duration};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Nearly every answer is there before this, and the match shows together with the key press.
const SOON: Duration = Duration::from_millis(10);

#[derive(Default)]
pub struct Search {
    text: String,
    options: Options,
    query: Option<Arc<Query>>,
    /// Its thread starts with the first search.
    finder: Option<Finder>,
    pending: Option<Pending>,
    /// The number of the match in `found`, or 0, and how many there are.
    count: Option<(usize, usize)>,
    /// The match that was selected last.
    found: Option<Range<usize>>,
    /// What the panel says after replacing everything, or while that is being done.
    note: Option<String>,
}

struct Pending {
    step: Step,
    /// The number comes from the one before, without counting the whole text again.
    counted: bool,
}

impl App {
    pub fn search_options(&self) -> Options {
        self.search.options
    }

    /// What the panel says next to the text to find.
    pub fn search_label(&self) -> String {
        match (&self.search.query, &self.search.note, self.search.count) {
            (None, ..) if self.search.text.is_empty() => String::new(),
            (None, ..) => "Not valid".to_owned(),
            (_, Some(note), _) => note.clone(),
            (.., Some((_, 0))) => "No results".to_owned(),
            (.., Some((0, total))) => format!("{total} found"),
            (.., Some((index, total))) => format!("{index} of {total}"),
            _ => String::new(),
        }
    }

    fn redraw_panel(&self) {
        if let Some((panel, _)) = self.panel {
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(panel), None, false);
            }
        }
    }

    /// Goes to the first match while the text to find is typed.
    pub fn set_query(&mut self, text: String, options: Options) {
        if (&text, options) == (&self.search.text, self.search.options) {
            return;
        }
        self.search.query = Query::new(&text, options).map(Arc::new);
        (self.search.text, self.search.options) = (text, options);
        self.forget_answers();
        if self.search.query.is_some() {
            self.ask(Some(Step::Near));
        } else {
            self.leave_match();
        }
        self.redraw_panel();
    }

    fn forget_answers(&mut self) {
        if let Some(finder) = &self.search.finder {
            finder.cancel();
        }
        (self.search.pending, self.search.count, self.search.note) = (None, None, None);
    }

    /// The selection goes back to a caret when it was only there to show a match.
    fn leave_match(&mut self) {
        let range = self.doc().selection().range();
        if self.search.found.take() == Some(range.clone()) {
            self.select(Selection::caret(range.start));
        }
    }

    /// False when there is nothing to look for yet.
    pub fn find_match(&mut self, step: Step) -> bool {
        if self.search.query.is_none() {
            return false;
        }
        // Holding the key in a very long file waits for each match.
        if self.search.pending.is_none() {
            self.ask(Some(step));
        }
        true
    }

    fn finder(&mut self) -> &mut Finder {
        let window = self.window;
        self.search
            .finder
            .get_or_insert_with(|| Finder::new(post(window, ANSWER)))
    }

    fn ask(&mut self, step: Option<Step>) {
        let Some(query) = self.search.query.clone() else { return };
        let selection = self.doc().selection().range();
        let on_match = self.search.found.as_ref() == Some(&selection);
        let counted = on_match && step != Some(Step::Near) && self.search.count.is_some_and(|(index, _)| index > 0);
        let text = self.doc().text().clone();
        self.search.note = None;
        self.search.pending = step.map(|step| Pending { step, counted });
        self.finder().ask(text, query, step, selection, !counted);
        if step.is_some() {
            self.take_answer(SOON);
        }
    }

    /// Reads all answers that are there.
    pub fn take_answers(&mut self) {
        while self.take_answer(Duration::ZERO) {}
    }

    fn take_answer(&mut self, wait: Duration) -> bool {
        let Some(answer) = self.search.finder.as_ref().and_then(|finder| finder.answer(wait)) else {
            return false;
        };
        match answer {
            Answer::Count(index, total) => self.search.count = Some((index, total)),
            Answer::TooLarge => {
                self.search.pending = None;
                self.search.note = Some("Too large".to_owned());
            }
            Answer::Found(None) => {
                self.search.pending = None;
                self.search.count = Some((0, 0));
                self.leave_match();
            }
            Answer::Found(Some(found)) => {
                if let Some(Pending { step, counted: true }) = self.search.pending.take()
                    && let Some((index, total)) = &mut self.search.count
                {
                    *index = match (step, found.wrapped) {
                        (Step::Previous, true) => *total,
                        (Step::Previous, false) => *index - 1,
                        (_, true) => 1,
                        (_, false) => *index + 1,
                    }
                    .clamp(1, *total);
                }
                self.show_match(found.range);
            }
            Answer::Replaced(replaced) => {
                let note = match &replaced {
                    None => "0 replaced".to_owned(),
                    Some(replaced) if replaced.text.is_none() => "Too large".to_owned(),
                    Some(replaced) => format!("{} replaced", replaced.count),
                };
                if let Some(replaced) = replaced.filter(|replaced| replaced.text.is_some()) {
                    self.edit(|doc| doc.replace_all(replaced));
                }
                self.forget_answers();
                self.search.note = Some(note);
            }
        }
        self.redraw_panel();
        true
    }

    fn show_match(&mut self, range: Range<usize>) {
        let before = self.doc().selection();
        self.search.found = Some(range.clone());
        let (doc, view, page) = self.parts();
        doc.select(Selection {
            anchor: range.start,
            head: range.end,
        });
        // At the end of a wrapped row, the caret stays with the match.
        (view.column, view.row_end) = (None, true);
        if page.caret(doc, view).is_none() {
            page.center(doc, view);
            self.redraw_page();
        }
        self.selection_changed(before, true);
    }

    /// After an edit or in another tab, the matches are counted again when typing stops.
    pub(super) fn search_changed(&mut self) {
        self.forget_answers();
        self.search.found = None;
        if self.panel.is_some() {
            unsafe {
                SetTimer(Some(self.window), COUNT, 250, None);
            }
            self.redraw_panel();
        }
    }

    pub fn count_matches(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.window), COUNT);
        }
        if self.search.pending.is_none() && self.search.count.is_none() && self.search.note.is_none() {
            self.ask(None);
        }
    }

    /// Replaces the selection when it is a match, and goes to the next one.
    pub fn replace(&mut self, with: &str) {
        let Some(query) = self.search.query.clone().filter(|_| self.search.pending.is_none()) else {
            return;
        };
        let range = self.doc().selection().range();
        let doc = self.doc();
        let with = query.with(with, doc.line_ending.as_str());
        if let Some(new) = query.replacement(doc.text(), range, &with) {
            self.edit(|doc| Some(doc.insert_text(new.as_str().into(), Kind::Other)));
        }
        self.ask(Some(Step::Next));
    }

    pub fn replace_all(&mut self, with: &str) {
        let Some(query) = self.search.query.clone() else { return };
        let doc = self.doc();
        let with = query.with(with, doc.line_ending.as_str());
        let (text, caret) = (doc.text().clone(), doc.selection().head);
        self.forget_answers();
        self.search.note = Some("Replacing…".to_owned());
        self.finder().replace_all(text, query, with, caret);
        self.take_answer(SOON);
        self.redraw_panel();
    }

    /// The search goes on being the one of F3 after the panel closes.
    pub fn panel_closed(&mut self) {
        self.set_panel(None);
        self.forget_answers();
        unsafe {
            let _ = KillTimer(Some(self.window), COUNT);
        }
    }
}

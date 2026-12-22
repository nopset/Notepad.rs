//! Where each character is in the window. Only the lines in view have a layout, so moving through
//! a long file costs the same as moving through a short one.

use notepad_rs::document::Document;
use std::{cell::Cell, collections::HashMap, rc::Rc};
use windows::{Win32::Graphics::DirectWrite::*, core::*};

/// Lines longer than this are laid out in parts, one below the other.
const PIECE: usize = 4096;

/// A line, or a part of a very long one.
type Place = (usize, usize);

pub struct Piece {
    pub layout: IDWriteTextLayout,
    /// Changes when text is edited above, which does not change the layout.
    start: Cell<usize>,
    pub len: usize,
    pub height: i32,
    /// Of its longest row.
    width: i32,
    text: String,
}

impl Piece {
    pub fn start(&self) -> usize {
        self.start.get()
    }

    /// DirectWrite counts UTF-16 units and the document counts characters.
    fn units(&self, chars: usize) -> u32 {
        self.text.chars().take(chars).map(|c| c.len_utf16() as u32).sum()
    }

    fn chars(&self, units: u32) -> usize {
        let mut seen = 0;
        let before = |c: &char| {
            seen += c.len_utf16() as u32;
            seen <= units
        };
        self.text.chars().take_while(before).count()
    }

    /// Left edge and top of a character, or the right edge when `trailing`.
    fn point(&self, chars: usize, trailing: bool) -> (f32, f32) {
        let (mut x, mut y) = (0.0, 0.0);
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = self
                .layout
                .HitTestTextPosition(self.units(chars), trailing, &mut x, &mut y, &mut metrics);
        }
        (x, y)
    }

    /// The rectangles, from the corner of the piece, that a part of its text takes.
    pub fn areas(&self, from: usize, to: usize) -> Vec<DWRITE_HIT_TEST_METRICS> {
        let (start, end) = (self.units(from), self.units(to));
        let mut count = 0;
        unsafe {
            let _ = self
                .layout
                .HitTestTextRange(start, end - start, 0.0, 0.0, None, &mut count);
            let mut areas = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
            let _ = self
                .layout
                .HitTestTextRange(start, end - start, 0.0, 0.0, Some(&mut areas), &mut count);
            areas
        }
    }
}

/// What a tab remembers about its place in the text.
#[derive(Clone, Default)]
pub struct View {
    pub top: Place,
    /// Pixels of the top piece that are above the window.
    pub offset: i32,
    /// Pixels of the text that are past the left side, when long lines are not wrapped.
    pub left: i32,
    /// The caret is at the end of a wrapped row and not at the start of the next one.
    pub row_end: bool,
    /// The column that up and down try to keep.
    pub column: Option<f32>,
}

pub struct Page {
    pub write: IDWriteFactory,
    pub format: IDWriteTextFormat,
    pub row: i32,
    pub width: i32,
    pub height: i32,
    /// Empty pixels that may be scrolled in above the text, so that nothing covers its start.
    pub lead: i32,
    pub wrap: bool,
    pieces: HashMap<Place, Rc<Piece>>,
}

impl Page {
    pub fn new(write: IDWriteFactory, format: IDWriteTextFormat, row: i32, wrap: bool) -> Self {
        let mut page = Self {
            write,
            format,
            row,
            width: 1,
            height: 1,
            lead: 0,
            wrap,
            pieces: HashMap::new(),
        };
        page.set_wrap(wrap);
        page
    }

    pub fn set_font(&mut self, format: IDWriteTextFormat, row: i32) {
        (self.format, self.row) = (format, row);
        self.set_wrap(self.wrap);
    }

    pub fn set_wrap(&mut self, wrap: bool) {
        self.wrap = wrap;
        let mode = if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        };
        unsafe {
            let _ = self.format.SetWordWrapping(mode);
        }
        self.forget();
    }

    pub fn resize(&mut self, width: i32, height: i32) {
        if self.width != width.max(1) {
            self.pieces.clear();
        }
        (self.width, self.height) = (width.max(1), height.max(1));
    }

    pub fn forget(&mut self) {
        self.pieces.clear();
    }

    pub fn forget_line(&mut self, line: usize) {
        self.pieces.retain(|place, _| place.0 != line);
    }

    /// Lines from here on moved.
    pub fn forget_from(&mut self, line: usize) {
        self.pieces.retain(|place, _| place.0 < line);
    }

    fn parts(doc: &Document, line: usize) -> usize {
        (doc.line_end(line) - doc.line_start(line)).div_ceil(PIECE).max(1)
    }

    fn after(doc: &Document, (line, part): Place) -> Option<Place> {
        if part + 1 < Self::parts(doc, line) {
            Some((line, part + 1))
        } else {
            (line + 1 < doc.lines()).then_some((line + 1, 0))
        }
    }

    fn before(doc: &Document, (line, part): Place) -> Option<Place> {
        match part.checked_sub(1) {
            Some(part) => Some((line, part)),
            None => line.checked_sub(1).map(|line| (line, Self::parts(doc, line) - 1)),
        }
    }

    fn place(doc: &Document, at: usize) -> Place {
        let line = doc.line_of(at);
        let part = (at - doc.line_start(line)) / PIECE;
        (line, part.min(Self::parts(doc, line) - 1))
    }

    pub fn piece(&mut self, doc: &Document, place: Place) -> Rc<Piece> {
        let start = doc.line_start(place.0) + place.1 * PIECE;
        if let Some(piece) = self.pieces.get(&place) {
            piece.start.set(start);
            return piece.clone();
        }
        let end = doc.line_end(place.0).min(start + PIECE);
        let text = doc.text().slice(start..end).to_string();
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let layout = unsafe {
            let layout = self
                .write
                .CreateTextLayout(&wide, &self.format, self.width as f32, f32::MAX);
            let layout = layout.expect("DirectWrite could not lay out the text");
            let _ = layout.GetMetrics(&mut metrics);
            layout
        };
        let height = metrics.lineCount.max(1) as i32 * self.row;
        let piece = Rc::new(Piece {
            layout,
            start: Cell::new(start),
            len: end - start,
            height,
            width: metrics.widthIncludingTrailingWhitespace.ceil() as i32,
            text,
        });
        if self.pieces.len() > 1000 {
            self.pieces.clear();
        }
        self.pieces.insert(place, piece.clone());
        piece
    }

    /// The top of the view after the text or the size changed.
    pub fn settle(&mut self, doc: &Document, view: &mut View) {
        view.top.0 = view.top.0.min(doc.lines() - 1);
        view.top.1 = view.top.1.min(Self::parts(doc, view.top.0) - 1);
        let height = self.piece(doc, view.top).height;
        let lead = if view.top == (0, 0) { self.lead } else { 0 };
        view.offset = view.offset.clamp(-lead, height - self.row);
        // No empty space below the end while there is text above.
        let below = self.below(doc, view, self.height);
        if below < self.height {
            self.scroll_up(doc, view, self.height - below, view.offset.min(0));
        }
    }

    /// Height of the text from the top of the view, looking no further than `enough`.
    fn below(&mut self, doc: &Document, view: &View, enough: i32) -> i32 {
        let mut total = -view.offset;
        let mut place = Some(view.top);
        while let Some(here) = place.filter(|_| total < enough) {
            total += self.piece(doc, here).height;
            place = Self::after(doc, here);
        }
        total
    }

    /// Scrolls by pixels as far as there is text, and says how many it was.
    pub fn scroll(&mut self, doc: &Document, view: &mut View, by: i32) -> i32 {
        if by > 0 {
            let room = self.below(doc, view, self.height + by) - self.height;
            let room = room.max(-view.offset);
            let by = by.min(room).max(0);
            view.offset += by;
            loop {
                let height = self.piece(doc, view.top).height;
                let Some(next) = Self::after(doc, view.top).filter(|_| view.offset >= height) else {
                    return by;
                };
                view.offset -= height;
                view.top = next;
            }
        }
        -self.scroll_up(doc, view, -by, -self.lead)
    }

    /// The offset of the first line stops at `first`.
    fn scroll_up(&mut self, doc: &Document, view: &mut View, by: i32, first: i32) -> i32 {
        view.offset -= by;
        while view.offset < 0 {
            let Some(above) = Self::before(doc, view.top) else {
                let past = (first - view.offset).max(0);
                view.offset += past;
                return by - past;
            };
            view.top = above;
            view.offset += self.piece(doc, above).height;
        }
        by
    }

    /// Moves sideways as far as the lines in view go. False when nothing moved.
    pub fn scroll_across(&mut self, doc: &Document, view: &mut View, by: i32) -> bool {
        let before = view.left;
        if self.wrap {
            view.left = 0;
        } else {
            let widest = self.shown(doc, view).iter().map(|(.., piece)| piece.width).max();
            let last = (widest.unwrap_or(0) + self.row - self.width).max(0);
            // Shorter lines may have come into view: they do not pull the text back.
            view.left = (before + by).min(last.max(before)).max(0);
        }
        view.left != before
    }

    /// Puts the line of the caret at a third of the page.
    pub fn center(&mut self, doc: &Document, view: &mut View) {
        let at = doc.selection().head;
        view.top = Self::place(doc, at);
        let piece = self.piece(doc, view.top);
        view.offset = self.caret_in(&piece, at, view.row_end).1;
        self.scroll_up(doc, view, self.height / 3, 0);
        self.settle(doc, view);
    }

    /// The pieces in view, with their place and top edge.
    pub fn shown(&mut self, doc: &Document, view: &View) -> Vec<(Place, i32, Rc<Piece>)> {
        let mut y = -view.offset;
        let mut place = Some(view.top);
        let mut shown = Vec::new();
        while let Some(here) = place.filter(|_| y < self.height) {
            let piece = self.piece(doc, here);
            shown.push((here, y, piece.clone()));
            y += piece.height;
            place = Self::after(doc, here);
        }
        shown
    }

    /// The caret inside its piece.
    fn caret_in(&self, piece: &Piece, at: usize, row_end: bool) -> (f32, i32) {
        let chars = at - piece.start();
        let (x, y) = if row_end && chars > 0 {
            piece.point(chars - 1, true)
        } else {
            piece.point(chars, false)
        };
        (x, (y / self.row as f32).round() as i32 * self.row)
    }

    /// The top left corner of the caret, when its piece is in view.
    pub fn caret(&mut self, doc: &Document, view: &View) -> Option<(i32, i32)> {
        let at = doc.selection().head;
        let place = Self::place(doc, at);
        let (_, top, piece) = self.shown(doc, view).into_iter().find(|(here, ..)| *here == place)?;
        let (x, y) = self.caret_in(&piece, at, view.row_end);
        Some((x.round() as i32 - view.left, top + y))
    }

    /// Scrolls as little as possible to show the caret. Gives the pixels scrolled, or None after a
    /// jump that keeps nothing of what was in view.
    pub fn reveal(&mut self, doc: &Document, view: &mut View) -> Option<i32> {
        let scrolled = self.reveal_row(doc, view);
        if !self.wrap
            && let Some((x, _)) = self.caret(doc, view)
            && (x < 0 || x > self.width)
        {
            // Some of the text before the caret stays in view.
            let keep = if x < 0 { self.width / 4 } else { self.width * 3 / 4 };
            view.left = (view.left + x - keep).max(0);
            return None;
        }
        scrolled
    }

    fn reveal_row(&mut self, doc: &Document, view: &mut View) -> Option<i32> {
        if let Some((_, y)) = self.caret(doc, view) {
            let past = y + self.row - self.height;
            let by = if y < 0 { y } else { past.max(0) };
            return Some(if by == 0 { 0 } else { self.scroll(doc, view, by) });
        }
        let at = doc.selection().head;
        let place = Self::place(doc, at);
        let above = place < view.top;
        let piece = self.piece(doc, place);
        view.top = place;
        view.offset = self.caret_in(&piece, at, view.row_end).1;
        if !above {
            self.scroll_up(doc, view, self.height - self.row, 0);
        }
        self.settle(doc, view);
        None
    }

    /// The position nearest to a point of the page, and whether it is the end of a wrapped row.
    pub fn position(&mut self, doc: &Document, view: &View, x: f32, y: i32) -> (usize, bool) {
        let shown = self.shown(doc, view);
        let inside = shown.iter().find(|(_, top, piece)| y < top + piece.height);
        let (_, top, piece) = inside.or(shown.last()).expect("there is always a line");
        self.position_in(piece, x + view.left as f32, (y - top).clamp(0, piece.height - 1))
    }

    fn position_in(&self, piece: &Piece, x: f32, y: i32) -> (usize, bool) {
        let (mut trailing, mut inside) = (BOOL(0), BOOL(0));
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = piece
                .layout
                .HitTestPoint(x, y as f32, &mut trailing, &mut inside, &mut metrics);
        }
        let units = metrics.textPosition + if trailing.as_bool() { metrics.length } else { 0 };
        let chars = piece.chars(units).min(piece.len);
        let row = y / self.row;
        let row_end = trailing.as_bool() && self.caret_in(piece, piece.start() + chars, false).1 / self.row != row;
        (piece.start() + chars, row_end)
    }

    /// Moves the caret up or down by rows of the window, over wrapped lines too.
    pub fn vertical(&mut self, doc: &Document, view: &mut View, rows: i32) -> usize {
        let at = doc.selection().head;
        let mut place = Self::place(doc, at);
        let mut piece = self.piece(doc, place);
        let (x, mut y) = self.caret_in(&piece, at, view.row_end);
        let column = *view.column.get_or_insert(x);
        for _ in 0..rows.abs() {
            y += self.row * rows.signum();
            let next = if y < 0 {
                Self::before(doc, place)
            } else if y >= piece.height {
                Self::after(doc, place)
            } else {
                continue;
            };
            let Some(next) = next else {
                view.row_end = false;
                return if rows < 0 { 0 } else { doc.len() };
            };
            place = next;
            piece = self.piece(doc, place);
            y = if y < 0 { piece.height - self.row } else { 0 };
        }
        let (at, row_end) = self.position_in(&piece, column, y);
        view.row_end = row_end;
        at
    }

    /// The start or the end of the row of the window that has the caret.
    pub fn row_edge(&mut self, doc: &Document, view: &mut View, end: bool) -> usize {
        let at = doc.selection().head;
        let piece = self.piece(doc, Self::place(doc, at));
        let y = self.caret_in(&piece, at, view.row_end).1;
        let (at, row_end) = self.position_in(&piece, if end { f32::MAX / 2.0 } else { -1.0 }, y);
        view.row_end = row_end;
        at
    }
}

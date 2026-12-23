//! Where each character is in the window. Only the lines in view have a layout, so moving through
//! a long file costs the same as moving through a short one.

use super::paint::Letters;
use notepad_rs::document::Document;
use std::{cell::Cell, collections::HashMap, rc::Rc};
use windows::{Win32::Graphics::DirectWrite::*, core::*};

/// Lines longer than this are laid out in parts, one below the other.
const PIECE: usize = 4096;
/// More pixels than the rows of a piece have.
const ENOUGH: f32 = 1e6;

/// A line, or a part of a very long one.
pub type Place = (usize, usize);
/// A piece in view and its top edge.
pub type Shown = (Place, i32, Rc<Piece>);

pub struct Piece {
    pub layout: IDWriteTextLayout,
    /// Changes when text is edited above, which does not change the layout.
    start: Cell<usize>,
    pub len: usize,
    pub height: i32,
    /// Of its longest row.
    width: i32,
    /// Only when some characters are two UTF-16 units, as emoji are.
    text: Option<String>,
    /// Its ink may go far over other rows, also over its own ones.
    pub tall: bool,
    /// How far the ink goes above the piece and below it.
    pub over: (i32, i32),
}

/// Whether the ink of a character may go far from its row, as the one of marks that go one over the
/// other. All characters were measured, in the usual font and the ones that Windows adds to it.
fn may_be_tall(unit: u16) -> bool {
    !matches!(unit,
        // Latin, Greek, Cyrillic, Armenian, Korean,
        0..=0x2FF | 0x370..=0x482 | 0x48A..=0x58F | 0x1100..=0x11FF | 0xAC00..=0xD7FF
        // more Latin and Greek, punctuation and signs,
        | 0x1E00..=0x20CF | 0x2100..=0x2DDF
        // Chinese and Japanese, but not their marks, and emoji.
        | 0x2E80..=0x3029 | 0x3030..=0x3098 | 0x309B..=0xA63F | 0xD840..=0xDFFF
        | 0xF900..=0xFAFF | 0xD83C..=0xD83E | 0xFE00..=0xFE0F | 0xFF00..)
}

impl Piece {
    pub fn start(&self) -> usize {
        self.start.get()
    }

    /// DirectWrite counts UTF-16 units and the document counts characters.
    fn units(&self, chars: usize) -> u32 {
        match &self.text {
            Some(text) => text.chars().take(chars).map(|c| c.len_utf16() as u32).sum(),
            None => chars.min(self.len) as u32,
        }
    }

    fn chars(&self, units: u32) -> usize {
        let Some(text) = &self.text else {
            return (units as usize).min(self.len);
        };
        let mut seen = 0;
        let before = |c: &char| {
            seen += c.len_utf16() as u32;
            seen <= units
        };
        text.chars().take_while(before).count()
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
    pub letters: Letters,
    pub row: i32,
    pub width: i32,
    pub height: i32,
    /// Empty pixels that may be scrolled in above the text, so that nothing covers its start.
    pub lead: i32,
    pub wrap: bool,
    /// Some line that was in view has ink outside of its rows, so rows cannot be drawn alone.
    pub tall: bool,
    pieces: HashMap<Place, Rc<Piece>>,
}

impl Page {
    pub fn new(write: IDWriteFactory, letters: Letters, wrap: bool) -> Self {
        let mut page = Self {
            write,
            row: letters.row,
            letters,
            width: 1,
            height: 1,
            lead: 0,
            wrap,
            tall: false,
            pieces: HashMap::new(),
        };
        page.set_wrap(wrap);
        page
    }

    pub fn set_letters(&mut self, letters: Letters) {
        (self.row, self.letters) = (letters.row, letters);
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
            let _ = self.letters.format.SetWordWrapping(mode);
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
        self.tall = false;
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
        let text = doc.text().slice(start..end);
        let wide: Vec<u16> = text.chunks().flat_map(str::encode_utf16).collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let (layout, ink) = unsafe {
            let layout = self
                .write
                .CreateTextLayout(&wide, &self.letters.format, self.width as f32, ENOUGH);
            let layout = layout.expect("DirectWrite could not lay out the text");
            let _ = layout.GetMetrics(&mut metrics);
            let ink = layout.GetOverhangMetrics();
            (layout, ink)
        };
        let height = metrics.lineCount.max(1) as i32 * self.row;
        let over = ink.map_or((0, 0), |ink| {
            let below = ink.bottom + ENOUGH - height as f32;
            (ink.top.max(0.0).ceil() as i32, below.max(0.0).ceil() as i32)
        });
        self.tall |= over != (0, 0);
        let piece = Rc::new(Piece {
            layout,
            start: Cell::new(start),
            len: end - start,
            height,
            width: metrics.widthIncludingTrailingWhitespace.ceil() as i32,
            text: (wide.len() > end - start).then(|| text.to_string()),
            tall: over != (0, 0) || wide.iter().any(|unit| may_be_tall(*unit)),
            over,
        });
        self.pieces.insert(place, piece.clone());
        piece
    }

    // The scrollbar measures the text in lines and in full rows of characters, because the document
    // knows both at once. The real rows are only known for the pieces in view.

    /// About how many characters fit in a row.
    fn columns(&self) -> f64 {
        let fit = f64::from(self.width) / f64::from(self.letters.digit);
        if self.wrap { fit.max(1.0) } else { PIECE as f64 }
    }

    /// Where a piece starts and ends in this measure.
    fn span(&self, doc: &Document, (line, part): Place) -> (f64, f64) {
        let (start, end) = (doc.line_start(line) + part * PIECE, doc.line_end(line));
        let is_last = start + PIECE >= end;
        let measure = |line: usize, at: usize| line as f64 + at as f64 / self.columns();
        let end = measure(line + usize::from(is_last), end.min(start + PIECE));
        (measure(line, start), end)
    }

    fn last(doc: &Document) -> Place {
        let line = doc.lines() - 1;
        (line, Self::parts(doc, line) - 1)
    }

    /// How much text there is above the page and below it.
    fn hidden(&self, doc: &Document, view: &View, shown: &[Shown]) -> Option<(f64, f64)> {
        let part = |(place, _, piece): &Shown, pixels: i32| {
            let (start, end) = self.span(doc, *place);
            start + (end - start) * f64::from(pixels.clamp(0, piece.height)) / f64::from(piece.height)
        };
        let (first, last) = (shown.first()?, shown.last()?);
        let (_, all) = self.span(doc, Self::last(doc));
        Some((part(first, view.offset), all - part(last, self.height - last.1)))
    }

    /// About how much of the text fits in the page, and where the page is, from 0 at the start to
    /// 1 at the end. None when all of it is in view.
    pub fn in_view(&self, doc: &Document, view: &View, shown: &[Shown]) -> Option<(f64, f64)> {
        let (above, below) = self.hidden(doc, view, shown)?;
        let rows = (doc.len() as f64 / self.columns()).max(doc.lines() as f64);
        let fit = f64::from(self.height) / f64::from(self.row) / rows;
        (above + below > 1e-6).then(|| (fit, above / (above + below)))
    }

    /// Moves the page to a place that `in_view` gives.
    pub fn go_to(&mut self, doc: &Document, view: &mut View, place: f64) {
        if place <= 0.0 || place >= 1.0 {
            (view.top, view.offset) = if place <= 0.0 {
                ((0, 0), -self.lead)
            } else {
                (Self::last(doc), i32::MAX)
            };
            return self.settle(doc, view);
        }
        // How much is out of view depends on what is in view there, which the first time is a guess.
        for _ in 0..2 {
            let shown = self.shown(doc, view);
            let Some((above, below)) = self.hidden(doc, view, &shown) else {
                return;
            };
            let top = (above + below) * place;
            let (mut line, mut after) = (0, doc.lines());
            while after - line > 1 {
                let middle = line + (after - line) / 2;
                if self.span(doc, (middle, 0)).0 <= top {
                    line = middle;
                } else {
                    after = middle;
                }
            }
            let chars = (top - self.span(doc, (line, 0)).0) * self.columns();
            view.top = (line, (chars as usize / PIECE).min(Self::parts(doc, line) - 1));
            let rows = f64::from(self.piece(doc, view.top).height / self.row);
            let (start, end) = self.span(doc, view.top);
            view.offset = ((top - start) / (end - start) * rows).floor() as i32 * self.row;
        }
        self.settle(doc, view);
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

    /// The pieces in view.
    pub fn shown(&mut self, doc: &Document, view: &View) -> Vec<Shown> {
        let mut y = -view.offset;
        let mut place = Some(view.top);
        let mut shown = Vec::new();
        while let Some(here) = place.filter(|_| y < self.height) {
            let piece = self.piece(doc, here);
            shown.push((here, y, piece.clone()));
            y += piece.height;
            place = Self::after(doc, here);
        }
        self.forget_far(&shown);
        shown
    }

    /// A layout takes many times the memory of its text, so only the ones near the view stay.
    fn forget_far(&mut self, shown: &[Shown]) {
        let size = |piece: &Rc<Piece>| piece.len + 50;
        let all: usize = self.pieces.values().map(size).sum();
        let near: usize = shown.iter().map(|(.., piece)| size(piece)).sum();
        if let (Some(first), Some(last)) = (shown.first(), shown.last())
            && all > near * 3 + 10_000
        {
            self.pieces.retain(|place, _| (first.0..=last.0).contains(place));
        }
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
        let shown = self.shown(doc, view);
        self.caret_among(&shown, doc, view)
    }

    pub fn caret_among(&self, shown: &[Shown], doc: &Document, view: &View) -> Option<(i32, i32)> {
        let at = doc.selection().head;
        let place = Self::place(doc, at);
        let (_, top, piece) = shown.iter().find(|(here, ..)| *here == place)?;
        let (x, y) = self.caret_in(piece, at, view.row_end);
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
        let Some((_, top, piece)) = inside.or(shown.last()) else {
            return (doc.selection().head, view.row_end);
        };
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

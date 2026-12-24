//! The state of the window: tabs, caret, mouse, and what must be drawn again after each action.
//!
//! Nothing here may show a dialog: while one is open Windows keeps sending messages to the window,
//! and they need the state. Dialogs are in `mod.rs` and `files.rs`, which hold it only in between.

mod search;

use super::{
    instead,
    page::{Page, Shown, View},
    paint::{self, Canvas, DARK, Icon, LIGHT, Letters, Theme, rect},
    system::{self, Row, State},
};
use notepad_rs::{
    document::{Change, Document, Kind, Selection},
    format::Encoding,
    load::{Loaded, load},
    notepad::Note,
    session::{self, Font, Saved, Saver, Session, Store},
    text::Text,
};
use ropey::Rope;
use std::{
    fs::{self, File},
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc::TryRecvError,
    time::{Instant, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{DirectWrite::*, Gdi::*},
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    core::*,
};

pub const BLINK: usize = 1;
pub const KEEP: usize = 2;
pub const DRAG: usize = 3;
pub const COUNT: usize = 4;
pub const SLIDE: usize = 5;
pub const REPEAT: usize = 6;
/// Posted to show the messages in `notices`.
pub const NOTICE: u32 = WM_APP;
/// Posted by the thread that searches when it has an answer.
pub const ANSWER: u32 = WM_APP + 1;
#[cfg(debug_assertions)]
pub const RESCALE: u32 = WM_APP + 2;
/// Posted by the thread that looks for the notes of the Windows Notepad.
pub const NOTES: u32 = WM_APP + 5;
/// Posted to ask whether the Windows Notepad goes, and when that is done.
pub const REMOVE: u32 = WM_APP + 6;
pub const REMOVED: u32 = WM_APP + 7;
/// Posted with the newest version.
pub const UPDATE: u32 = WM_APP + 8;
/// Posted by the thread that writes the session when it is on the disk.
pub const SAVED: u32 = WM_APP + 3;
/// Posted to open the files that another start of the program gave to this one.
pub const GIVEN: u32 = WM_APP + 4;

const CLOSED: usize = 20;
/// In percent.
const ZOOM: (u32, u32, u32) = (50, 100, 500);
/// The width of the button of the menu, which is the icon.
const MENU: i32 = 42;
/// How long a tab takes to get to its place, in seconds.
const SLIDING: f32 = 0.13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Command {
    New = 100,
    Open,
    Save,
    SaveAs,
    CloseTab,
    Reopen,
    NextTab,
    PreviousTab,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    Exit,
    Find,
    Replace,
    FindNext,
    FindPrevious,
    WordWrap,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    SetDefault,
    MoveTabLeft,
    MoveTabRight,
    Font,
    Update,
}

impl Command {
    pub fn from_id(id: u16) -> Option<Self> {
        use Command::*;
        let all = [
            New,
            Open,
            Save,
            SaveAs,
            CloseTab,
            Reopen,
            NextTab,
            PreviousTab,
            Undo,
            Redo,
            Cut,
            Copy,
            Paste,
            Delete,
            SelectAll,
            Exit,
            Find,
            Replace,
            FindNext,
            FindPrevious,
            WordWrap,
            ZoomIn,
            ZoomOut,
            ZoomReset,
            SetDefault,
            Update,
            MoveTabLeft,
            MoveTabRight,
            Font,
        ];
        all.into_iter().find(|command| *command as u16 == id)
    }
}

/// The parts of the window that react to the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    None,
    Menu,
    /// The arrows at the sides of the tabs, when they do not fit.
    Earlier,
    Later,
    Tab(usize),
    CloseTab(usize),
    Add,
    Caption,
    Minimize,
    Maximize,
    Close,
    Scrollbar,
    Text,
}

enum Drag {
    None,
    /// Selecting by characters (1), words (2) or lines (3), from what was first clicked.
    Text(u32, Range<usize>),
    /// Holding the scrollbar this far below the top of its thumb.
    Scroll(i32),
    /// Holding the active tab.
    Tab(Held),
    /// Holding an arrow that moves the tabs to one side (-1) or the other (1).
    Arrow(i32),
}

#[derive(Clone, Copy)]
struct Held {
    /// How far from the left edge of the tab the mouse has it.
    grab: i32,
    /// Where the mouse was pressed.
    from: i32,
    /// The left edge of the tab, since the mouse went far enough to take it along.
    left: Option<i32>,
    /// Where the tab was among the others.
    place: usize,
}

pub struct Tab {
    pub id: u64,
    pub name: String,
    pub path: Option<PathBuf>,
    pub stamp: Option<u64>,
    /// None until the tab is shown for the first time.
    pub doc: Option<Document>,
    /// How the tab was in the last session, until it is shown.
    record: session::Tab,
    view: View,
    /// The revision that is already kept on the disk.
    kept: Option<u64>,
    /// How far from its place the tab was drawn at some moment, from which it slides there.
    slide: Option<(i32, Instant)>,
}

impl Tab {
    fn from_record(record: session::Tab) -> Self {
        Self {
            id: record.id,
            name: record.name.clone(),
            path: record.path.as_ref().map(PathBuf::from),
            stamp: record.stamp,
            doc: None,
            view: View {
                top: (record.top, 0),
                ..View::default()
            },
            record,
            kept: None,
            slide: None,
        }
    }

    /// How far from its place the tab is now, in pixels to the right.
    fn aside(&self) -> i32 {
        let Some((from, start)) = self.slide else { return 0 };
        let rest = 1.0 - start.elapsed().as_secs_f32() / SLIDING;
        (from as f32 * rest.max(0.0).powi(3)).round() as i32
    }

    /// An empty note without a file has nothing to keep.
    pub fn is_unsaved(&self) -> bool {
        match &self.doc {
            Some(doc) => doc.is_modified() && !(doc.is_empty() && self.path.is_none()),
            None => self.record.unsaved,
        }
    }

    fn is_blank(&self) -> bool {
        self.path.is_none() && !self.is_unsaved()
    }

    /// An empty text for a file that does not exist yet is nothing to lose.
    fn has_text_to_lose(&self) -> bool {
        let is_nothing = self.stamp.is_none() && self.doc.as_ref().is_some_and(Document::is_empty);
        self.is_unsaved() && !is_nothing
    }

    fn record(&self) -> session::Tab {
        let Some(doc) = &self.doc else {
            return self.record.clone();
        };
        session::Tab {
            id: self.id,
            name: self.name.clone(),
            path: self.path.as_ref().map(|path| path.to_string_lossy().into_owned()),
            unsaved: self.is_unsaved(),
            encoding: doc.encoding,
            line_ending: doc.line_ending,
            anchor: doc.selection().anchor,
            caret: doc.selection().head,
            top: self.view.top.0,
            stamp: self.stamp,
        }
    }
}

/// Where the tabs are in the bar.
struct Strip {
    /// Of one tab.
    width: i32,
    /// The left edge of the first tab, which may be out of view.
    first: i32,
    /// The part of the bar that shows tabs.
    start: i32,
    end: i32,
    /// The width of the arrows on both sides of it. 0 when all tabs fit.
    arrow: i32,
}

/// A tab that is shown while the user is asked whether to save it before it closes.
pub struct Asked {
    pub id: u64,
    pub name: String,
    /// The tab that was active before the question, and where the tabs were.
    before: u64,
    tabs_left: i32,
}

struct Closed {
    tab: session::Tab,
    /// Only until it is on the disk.
    text: Option<Rope>,
    /// The text was sent to the disk.
    kept: bool,
}

pub struct App {
    pub window: HWND,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub notices: Vec<String>,
    closed: Vec<Closed>,
    next_id: u64,
    store: Store,
    saver: Saver,
    /// What was sent to the disk and is not there yet.
    saving: Vec<Saved>,
    keeping: bool,

    write: IDWriteFactory,
    page: Page,
    label: IDWriteTextFormat,
    status: IDWriteTextFormat,
    theme: &'static Theme,
    scale: f32,
    width: i32,
    height: i32,

    focused: bool,
    caret_on: bool,
    blinks: u32,
    caret: Option<RECT>,
    /// The first half of a character that Windows sends in two messages.
    half: Option<u16>,

    hover: Part,
    pressed: Part,
    drag: Drag,
    clicks: (u32, i32, POINT),
    wheel: i32,
    wheel_across: i32,
    /// Pixels of the tabs that are past the left side, when they do not fit.
    tabs_left: i32,
    /// The offer to import the notes of the Windows Notepad had its answer.
    pub offered: bool,
    /// None when Windows cannot give it.
    icon: Option<Icon>,

    /// What moves in the scrollbar, where it was last drawn. None when all text is in view.
    thumb: Option<RECT>,
    zoom: u32,
    /// The one that was chosen, also when it is not installed any more.
    font: Font,
    search: search::Search,
    /// The panel to find text, which is a window of its own over this one.
    panel: Option<(HWND, RECT)>,
}

fn icon(scale: f32) -> Option<Icon> {
    Icon::new((16.0 * scale).round() as i32).ok()
}

fn letters(write: &IDWriteFactory, font: &Font, scale: f32, zoom: u32) -> Result<Letters> {
    let scale = scale * zoom as f32 / 100.0;
    Letters::new(write, font, 15.0 * scale, (23.0 * scale).round() as i32)
}

/// The fonts of the names of the tabs and of the line and column.
fn label_fonts(write: &IDWriteFactory, scale: f32) -> Result<(IDWriteTextFormat, IDWriteTextFormat)> {
    let label = paint::label_format(write, 13.0 * scale)?;
    let status = paint::label_format(write, 12.0 * scale)?;
    unsafe { status.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)? };
    Ok((label, status))
}

impl App {
    /// Opens the last session, and in front of it the files that the program was started with.
    pub fn new(window: HWND, folder: PathBuf, session: Session, files: &[PathBuf]) -> Result<Self> {
        let scale = unsafe { GetDpiForWindow(window) } as f32 / 96.0;
        let write: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let zoom = session.zoom.unwrap_or(ZOOM.1).clamp(ZOOM.0, ZOOM.2);
        let font = session.font.unwrap_or_default();
        let letters = letters(&write, &font, scale, zoom)?;
        let page = Page::new(write.clone(), letters, !session.no_wrap);
        let (label, status) = label_fonts(&write, scale)?;
        let dark = system::is_dark();
        system::set_dark(window, dark);
        let ids = session.tabs.iter().chain(&session.closed).map(|tab| tab.id);
        let mut app = Self {
            window,
            next_id: ids.max().unwrap_or(0) + 1,
            active: 0,
            notices: Vec::new(),
            tabs: session.tabs.into_iter().map(Tab::from_record).collect(),
            closed: session
                .closed
                .into_iter()
                .map(|tab| Closed {
                    tab,
                    text: None,
                    kept: true,
                })
                .collect(),
            store: Store::new(folder.clone()),
            saver: Saver::new(Store::new(folder), post(window, SAVED)),
            saving: Vec::new(),
            keeping: false,
            write,
            page,
            label,
            status,
            theme: if dark { &DARK } else { &LIGHT },
            scale,
            icon: icon(scale),
            offered: session.offered,
            width: 0,
            height: 0,
            focused: false,
            caret_on: true,
            blinks: 0,
            caret: None,
            half: None,
            hover: Part::None,
            pressed: Part::None,
            drag: Drag::None,
            clicks: (0, 0, POINT::default()),
            wheel: 0,
            wheel_across: 0,
            tabs_left: 0,
            thumb: None,
            zoom,
            font,
            search: search::Search::default(),
            panel: None,
        };
        if app.tabs.is_empty() {
            app.add_blank();
        }
        // The text of the last active tab is not read when a file goes in front of it.
        app.active = session.active.min(app.tabs.len() - 1);
        if !app.open(files) {
            app.activate(app.active);
        }
        Ok(app)
    }

    fn px(&self, size: i32) -> i32 {
        (size as f32 * self.scale).round() as i32
    }

    // Places

    pub fn bar_height(&self) -> i32 {
        self.px(40)
    }

    fn text_area(&self) -> RECT {
        rect(
            self.px(20),
            self.bar_height() + self.px(10),
            self.width - self.px(20),
            self.height - self.px(26),
        )
    }

    fn scrollbar(&self) -> RECT {
        rect(self.width - self.px(12), self.bar_height(), self.width, self.height)
    }

    fn status_area(&self) -> RECT {
        rect(0, self.height - self.px(26), self.width - self.px(12), self.height)
    }

    fn buttons(&self) -> i32 {
        self.width - 3 * self.px(46)
    }

    /// Tabs get narrower only as far as their names can be read. From there on they scroll.
    fn strip(&self) -> Strip {
        let (start, end) = (self.px(MENU + 6), self.buttons() - self.px(66));
        let count = self.tabs.len() as i32;
        let (mut width, mut arrow) = ((end - start) / count, 0);
        if count > 1 && width < self.px(120) {
            arrow = self.px(24);
            width = self.px(120).min(end - start - 2 * arrow);
        }
        Strip {
            width: width.clamp(self.px(60), self.px(170)),
            first: start + arrow - self.tabs_left,
            start: start + arrow,
            end: end - arrow,
            arrow,
        }
    }

    /// The place of a tab, where the mouse finds it.
    fn tab_area(&self, tab: usize) -> RECT {
        let Strip { width, first, .. } = self.strip();
        let left = first + tab as i32 * width;
        rect(left, self.px(7), left + width, self.bar_height())
    }

    /// Where a tab is drawn: with the mouse that holds it, or on the way to its place.
    fn drawn_area(&self, tab: usize) -> RECT {
        let area = self.tab_area(tab);
        let left = match self.drag {
            Drag::Tab(Held { left: Some(left), .. }) if tab == self.active => left,
            _ => area.left + self.tabs[tab].aside(),
        };
        rect(left, area.top, left + area.right - area.left, area.bottom)
    }

    /// Whether some of a tab is out of view. Its button to close it does not work then, as it may be
    /// all that is left to press to see the tab.
    fn is_cut(&self, area: RECT) -> bool {
        let Strip { start, end, .. } = self.strip();
        area.left < start || area.right > end
    }

    fn close_area(&self, area: RECT) -> RECT {
        let (size, right) = (self.px(24), area.right - self.px(5));
        let top = (area.top + area.bottom - size) / 2;
        rect(right - size, top, right, top + size)
    }

    /// The arrows at the start and at the end of the tabs. They have no width when all tabs fit.
    fn arrow_areas(&self) -> [RECT; 2] {
        let Strip { start, end, arrow, .. } = self.strip();
        let area = |left: i32| rect(left, 0, left + arrow, self.bar_height());
        [area(start - arrow), area(end)]
    }

    fn add_area(&self) -> RECT {
        let strip = self.strip();
        let left = (strip.first + self.tabs.len() as i32 * strip.width).min(strip.end + strip.arrow);
        let left = if strip.arrow > 0 { strip.end + strip.arrow } else { left };
        rect(left, 0, left + self.px(42), self.bar_height())
    }

    pub fn part_at(&self, x: i32, y: i32) -> Part {
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return Part::None;
        }
        if y >= self.bar_height() {
            let bar = inside(self.scrollbar()) && self.thumb.is_some();
            return if bar { Part::Scrollbar } else { Part::Text };
        }
        if x < self.px(MENU) {
            return Part::Menu;
        }
        if x >= self.buttons() {
            return [Part::Minimize, Part::Maximize, Part::Close][((x - self.buttons()) / self.px(46)).min(2) as usize];
        }
        if inside(self.add_area()) {
            return Part::Add;
        }
        let [earlier, later] = self.arrow_areas();
        if inside(earlier) || inside(later) {
            return if inside(earlier) { Part::Earlier } else { Part::Later };
        }
        if x >= earlier.right && x < later.left {
            for tab in 0..self.tabs.len() {
                let area = self.tab_area(tab);
                if inside(self.close_area(area)) && !self.is_cut(area) {
                    return Part::CloseTab(tab);
                }
                if inside(area) {
                    return Part::Tab(tab);
                }
            }
        }
        Part::Caption
    }

    // Drawing again

    fn redraw(&self, area: RECT) {
        unsafe {
            let _ = InvalidateRect(Some(self.window), Some(&area), false);
        }
    }

    pub fn redraw_all(&self) {
        self.redraw(rect(0, 0, self.width, self.height));
    }

    pub fn redraw_bar(&self) {
        self.redraw(rect(0, 0, self.width, self.bar_height()));
    }

    fn redraw_page(&self) {
        self.redraw(rect(0, self.bar_height(), self.width, self.height));
    }

    /// Rows of the page, from one side of the window to the scrollbar.
    fn redraw_rows(&self, top: i32, bottom: i32) {
        if self.page.tall {
            return self.redraw_page();
        }
        let area = self.text_area();
        let (top, bottom) = ((area.top + top).max(area.top), (area.top + bottom).min(area.bottom));
        if top < bottom {
            self.redraw(rect(0, top, self.scrollbar().left, bottom));
        }
    }

    pub fn doc(&self) -> &Document {
        self.tabs[self.active].doc.as_ref().expect("the active tab is loaded")
    }

    /// The parts that are borrowed together to work on the active tab.
    fn parts(&mut self) -> (&mut Document, &mut View, &mut Page) {
        let tab = &mut self.tabs[self.active];
        (
            tab.doc.as_mut().expect("the active tab is loaded"),
            &mut tab.view,
            &mut self.page,
        )
    }

    pub fn resize(&mut self, width: i32, height: i32) {
        (self.width, self.height) = (width, height);
        if width <= 0 {
            return; // minimized
        }
        let area = self.text_area();
        self.page.resize(area.right - area.left, area.bottom - area.top);
        let (doc, view, page) = self.parts();
        page.settle(doc, view);
        self.reveal_tab();
        self.redraw_all();
        self.place_caret();
    }

    pub fn minimized(&mut self) {
        paint::release();
        self.width = 0;
    }

    pub fn rescale(&mut self, dpi: u32) {
        self.scale = dpi as f32 / 96.0;
        self.icon = icon(self.scale);
        if let Ok(fonts) = label_fonts(&self.write, self.scale) {
            (self.label, self.status) = fonts;
        }
        self.letters_changed();
    }

    fn letters_changed(&mut self) {
        let (row, digit) = (self.page.row, self.page.letters.digit);
        if let Ok(letters) = letters(&self.write, &self.font, self.scale, self.zoom) {
            self.page.set_letters(letters);
        }
        // The same rows stay at the top.
        for tab in &mut self.tabs {
            let view = &mut tab.view;
            view.offset = view.offset / row * self.page.row;
            view.left = (view.left as f32 * self.page.letters.digit / digit) as i32;
            view.column = None;
        }
        let (width, height) = (self.width, self.height);
        self.resize(width, height);
        self.set_focus(self.focused);
        self.redraw_all();
    }

    fn set_zoom(&mut self, zoom: u32) {
        let zoom = zoom.clamp(ZOOM.0, ZOOM.2);
        if self.zoom != zoom {
            self.zoom = zoom;
            self.letters_changed();
            self.keep_soon();
        }
    }

    /// The font that was chosen, and the one that is used.
    pub fn fonts(&self) -> (Font, Font) {
        (self.font.clone(), self.page.letters.font.clone())
    }

    pub fn set_font(&mut self, font: Font) {
        if self.font != font {
            self.font = font;
            self.letters_changed();
            self.keep_soon();
        }
    }

    fn set_wrap(&mut self, wrap: bool) {
        self.page.set_wrap(wrap);
        for tab in &mut self.tabs {
            tab.view = View {
                top: tab.view.top,
                ..View::default()
            };
        }
        let before = self.doc().selection();
        let (doc, view, page) = self.parts();
        page.settle(doc, view);
        self.redraw_page();
        self.selection_changed(before, true);
        self.keep_soon();
    }

    /// The theme and the scale, for the panel.
    pub fn look(&self) -> (&'static Theme, f32) {
        (self.theme, self.scale)
    }

    pub fn write(&self) -> IDWriteFactory {
        self.write.clone()
    }

    pub fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    /// Where the panel to find text is, or None when it is closed.
    pub fn set_panel(&mut self, panel: Option<(HWND, RECT)>) {
        self.panel = panel;
        self.page.lead = panel.map_or(0, |(_, area)| (area.bottom - self.text_area().top).max(0));
        let (doc, view, page) = self.parts();
        let before = view.offset;
        page.settle(doc, view);
        if view.offset != before {
            self.redraw_page();
        }
        self.uncover_caret();
        self.place_caret();
        // Without the keyboard, the caret only shows while there is a panel.
        self.wake_caret();
    }

    pub fn look_changed(&mut self) {
        let theme = if system::is_dark() { &DARK } else { &LIGHT };
        if !std::ptr::eq(theme, self.theme) {
            self.theme = theme;
            system::set_dark(self.window, std::ptr::eq(theme, &DARK));
        }
        paint::release();
        self.redraw_all();
    }

    /// Draws the parts of the window that Windows has marked, each by itself.
    pub fn paint(&mut self) {
        let mut paint = PAINTSTRUCT::default();
        unsafe {
            let dc = BeginPaint(self.window, &mut paint);
            for part in paint::marked(dc, paint.rcPaint) {
                self.draw(dc, part);
            }
            let _ = EndPaint(self.window, &paint);
        }
    }

    /// Draws the window for whoever asks Windows for a picture of it.
    pub fn print(&mut self, dc: HDC) {
        self.draw(dc, rect(0, 0, self.width, self.height));
    }

    fn draw(&mut self, dc: HDC, part: RECT) {
        let area = self.text_area();
        let has_scrollbar = part.right > self.scrollbar().left && part.bottom > self.scrollbar().top;
        let (doc, view, page) = self.parts();
        let shown = if has_scrollbar || (part.bottom > area.top && part.top < area.bottom) {
            page.shown(doc, view)
        } else {
            Vec::new()
        };
        if has_scrollbar {
            self.thumb = self.find_thumb(&shown);
        }
        // Each of the three has strips of its own, so that nothing goes over into the next one.
        let between = |top: i32, bottom: i32| {
            let (left, right) = (part.left.max(0), part.right.min(self.width));
            rect(left, part.top.max(top), right, part.bottom.min(bottom))
        };
        let below = area.bottom.max(area.top);
        let with_scrollbar = |canvas: &Canvas| {
            if has_scrollbar {
                self.draw_scrollbar(canvas);
            }
        };
        paint::draw(&self.write, dc, between(0, area.top), |canvas| {
            self.draw_bar(canvas);
            // The shapes of the tabs go on below the bar.
            canvas.fill(rect(0, self.bar_height(), self.width, area.top), self.theme.paper);
            with_scrollbar(canvas);
        });
        paint::draw(&self.write, dc, between(area.top, below), |canvas| {
            self.draw_text(canvas, &shown);
            with_scrollbar(canvas);
        });
        paint::draw(&self.write, dc, between(below, self.height), |canvas| {
            self.draw_status(canvas);
            with_scrollbar(canvas);
        });
    }

    fn draw_text(&self, canvas: &Canvas, shown: &[Shown]) {
        let (theme, area, part) = (self.theme, self.text_area(), canvas.area);
        let text_left = area.left - self.tabs[self.active].view.left;
        let (doc, selected) = (self.doc(), self.doc().selection().range());
        canvas.fill(part, theme.paper);
        for (_, y, piece) in shown {
            let y = area.top + y;
            let (up, down) = piece.over;
            if y - up >= part.bottom || y + piece.height + down <= part.top {
                continue;
            }
            let (start, end) = (piece.start(), piece.start() + piece.len);
            let (from, to) = (selected.start.max(start), selected.end.min(end));
            if from < to {
                for spot in piece.areas(from - start, to - start) {
                    let (left, top) = (text_left as f32 + spot.left, y + spot.top.round() as i32);
                    let right = (left + spot.width).ceil() as i32;
                    canvas.fill(rect(left as i32, top, right, top + self.page.row), theme.selection);
                }
            }
            // A selected line ending shows as a small mark, also in an empty line.
            if selected.start <= end && selected.end > end && doc.line_end(doc.line_of(start)) == end {
                let at = piece.areas(piece.len, piece.len);
                let (x, top) = at.first().map_or((0.0, 0.0), |spot| (spot.left, spot.top));
                let (left, top) = (text_left + x as i32, y + top.round() as i32);
                canvas.fill(rect(left, top, left + self.px(6), top + self.page.row), theme.selection);
            }
            canvas.layout(text_left, y, &piece.layout, theme.ink, piece.tall);
        }
        if text_left < area.left {
            // Past the side, text stops where the margin starts.
            canvas.fill(rect(0, area.top, area.left - self.px(2), area.bottom), theme.paper);
        }
        if let Some(caret) = self
            .caret
            .filter(|_| self.caret_on && (self.focused || self.panel.is_some()))
        {
            canvas.fill(caret, theme.rust);
        }
    }

    fn draw_status(&self, canvas: &Canvas) {
        let area = self.status_area();
        canvas.fill(rect(0, area.top, self.width, area.bottom), self.theme.paper);
        let doc = self.doc();
        let line = doc.line_of(doc.selection().head);
        let column = doc.selection().head - doc.line_start(line);
        let mut text = format!("Ln {}, Col {}", line + 1, column + 1);
        if self.zoom != ZOOM.1 {
            text = format!("{}%     {text}", self.zoom);
        }
        canvas.text(
            rect(0, area.top, area.right - self.px(8), area.bottom),
            &text,
            &self.status,
            self.theme.soft,
        );
    }

    fn draw_scrollbar(&self, canvas: &Canvas) {
        canvas.fill(self.scrollbar(), self.theme.paper);
        if let Some(thumb) = self.thumb {
            let held = self.hover == Part::Scrollbar || matches!(self.drag, Drag::Scroll(_));
            let color = if held { self.theme.soft } else { self.theme.hover };
            canvas.fill_round(thumb, self.px(3) as f32, color);
        }
    }

    fn draw_bar(&self, canvas: &Canvas) {
        let theme = self.theme;
        let (height, line) = (self.bar_height(), self.scale * 1.1);
        let unit = |size: f32| size * self.scale;
        canvas.fill(rect(0, 0, self.width, height), theme.bar);
        // The active one may be moving over the others.
        let others = (0..self.tabs.len()).filter(|tab| *tab != self.active);
        for tab in others.chain([self.active]) {
            self.draw_tab(canvas, tab);
        }
        // Tabs that do not fit end behind the buttons.
        let (add, [earlier, later]) = (self.add_area(), self.arrow_areas());
        canvas.fill(rect(0, 0, earlier.right, height), theme.bar);
        canvas.fill(rect(add.left.min(later.left), 0, self.width, height), theme.bar);

        let button = |part: Part, area: RECT, color: u32| {
            if self.hover == part {
                canvas.fill(area, color);
            }
            (
                (area.left + area.right) as f32 / 2.0,
                (area.top + area.bottom) as f32 / 2.0,
            )
        };
        let (x, y) = button(Part::Menu, rect(0, 0, self.px(MENU), height), theme.hover);
        if let Some(icon) = &self.icon {
            canvas.icon((self.px(MENU) - icon.size) / 2, (height - icon.size) / 2, icon);
        } else {
            for row in [-3.5, 0.0, 3.5] {
                let (left, right) = ((x - unit(6.0), y + unit(row)), (x + unit(6.0), y + unit(row)));
                canvas.line(left, right, line, theme.ink);
            }
        }
        if earlier.left < earlier.right {
            let (left, last) = (self.tabs_left, self.tabs_past());
            for (part, area, way, more) in [
                (Part::Earlier, earlier, -1.0, left > 0),
                (Part::Later, later, 1.0, left < last),
            ] {
                let (x, y) = button(part, area, if more { theme.hover } else { theme.bar });
                let (color, tip) = (if more { theme.ink } else { theme.hover }, (x + unit(2.0 * way), y));
                for side in [-4.5, 4.5] {
                    canvas.line((x - unit(2.0 * way), y + unit(side)), tip, line, color);
                }
            }
        }
        let (x, y) = button(Part::Add, add, theme.hover);
        canvas.line((x - unit(5.0), y), (x + unit(5.0), y), line, theme.ink);
        canvas.line((x, y - unit(5.0)), (x, y + unit(5.0)), line, theme.ink);

        let place = |n: i32| {
            let left = self.buttons() + n * self.px(46);
            rect(left, 0, if n == 2 { self.width } else { left + self.px(46) }, height)
        };
        let (x, y) = button(Part::Minimize, place(0), theme.hover);
        canvas.line((x - unit(5.0), y), (x + unit(5.0), y), line, theme.ink);
        let (x, y) = button(Part::Maximize, place(1), theme.hover);
        let square = |dx: f32, dy: f32, size: f32| {
            let (left, top) = ((x + unit(dx)) as i32, (y + unit(dy)) as i32);
            rect(left, top, left + unit(size) as i32, top + unit(size) as i32)
        };
        if unsafe { IsZoomed(self.window) }.as_bool() {
            canvas.outline(square(-2.5, -5.0, 8.0), unit(1.5), line, theme.ink);
            let back = if self.hover == Part::Maximize {
                theme.hover
            } else {
                theme.bar
            };
            canvas.fill(square(-5.0, -2.5, 8.0), back);
            canvas.outline(square(-5.0, -2.5, 8.0), unit(1.5), line, theme.ink);
        } else {
            canvas.outline(square(-5.0, -5.0, 10.0), unit(1.5), line, theme.ink);
        }
        let (x, y) = button(Part::Close, place(2), 0xC42B1C);
        self.draw_cross(
            canvas,
            x,
            y,
            unit(5.0),
            if self.hover == Part::Close { 0xFFFFFF } else { theme.ink },
        );
    }

    fn draw_tab(&self, canvas: &Canvas, n: usize) {
        let (theme, tab, area) = (self.theme, &self.tabs[n], self.drawn_area(n));
        if !canvas.shows(area) {
            return;
        }
        let unit = |size: f32| size * self.scale;
        let (active, over) = (
            n == self.active,
            matches!(self.hover, Part::Tab(t) | Part::CloseTab(t) if t == n),
        );
        if active || over {
            // The lower corners are below the bar, where they do not show.
            let shape = rect(area.left, area.top, area.right, area.bottom + self.px(8));
            canvas.fill_round(shape, unit(7.0), if active { theme.paper } else { theme.hover });
        }
        let close = self.close_area(area);
        let name = rect(area.left + self.px(12), area.top, close.left - self.px(2), area.bottom);
        let ink = if active { theme.ink } else { theme.soft };
        canvas.text(name, &tab.name, &self.label, ink);
        let (x, y) = (
            (close.left + close.right) as f32 / 2.0,
            (close.top + close.bottom) as f32 / 2.0,
        );
        if self.hover == Part::CloseTab(n) {
            canvas.fill_round(close, unit(5.0), if active { theme.hover } else { theme.bar });
        }
        if tab.is_unsaved() && self.hover != Part::CloseTab(n) {
            canvas.dot(x, y, unit(3.5), theme.rust);
        } else if !self.is_cut(area) {
            self.draw_cross(canvas, x, y, unit(3.5), theme.soft);
        }
    }

    fn draw_cross(&self, canvas: &Canvas, x: f32, y: f32, size: f32, color: u32) {
        canvas.line((x - size, y - size), (x + size, y + size), self.scale * 1.1, color);
        canvas.line((x + size, y - size), (x - size, y + size), self.scale * 1.1, color);
    }

    // Scrolling

    fn find_thumb(&self, shown: &[Shown]) -> Option<RECT> {
        let view = &self.tabs[self.active].view;
        let (part, place) = self.page.in_view(self.doc(), view, shown)?;
        let area = self.scrollbar();
        let (top, height) = (area.top + self.px(4), area.bottom - area.top - self.px(8));
        let size = ((f64::from(height) * part / (1.0 + part)) as i32)
            .max(self.px(28))
            .min(height);
        let top = top + (f64::from(height - size) * place) as i32;
        Some(rect(area.left + self.px(3), top, area.right - self.px(3), top + size))
    }

    fn drag_thumb(&mut self, y: i32, grab: i32) {
        let Some(thumb) = self.thumb else { return };
        let area = self.scrollbar();
        let room = (area.bottom - area.top - self.px(8) - (thumb.bottom - thumb.top)).max(1);
        let place = f64::from(y - grab - area.top - self.px(4)) / f64::from(room);
        let (doc, view, page) = self.parts();
        page.go_to(doc, view, place);
        self.redraw_page();
        self.place_caret();
    }

    pub fn scroll(&mut self, by: i32) {
        let (doc, view, page) = self.parts();
        let moved = page.scroll(doc, view, by);
        self.scrolled(moved);
        self.place_caret();
    }

    /// Moves what is already drawn, so that only the rows that came into view are drawn.
    fn scrolled(&mut self, by: i32) {
        if by == 0 {
            return;
        }
        let area = self.text_area();
        let moving = rect(0, area.top, self.scrollbar().left, area.bottom);
        // Windows marks what came into view, also from below the panel.
        let moved = by.abs() < area.bottom - area.top
            && !self.page.tall
            && !unsafe { GetUpdateRect(self.window, None, false) }.as_bool()
            && unsafe {
                let (area, window) = (Some(&raw const moving), self.window);
                ScrollWindowEx(window, 0, -by, area, area, None, None, SW_INVALIDATE) != 0
            };
        if !moved {
            return self.redraw_page();
        }
        if let Some(caret) = &mut self.caret {
            caret.top -= by;
            caret.bottom -= by;
        }
        self.redraw(self.scrollbar());
    }

    /// The wheel goes sideways when it is turned with Shift, or tilted.
    pub fn wheel_across(&mut self, delta: i32) {
        self.wheel_across += delta * self.page.row * 3;
        let by = self.wheel_across / 120;
        self.wheel_across -= by * 120;
        self.scroll_across(by);
    }

    fn scroll_across(&mut self, by: i32) {
        let (doc, view, page) = self.parts();
        if page.scroll_across(doc, view, by) {
            self.redraw_page();
            self.place_caret();
        }
    }

    pub fn wheel_zoom(&mut self, delta: i32) {
        self.wheel += delta;
        let steps = self.wheel / 120;
        self.wheel -= steps * 120;
        self.set_zoom(self.zoom.saturating_add_signed(steps * 10));
    }

    pub fn wheel(&mut self, delta: i32) {
        let mut lines = 3u32;
        unsafe {
            let place = Some((&raw mut lines).cast());
            let _ = SystemParametersInfoW(
                SPI_GETWHEELSCROLLLINES,
                0,
                place,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        // Some wheels and touchpads send small parts of a step.
        let step = if lines == u32::MAX {
            self.page.height
        } else {
            lines as i32 * self.page.row
        };
        self.wheel -= delta * step;
        let by = self.wheel / 120;
        self.wheel -= by * 120;
        self.scroll(by);
    }

    // The caret

    /// Draws the caret where it is now, and tells Windows, which puts there the window of input
    /// methods and the emoji panel. Comes after all that moves the text, and so the scrollbar is
    /// also looked at here.
    fn place_caret(&mut self) {
        let area = self.text_area();
        let (width, inset) = (self.px(2).max(1), self.px(2));
        let (doc, view, page) = self.parts();
        let row = page.row;
        let shown = page.shown(doc, view);
        let place = page
            .caret_among(&shown, doc, view)
            .filter(|(x, y)| *y > -row && *y < area.bottom - area.top && *x >= 0 && *x <= page.width);
        let caret = place.map(|(x, y)| {
            let (left, top) = (area.left + x - width / 2, area.top + y);
            rect(left, top + inset, left + width, top + row - inset)
        });
        if self.find_thumb(&shown) != self.thumb {
            self.redraw(self.scrollbar());
        }
        if caret != self.caret {
            for area in [self.caret, caret].into_iter().flatten() {
                self.redraw(area);
            }
            self.caret = caret;
        }
        if let Some(caret) = caret.filter(|_| self.focused) {
            unsafe {
                let _ = SetCaretPos(caret.left, caret.top);
            }
        }
    }

    pub fn caret_point(&self) -> Option<POINT> {
        self.caret.map(|caret| POINT {
            x: caret.left,
            y: caret.top,
        })
    }

    pub fn set_focus(&mut self, focused: bool) {
        self.focused = focused;
        unsafe {
            if focused {
                let _ = CreateCaret(self.window, None, 1, self.page.row);
            } else {
                let _ = DestroyCaret();
                let _ = KillTimer(Some(self.window), BLINK);
            }
        }
        self.wake_caret();
        self.place_caret();
    }

    /// Shows the caret and starts to blink from there.
    fn wake_caret(&mut self) {
        (self.caret_on, self.blinks) = (true, 0);
        if let Some(caret) = self.caret {
            self.redraw(caret);
        }
        let time = unsafe { GetCaretBlinkTime() };
        if self.focused && time != u32::MAX && time != 0 {
            unsafe {
                SetTimer(Some(self.window), BLINK, time, None);
            }
        }
    }

    pub fn blink(&mut self) {
        self.caret_on = !self.caret_on;
        self.blinks += 1;
        // After a while without typing it stays on, and the program does nothing at all.
        if self.blinks >= 20 && self.caret_on {
            unsafe {
                let _ = KillTimer(Some(self.window), BLINK);
            }
        }
        if let Some(caret) = self.caret {
            self.redraw(caret);
        }
    }

    // Moving and editing

    /// Draws what changed between two selections, and keeps the caret in view.
    fn selection_changed(&mut self, before: Selection, reveal: bool) {
        if reveal {
            let (doc, view, page) = self.parts();
            match page.reveal(doc, view) {
                Some(by) => self.scrolled(by),
                None => self.redraw_page(),
            }
            self.uncover_caret();
        }
        let after = self.doc().selection();
        if before != after && !(before.is_empty() && after.is_empty()) {
            let (old, new) = (before.range(), after.range());
            let starts = old.start.min(new.start)..old.start.max(new.start);
            let ends = old.end.min(new.end)..old.end.max(new.end);
            // From a caret to a selection, both ends may have moved over the same text.
            let (doc, view, page) = self.parts();
            for (_, y, piece) in page.shown(doc, view) {
                let end = piece.start() + piece.len;
                let touches = |r: &Range<usize>| !r.is_empty() && r.start <= end && r.end >= piece.start();
                if touches(&starts) || touches(&ends) {
                    self.redraw_rows(y, y + piece.height);
                }
            }
        }
        self.redraw(self.status_area());
        self.place_caret();
        self.wake_caret();
    }

    /// Scrolls when the panel is over the caret.
    fn uncover_caret(&mut self) {
        let Some((_, panel)) = self.panel else { return };
        self.place_caret();
        if let Some(caret) = self.caret
            && caret.top < panel.bottom
            && caret.right > panel.left
        {
            let (doc, view, page) = self.parts();
            let moved = page.scroll(doc, view, caret.top - panel.bottom);
            self.scrolled(moved);
        }
    }

    fn select(&mut self, selection: Selection) {
        let before = self.doc().selection();
        self.parts().0.select(selection);
        self.selection_changed(before, true);
    }

    /// Moves the caret to `at`, or extends the selection to there.
    fn go(&mut self, at: usize, extend: bool) {
        let anchor = if extend { self.doc().selection().anchor } else { at };
        self.select(Selection { anchor, head: at });
    }

    /// Runs an edit and draws only the lines that it changed.
    fn edit(&mut self, edit: impl FnOnce(&mut Document) -> Option<Change>) {
        // The places that a selection with the mouse started from are not the same any more.
        self.end_drag();
        let was_unsaved = self.tabs[self.active].is_unsaved();
        let (doc, view, page) = self.parts();
        let before = doc.selection();
        let places = |page: &mut Page, doc: &Document, view: &View| -> Vec<_> {
            page.shown(doc, view)
                .iter()
                .map(|(place, y, piece)| (*place, *y, piece.height))
                .collect()
        };
        let shown = places(page, doc, view);
        let Some(change) = edit(doc) else { return };
        (view.column, view.row_end) = (None, false);
        if change.lines_moved {
            page.forget_from(change.line);
        } else {
            page.forget_line(change.line);
        }
        page.settle(doc, view);
        let now = places(page, doc, view);
        let same = shown == now && !change.lines_moved;
        // Everything above the first difference is still right.
        let top = now
            .iter()
            .find(|(place, ..)| place.0 >= change.line)
            .map(|(_, y, _)| *y);
        let bottom = now
            .iter()
            .rfind(|(place, ..)| place.0 <= change.line)
            .map(|(_, y, height)| y + height);
        if shown.first().map(|p| (p.0, p.1)) != now.first().map(|p| (p.0, p.1)) {
            self.redraw_page();
        } else if let (true, Some(top), Some(bottom)) = (same, top, bottom) {
            self.redraw_rows(top, bottom);
        } else {
            self.redraw_rows(top.unwrap_or(0), i32::MAX / 2);
        }
        if !before.is_empty() && !change.lines_moved {
            self.redraw_page();
        }
        self.selection_changed(before, true);
        if was_unsaved != self.tabs[self.active].is_unsaved() {
            self.redraw_bar();
        }
        self.search_changed();
        self.keep_soon();
    }

    /// What is selected, which shares the memory of the text.
    pub fn selected(&self) -> Option<Rope> {
        let doc = self.doc();
        (!doc.selection().is_empty()).then(|| doc.selected_text().into())
    }

    pub fn insert(&mut self, text: Text, kind: Kind) {
        if !text.is_empty() {
            self.edit(|doc| Some(doc.insert_text(text, kind)));
        }
    }

    pub fn char(&mut self, unit: u16) {
        let pair = match (self.half.take(), unit) {
            (_, 0xD800..=0xDBFF) => {
                self.half = Some(unit);
                return;
            }
            (Some(high), 0xDC00..=0xDFFF) => vec![high, unit],
            _ => vec![unit],
        };
        match String::from_utf16_lossy(&pair).as_str() {
            "\r" => self.insert(self.doc().line_ending.as_str().into(), Kind::Other),
            text if text == "\t" || !text.contains(char::is_control) => self.insert(text.into(), Kind::Typing),
            _ => {}
        }
    }

    /// Movement and deletion. False when the key is not one of these.
    pub fn key(&mut self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let selection = self.doc().selection();
        let (at, range) = (selection.head, selection.range());
        // Left and right leave a selection by its side.
        let leave = !shift && !ctrl && !selection.is_empty();
        let rows = (self.page.height / self.page.row - 1).max(1);
        let (doc, view, page) = self.parts();
        let column = view.column;
        let mut keep_column = false;
        let row_end = std::mem::take(&mut view.row_end);
        let to = match key {
            VK_LEFT if leave => range.start,
            VK_RIGHT if leave => range.end,
            VK_LEFT if ctrl => doc.previous_word(at),
            VK_RIGHT if ctrl => doc.next_word(at),
            VK_LEFT => doc.previous(at),
            VK_RIGHT => doc.next(at),
            VK_HOME if ctrl => 0,
            VK_END if ctrl => doc.len(),
            VK_UP | VK_DOWN if ctrl => {
                view.row_end = row_end;
                let row = page.row;
                self.scroll(if key == VK_UP { -row } else { row });
                return true;
            }
            VK_HOME | VK_END => {
                view.row_end = row_end;
                page.row_edge(doc, view, key == VK_END)
            }
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                (view.row_end, keep_column) = (row_end, true);
                let step = match key {
                    VK_UP => -1,
                    VK_DOWN => 1,
                    VK_PRIOR => -rows,
                    _ => rows,
                };
                page.vertical(doc, view, step)
            }
            VK_BACK | VK_DELETE => {
                let to = match (key, ctrl) {
                    (VK_BACK, false) => doc.previous(at),
                    (VK_BACK, true) => doc.previous_word(at),
                    (_, false) => doc.next(at),
                    (_, true) => doc.next_word(at),
                };
                self.edit(|doc| doc.delete_to(to));
                return true;
            }
            _ => {
                view.row_end = row_end;
                return false;
            }
        };
        if !keep_column {
            view.column = None;
        } else if view.column.is_none() {
            view.column = column;
        }
        self.go(to, shift);
        true
    }

    /// Commands that need no dialog.
    pub fn command(&mut self, command: Command) {
        match command {
            Command::New => {
                self.add_blank();
                self.activate(self.tabs.len() - 1);
            }
            Command::Reopen => self.reopen(),
            Command::NextTab => self.activate((self.active + 1) % self.tabs.len()),
            Command::PreviousTab => self.activate((self.active + self.tabs.len() - 1) % self.tabs.len()),
            Command::Undo => self.edit(Document::undo),
            Command::Redo => self.edit(Document::redo),
            Command::Delete => {
                self.key(VK_DELETE, false, false);
            }
            Command::SelectAll => {
                let before = self.doc().selection();
                let head = self.doc().len();
                self.parts().0.select(Selection { anchor: 0, head });
                self.selection_changed(before, false);
            }
            Command::WordWrap => self.set_wrap(!self.page.wrap),
            Command::ZoomIn => self.set_zoom(self.zoom / 10 * 10 + 10),
            Command::ZoomOut => self.set_zoom(self.zoom.div_ceil(10) * 10 - 10),
            Command::ZoomReset => self.set_zoom(ZOOM.1),
            Command::MoveTabLeft => self.shift_tab(-1),
            Command::MoveTabRight => self.shift_tab(1),
            // These need a dialog, the clipboard or the panel.
            Command::Open | Command::Save | Command::SaveAs | Command::CloseTab | Command::Exit => {}
            Command::Cut | Command::Copy | Command::Paste => {}
            Command::Find | Command::Replace | Command::FindNext | Command::FindPrevious => {}
            Command::Font | Command::SetDefault | Command::Update => {}
        }
    }

    pub fn main_menu(&self) -> Vec<Row> {
        let row = |name, keys, command| Some((name, keys, command, State::Usable));
        let mut rows = vec![
            row("New", "Ctrl+N", Command::New),
            row("Open…", "Ctrl+O", Command::Open),
            row("Save", "Ctrl+S", Command::Save),
            row("Save as…", "Ctrl+Shift+S", Command::SaveAs),
            None,
            row("Close tab", "Ctrl+W", Command::CloseTab),
            Some((
                "Reopen closed tab",
                "Ctrl+Shift+T",
                Command::Reopen,
                State::usable(!self.closed.is_empty()),
            )),
            None,
            row("Find", "Ctrl+F", Command::Find),
            row("Replace", "Ctrl+H", Command::Replace),
            None,
            Some((
                "Word wrap",
                "Alt+Z",
                Command::WordWrap,
                if self.page.wrap { State::Checked } else { State::Usable },
            )),
            row("Font…", "", Command::Font),
            row("Zoom in", "Ctrl++", Command::ZoomIn),
            row("Zoom out", "Ctrl+-", Command::ZoomOut),
        ];
        if self.zoom != ZOOM.1 {
            rows.push(row("Reset zoom", "Ctrl+0", Command::ZoomReset));
        }
        rows.extend([
            None,
            row("Set as default…", "", Command::SetDefault),
            row("Check for updates…", "", Command::Update),
            row("Exit", "Alt+F4", Command::Exit),
        ]);
        rows
    }

    pub fn text_menu(&self) -> Vec<Row> {
        let always = State::Usable;
        let selected = State::usable(!self.doc().selection().is_empty());
        vec![
            Some(("Undo", "Ctrl+Z", Command::Undo, always)),
            Some(("Redo", "Ctrl+Y", Command::Redo, always)),
            None,
            Some(("Cut", "Ctrl+X", Command::Cut, selected)),
            Some(("Copy", "Ctrl+C", Command::Copy, selected)),
            Some(("Paste", "Ctrl+V", Command::Paste, always)),
            Some(("Delete", "Del", Command::Delete, selected)),
            None,
            Some(("Select all", "Ctrl+A", Command::SelectAll, always)),
        ]
    }

    // The mouse

    fn position(&mut self, x: i32, y: i32) -> (usize, bool) {
        let area = self.text_area();
        let (doc, view, page) = self.parts();
        page.position(doc, view, (x - area.left) as f32, y - area.top)
    }

    pub fn hover(&mut self, part: Part) {
        if self.hover != part {
            let bars = [self.hover, part].contains(&Part::Scrollbar);
            self.hover = part;
            self.redraw_bar();
            if bars {
                self.redraw(self.scrollbar());
            }
        }
    }

    /// Remembers what was pressed. The same part must be released for it to act.
    pub fn press(&mut self, part: Part) {
        self.pressed = part;
    }

    pub fn release(&mut self, part: Part) -> bool {
        std::mem::replace(&mut self.pressed, Part::None) == part && part != Part::None
    }

    pub fn mouse_down(&mut self, x: i32, y: i32, shift: bool, time: i32) {
        let part = self.part_at(x, y);
        self.press(part);
        if part != Part::Text {
            // The next click on the text is a first one.
            self.clicks.0 = 0;
        }
        match part {
            Part::Tab(tab) => {
                let id = self.tabs[tab].id;
                self.activate(tab);
                // It is another one when the text of this one could not be read.
                if self.tabs[self.active].id == id {
                    self.drag = Drag::Tab(Held {
                        grab: x - self.tab_area(self.active).left,
                        from: x,
                        left: None,
                        place: self.active,
                    });
                }
            }
            Part::Earlier | Part::Later => {
                self.drag = Drag::Arrow(if part == Part::Later { 1 } else { -1 });
                self.repeat(300);
            }
            Part::Scrollbar => {
                let Some(thumb) = self.thumb else { return };
                let inside = y >= thumb.top && y < thumb.bottom;
                let grab = if inside {
                    y - thumb.top
                } else {
                    (thumb.bottom - thumb.top) / 2
                };
                self.drag = Drag::Scroll(grab);
                self.drag_thumb(y, grab);
            }
            Part::Text => {
                let (count, last, place) = self.clicks;
                let near = (x - place.x).abs() <= self.px(4) && (y - place.y).abs() <= self.px(4);
                let soon = time.wrapping_sub(last) <= unsafe { GetDoubleClickTime() } as i32;
                let count = if near && soon && count > 0 { count % 3 + 1 } else { 1 };
                self.clicks = (count, time, POINT { x, y });
                let (at, row_end) = self.position(x, y);
                let (doc, view, _) = self.parts();
                (view.row_end, view.column) = (row_end, None);
                if shift && count == 1 {
                    let anchor = doc.selection().anchor;
                    self.drag = Drag::Text(1, anchor..anchor);
                    self.go(at, true);
                    return;
                }
                let first = unit_at(doc, at, count);
                self.drag = Drag::Text(count, first.clone());
                self.select(Selection {
                    anchor: first.start,
                    head: first.end,
                });
            }
            _ => {}
        }
    }

    /// The other button selects nothing new when it is over the selection.
    pub fn context_click(&mut self, x: i32, y: i32) {
        let (at, _) = self.position(x, y);
        let range = self.doc().selection().range();
        if at < range.start || at > range.end || range.is_empty() {
            self.go(at, false);
        }
    }

    pub fn mouse_drag(&mut self, x: i32, y: i32) {
        match &self.drag {
            Drag::Tab(held) => self.drag_tab(x, *held),
            Drag::Scroll(grab) => self.drag_thumb(y, *grab),
            Drag::Text(unit, first) => {
                let (unit, first) = (*unit, first.clone());
                let area = self.text_area();
                let past = if y < area.top {
                    y - area.top
                } else {
                    (y - area.bottom).max(0)
                };
                if past != 0 {
                    self.scroll(past.clamp(-self.page.row * 3, self.page.row * 3));
                }
                let aside = (x - area.left).min(0) + (x - self.scrollbar().left).max(0);
                if aside != 0 {
                    self.scroll_across(aside.clamp(-self.page.row * 3, self.page.row * 3));
                }
                let (at, row_end) = self.position(x, y.clamp(area.top, area.bottom - 1));
                let (doc, view, _) = self.parts();
                view.row_end = row_end && unit == 1;
                let here = unit_at(doc, at, unit);
                let selection = if here.start < first.start {
                    Selection {
                        anchor: first.end,
                        head: here.start,
                    }
                } else {
                    Selection {
                        anchor: first.start,
                        head: here.end.max(first.end),
                    }
                };
                if selection != doc.selection() {
                    let before = doc.selection();
                    doc.select(selection);
                    self.selection_changed(before, false);
                }
                // Outside the window it goes on scrolling without the mouse moving.
                unsafe {
                    if past != 0 || (aside != 0 && !self.page.wrap) {
                        SetTimer(Some(self.window), DRAG, 30, None);
                    } else {
                        let _ = KillTimer(Some(self.window), DRAG);
                    }
                }
            }
            Drag::Arrow(_) | Drag::None => {}
        }
    }

    pub fn is_dragging(&self) -> bool {
        !matches!(self.drag, Drag::None)
    }

    pub fn end_drag(&mut self) {
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::None => return,
            Drag::Tab(held) => {
                if let Some(left) = held.left {
                    let before = self.tabs_left;
                    self.reveal_tab();
                    self.slide(0..self.tabs.len(), self.tabs_left - before);
                    let place = self.tab_area(self.active).left;
                    self.tabs[self.active].slide = None;
                    self.slide(self.active..self.active + 1, left - place);
                    self.keep_soon();
                }
            }
            Drag::Text(..) | Drag::Scroll(_) => self.redraw(self.scrollbar()),
            Drag::Arrow(_) => {}
        }
        unsafe {
            let _ = KillTimer(Some(self.window), DRAG);
            let _ = KillTimer(Some(self.window), REPEAT);
        }
    }

    /// Moves the tabs by one, and again after some milliseconds, while an arrow is held.
    pub fn repeat(&mut self, wait: u32) {
        let Drag::Arrow(way) = self.drag else { return };
        let before = self.tabs_left;
        self.scroll_tabs(way * self.strip().width);
        self.slide(0..self.tabs.len(), self.tabs_left - before);
        unsafe {
            SetTimer(Some(self.window), REPEAT, wait, None);
        }
    }

    /// The tab goes with the mouse, inside of the bar, and takes the place that it covers most.
    fn drag_tab(&mut self, x: i32, mut held: Held) {
        let far = unsafe { GetSystemMetricsForDpi(SM_CXDRAG, (self.scale * 96.0) as u32) };
        if held.left.is_none() && (x - held.from).abs() < far {
            return;
        }
        let Strip { width, start, end, .. } = self.strip();
        let wanted = x - held.grab;
        // At the sides, the ones that are out of view come in.
        let by = if wanted < start {
            -self.px(12)
        } else if wanted + width > end {
            self.px(12)
        } else {
            0
        };
        let more = self.scroll_tabs(by);
        let first = self.strip().first;
        let last = (first + (self.tabs.len() as i32 - 1) * width).min(end - width);
        let left = wanted.clamp(start, last.max(start));
        held.left = Some(left);
        self.drag = Drag::Tab(held);
        self.tabs[self.active].slide = None;
        self.hover = Part::None;
        let to = (left - first + width / 2) / width;
        self.move_tab(to.clamp(0, self.tabs.len() as i32 - 1) as usize);
        self.redraw_bar();
        unsafe {
            if more {
                SetTimer(Some(self.window), DRAG, 30, None);
            } else {
                let _ = KillTimer(Some(self.window), DRAG);
            }
        }
    }

    /// Puts the tab that the mouse holds back where it was. False when it holds none.
    pub fn put_back(&mut self) -> bool {
        let Drag::Tab(held) = self.drag else { return false };
        self.move_tab(held.place);
        self.end_drag();
        true
    }

    /// Gives the part that was clicked. The menu and closing a tab may need an answer of the user,
    /// and are left to the window.
    pub fn mouse_up(&mut self, x: i32, y: i32) -> Part {
        self.end_drag();
        let part = self.part_at(x, y);
        let clicked = if self.release(part) { part } else { Part::None };
        if clicked == Part::Add {
            self.command(Command::New);
        }
        let part = self.part_at(x, y);
        self.hover(part);
        clicked
    }

    // Tabs

    /// Gives the active tab another place among the others, which make room for it.
    fn move_tab(&mut self, to: usize) {
        let (from, width) = (self.active, self.strip().width);
        if from == to {
            return;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = to;
        if to > from {
            self.slide(from..to, width);
        } else {
            self.slide(to + 1..from + 1, -width);
        }
    }

    /// One place to the left or to the right.
    fn shift_tab(&mut self, by: isize) {
        self.end_drag();
        let (from, to) = (self.active, self.active.saturating_add_signed(by));
        if from == to || to >= self.tabs.len() {
            return;
        }
        let before = self.tab_area(from).left;
        self.move_tab(to);
        self.reveal_tab();
        let place = self.tab_area(to).left;
        self.slide(to..to + 1, before - place);
        self.keep_soon();
    }

    /// Tabs that are this far from their new places go there in a moment, unless Windows was told
    /// to do without such movements.
    fn slide(&mut self, tabs: Range<usize>, by: i32) {
        let mut moving = BOOL(1);
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut moving).cast()),
                Default::default(),
            );
            SetTimer(Some(self.window), SLIDE, USER_TIMER_MINIMUM, None);
        }
        for tab in &mut self.tabs[tabs] {
            let from = tab.aside() + by;
            tab.slide = moving.as_bool().then(|| (from, Instant::now()));
        }
        self.redraw_bar();
    }

    pub fn slide_on(&mut self) {
        for tab in &mut self.tabs {
            tab.slide = tab.slide.filter(|_| tab.aside() != 0);
        }
        if self.tabs.iter().all(|tab| tab.slide.is_none()) {
            unsafe {
                let _ = KillTimer(Some(self.window), SLIDE);
            }
        }
        self.redraw_bar();
    }

    /// The pixels of the tabs that do not fit.
    fn tabs_past(&self) -> i32 {
        let Strip { width, start, end, .. } = self.strip();
        (self.tabs.len() as i32 * width - (end - start).max(width)).max(0)
    }

    /// Moves the tabs that do not fit. False when they are already at that end.
    fn scroll_tabs(&mut self, by: i32) -> bool {
        let left = (self.tabs_left + by).clamp(0, self.tabs_past());
        std::mem::replace(&mut self.tabs_left, left) != left
    }

    /// Has the active tab in view, with as little movement as possible, so that a tab stays under
    /// the mouse that pressed it.
    fn reveal_tab(&mut self) {
        let Strip { width, start, end, .. } = self.strip();
        let left = self.active as i32 * width;
        self.tabs_left = self.tabs_left.clamp(left + width - (end - start).max(width), left);
        self.scroll_tabs(0);
    }

    /// The wheel over the tabs. False when all of them are in view.
    pub fn wheel_tabs(&mut self, delta: i32) -> bool {
        if self.tabs_past() == 0 {
            return false;
        }
        self.wheel -= delta * self.strip().width;
        let by = self.wheel / 120;
        self.wheel -= by * 120;
        if self.scroll_tabs(by) {
            self.redraw_bar();
        }
        true
    }

    fn add_blank(&mut self) {
        let taken = |name: &String| self.tabs.iter().any(|tab| tab.name == *name);
        let names = (2..).map(|n| format!("Untitled {n}"));
        let name = std::iter::once("Untitled".to_owned())
            .chain(names)
            .find(|name| !taken(name));
        self.tabs.push(Tab::from_record(session::Tab {
            id: self.next_id,
            name: name.expect("there is always another number"),
            ..Default::default()
        }));
        self.next_id += 1;
    }

    pub fn tell(&mut self, text: String) {
        self.notices.push(text);
        unsafe {
            let _ = PostMessageW(Some(self.window), NOTICE, WPARAM(0), LPARAM(0));
        }
    }

    /// Reads the text of a tab from the last session. False when it is not there any more.
    fn load(&mut self, tab: usize) -> bool {
        let Tab {
            doc: None,
            record,
            path,
            ..
        } = &self.tabs[tab]
        else {
            return true;
        };
        let kept = record.unsaved.then(|| self.store.text(record.id));
        // Before reading, so that a change that comes in between is noticed when saving.
        let stamp = match kept {
            Some(_) => record.stamp,
            None => path.as_deref().and_then(stamp),
        };
        let read = match (kept, path) {
            (Some(Ok(text)), _) => {
                let file = Loaded {
                    text,
                    encoding: record.encoding,
                    line_ending: record.line_ending,
                };
                Ok(Document::unsaved(file))
            }
            (Some(Err(error)), _) => Err(error),
            (None, Some(path)) => load(path).map(Document::loaded),
            (None, None) => Ok(Document::default()),
        };
        match read {
            Ok(mut doc) => {
                doc.restore(Selection {
                    anchor: record.anchor,
                    head: record.caret,
                });
                let tab = &mut self.tabs[tab];
                tab.kept = tab.record.unsaved.then(|| doc.revision());
                tab.stamp = stamp;
                tab.doc = Some(doc);
                true
            }
            Err(error) => {
                let record = record.clone();
                self.tell(format!(
                    "{} could not be opened.\n\n{error}",
                    record.path.as_ref().unwrap_or(&record.name)
                ));
                // Its text stays on the disk, or its drive may come back: "Reopen closed tab"
                // tries again.
                self.remember(Closed {
                    tab: record,
                    text: None,
                    kept: true,
                });
                false
            }
        }
    }

    /// Remembers a closed tab, and forgets an old one, if possible one that is safe in its file.
    fn remember(&mut self, closed: Closed) {
        if let Some(path) = &closed.tab.path {
            instead::tell_closed(Path::new(path));
        }
        self.closed.push(closed);
        if self.closed.len() > CLOSED {
            let safe = self.closed.iter().position(|closed| !closed.tab.unsaved);
            self.closed.remove(safe.unwrap_or(0));
        }
    }

    fn show_title(&self) {
        let title = HSTRING::from(format!("{} - Notepad.rs", self.tabs[self.active].name));
        unsafe {
            let _ = SetWindowTextW(self.window, &title);
        }
    }

    /// Shows a tab. When its text cannot be read, the tab goes and the one before stays.
    pub fn activate(&mut self, tab: usize) {
        self.end_drag();
        let mut tab = tab.min(self.tabs.len() - 1);
        while !self.load(tab) {
            self.tabs.remove(tab);
            if self.tabs.is_empty() {
                self.add_blank();
            }
            if tab < self.active {
                self.active -= 1;
            }
            tab = self.active.min(self.tabs.len() - 1);
        }
        self.active = tab;
        self.reveal_tab();
        self.page.forget();
        self.caret = None;
        let (doc, view, page) = self.parts();
        page.settle(doc, view);
        self.show_title();
        self.redraw_all();
        self.place_caret();
        self.wake_caret();
        self.search_changed();
        self.keep_soon();
    }

    fn place_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.place_of(id).map(|tab| &self.tabs[tab])
    }

    /// Closes a tab. When its text would be lost, shows it instead, and gives what to ask about.
    pub fn close_or_ask(&mut self, tab: usize) -> Option<Asked> {
        self.end_drag();
        let asked = Asked {
            id: self.tabs[tab].id,
            name: self.tabs[tab].name.clone(),
            before: self.tabs[self.active].id,
            tabs_left: self.tabs_left,
        };
        if tab != self.active && self.tabs[tab].is_unsaved() {
            // Also reads its text. If that fails, the tab goes, and the user is told.
            self.activate(tab);
        }
        if self.tab(asked.id).is_some_and(Tab::has_text_to_lose) {
            self.hover(Part::None);
            return Some(asked);
        }
        self.close_asked(asked);
        None
    }

    /// Closes the tab of a question, and goes back to the one that was active before it.
    pub fn close_asked(&mut self, asked: Asked) {
        // A file that was opened meanwhile stays in front.
        let is_shown = self.tabs[self.active].id == asked.id;
        if is_shown
            && asked.before != asked.id
            && let Some(before) = self.place_of(asked.before)
        {
            self.activate(before);
            self.tabs_left = asked.tabs_left;
        }
        if let Some(tab) = self.place_of(asked.id) {
            self.close(tab);
        }
    }

    fn close(&mut self, tab: usize) {
        self.end_drag();
        let closed = self.tabs.remove(tab);
        if !closed.is_blank() {
            let doc = closed.doc.as_ref().filter(|_| closed.is_unsaved());
            let text = doc.map(|doc| doc.text().clone());
            let kept = doc.is_none_or(|doc| closed.kept == Some(doc.revision()));
            self.remember(Closed {
                tab: closed.record(),
                text,
                kept,
            });
        }
        if self.tabs.is_empty() {
            self.add_blank();
        }
        if tab == self.active {
            return self.activate(tab);
        }
        self.active -= usize::from(tab < self.active);
        // The others stay in view, so that several can be closed in a row.
        self.scroll_tabs(0);
        self.redraw_bar();
        self.keep_soon();
    }

    fn reopen(&mut self) {
        let Some(Closed { tab, text, .. }) = self.closed.pop() else {
            return;
        };
        let open = tab.path.as_ref().and_then(|path| self.find(Path::new(path)));
        if let Some(open) = open.filter(|_| !tab.unsaved) {
            return self.activate(open);
        }
        let mut tab = Tab::from_record(tab);
        if let Some(text) = text {
            let (encoding, line_ending) = (tab.record.encoding, tab.record.line_ending);
            let mut doc = Document::unsaved(Loaded {
                text,
                encoding,
                line_ending,
            });
            doc.restore(Selection {
                anchor: tab.record.anchor,
                head: tab.record.caret,
            });
            tab.doc = Some(doc);
        }
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1);
    }

    fn find(&self, path: &Path) -> Option<usize> {
        let same = |other: &PathBuf| system::is_same_path(other, path);
        self.tabs.iter().position(|tab| tab.path.as_ref().is_some_and(same))
    }

    /// Opens files in tabs and goes to the last one. The others are read when they are shown.
    /// False when there is none to go to.
    pub fn open(&mut self, paths: &[PathBuf]) -> bool {
        let mut last = None;
        for path in paths {
            match self.open_tab(path) {
                Some(tab) => last = Some(tab),
                None => instead::tell_closed(path),
            }
        }
        if let Some(tab) = last {
            self.activate(tab);
        }
        last.is_some()
    }

    fn open_tab(&mut self, path: &Path) -> Option<usize> {
        let path = std::path::absolute(path).unwrap_or(path.to_owned());
        if let Some(tab) = self.find(&path) {
            return Some(tab);
        }
        let mut record = session::Tab {
            id: self.next_id,
            name: file_name(&path),
            path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let mut doc = None;
        match File::open(&path).and_then(|file| file.metadata()) {
            Ok(_) => {}
            // A name that does not exist yet becomes a file when it is saved. A link that leads
            // nowhere has another number.
            Err(error) if error.raw_os_error() == Some(2) && path.parent().is_some_and(Path::is_dir) => {
                record.unsaved = true;
                doc = Some(Document::unsaved(Loaded {
                    text: Rope::new(),
                    encoding: Default::default(),
                    line_ending: Default::default(),
                }));
            }
            Err(error) => {
                let why = if path.is_dir() {
                    "It is a folder.".to_owned()
                } else {
                    error.to_string()
                };
                self.tell(format!("{} could not be opened.\n\n{why}", path.display()));
                return None;
            }
        }
        self.next_id += 1;
        let tab = Tab {
            path: Some(path),
            doc,
            ..Tab::from_record(record)
        };
        if self.tabs[self.active].is_blank() {
            // An untouched empty note gives its place to the file.
            self.tabs[self.active] = tab;
            return Some(self.active);
        }
        self.tabs.push(tab);
        Some(self.tabs.len() - 1)
    }

    /// Whether a tab has this text, and keeps it.
    fn has_text(&self, text: &str) -> bool {
        self.tabs
            .iter()
            .filter(|tab| tab.is_unsaved())
            .any(|tab| match &tab.doc {
                Some(doc) => *doc.text() == *text,
                None => self.store.text(tab.record.id).is_ok_and(|kept| kept == *text),
            })
    }

    /// The answer to the offer, which is not made again. The notes come after the tabs that are
    /// already there.
    pub fn import(&mut self, notes: Vec<Note>) {
        self.offered = true;
        self.end_drag();
        let mut first = None;
        for note in notes {
            let mut path = (!note.path.is_empty()).then(|| PathBuf::from(&note.path));
            if note.text.as_ref().is_some_and(|text| self.has_text(text)) {
                continue;
            }
            let name = match &path {
                Some(path) => file_name(path),
                None => note.title().unwrap_or("Untitled".into()),
            };
            if path.as_ref().is_some_and(|path| self.find(path).is_some()) {
                if note.text.is_none() {
                    continue;
                }
                // Another text for a file that is open here already becomes a note.
                path = None;
            }
            let Some(text) = note.text else {
                // All of it is in the file, if that is still there.
                if let Some(tab) = path.filter(|path| path.is_file()).and_then(|path| self.open_tab(&path)) {
                    first.get_or_insert(tab);
                }
                continue;
            };
            let record = session::Tab {
                id: self.next_id,
                name,
                unsaved: true,
                // When the file changed after the text did, saving asks first.
                stamp: path.as_deref().and_then(stamp).map(|now| now.min(note.since)),
                ..Default::default()
            };
            self.next_id += 1;
            let doc = Document::unsaved(Loaded {
                text: Rope::from(text),
                encoding: note.encoding,
                line_ending: note.line_ending,
            });
            let tab = Tab {
                path,
                doc: Some(doc),
                ..Tab::from_record(record)
            };
            let place = if self.tabs[self.active].is_blank() {
                self.tabs[self.active] = tab;
                self.active
            } else {
                self.tabs.push(tab);
                self.tabs.len() - 1
            };
            first.get_or_insert(place);
        }
        if let Some(tab) = first {
            self.activate(tab);
        }
        self.keep_soon();
    }

    /// After the text of a tab was written to a file.
    pub fn saved(&mut self, id: u64, revision: u64, path: PathBuf, encoding: Encoding, stamp: Option<u64>) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        tab.name = file_name(&path);
        tab.stamp = stamp;
        tab.path = Some(path);
        if let Some(doc) = &mut tab.doc {
            doc.encoding = encoding;
            // A dialog may have been open since the text was taken.
            if doc.revision() == revision {
                doc.mark_saved();
            }
        }
        self.show_title();
        self.redraw_bar();
        self.keep_soon();
    }

    // Keeping what is not saved

    /// Text is on the disk a second after it is typed, also if the computer turns off. The whole
    /// text is written, so a very long one waits more: up to a minute.
    fn keep_soon(&mut self) {
        if !self.keeping {
            self.keeping = true;
            let megabytes = (self.doc().text().len_bytes() >> 20) as u32;
            unsafe {
                SetTimer(Some(self.window), KEEP, (1000 + megabytes * 100).min(60_000), None);
            }
        }
    }

    pub fn keep(&mut self) {
        self.keeping = false;
        unsafe {
            let _ = KillTimer(Some(self.window), KEEP);
        }
        // With a slow disk, texts would wait in memory for their turn.
        if self.saving.is_empty() {
            self.send_to_disk();
        } else {
            self.keep_soon();
        }
    }

    fn send_to_disk(&mut self) {
        let mut texts = Vec::new();
        for tab in self.tabs.iter_mut().filter(|tab| tab.is_unsaved()) {
            if let Some(doc) = tab.doc.as_ref().filter(|doc| tab.kept != Some(doc.revision())) {
                texts.push((tab.id, doc.text().clone()));
                tab.kept = Some(doc.revision());
            }
        }
        for closed in self.closed.iter_mut().filter(|closed| !closed.kept) {
            if let Some(text) = &closed.text {
                texts.push((closed.tab.id, text.clone()));
                closed.kept = true;
            }
        }
        let session = self.session();
        self.saving.push(self.saver.save(session, texts));
    }

    /// Sees what is on the disk by now.
    pub fn take_saved(&mut self) {
        let mut answers = Vec::new();
        self.saving.retain(|answer| match answer.try_recv() {
            Err(TryRecvError::Empty) => true,
            answer => {
                answers.push(answer.unwrap_or_else(|_| Err(stopped())));
                false
            }
        });
        if !matches!(self.saved_sessions(answers), Ok(true)) {
            self.keep_soon();
        }
    }

    /// Ok(false) when some of it must be sent again.
    fn saved_sessions(&mut self, answers: Vec<io::Result<Vec<u64>>>) -> io::Result<bool> {
        let mut all = true;
        for answer in answers {
            all &= self.saved_session(answer)?;
        }
        if self.saving.is_empty() {
            // Closed tabs read their text from the disk if they are opened again.
            for closed in self.closed.iter_mut().filter(|closed| closed.kept) {
                closed.text = None;
            }
        }
        Ok(all)
    }

    fn saved_session(&mut self, answer: io::Result<Vec<u64>>) -> io::Result<bool> {
        let missing = match answer {
            Ok(missing) => missing,
            Err(error) => {
                self.tabs.iter_mut().for_each(|tab| tab.kept = None);
                self.closed.iter_mut().for_each(|closed| closed.kept = false);
                return Err(error);
            }
        };
        // Someone removed these files. What is still in memory goes there again.
        let mut all = true;
        for tab in self.tabs.iter_mut().filter(|tab| missing.contains(&tab.id)) {
            tab.kept = None;
            all &= tab.doc.is_none();
        }
        self.closed.retain_mut(|closed| {
            if missing.contains(&closed.tab.id) {
                closed.kept = false;
                all &= closed.text.is_none();
                return closed.text.is_some();
            }
            true
        });
        Ok(all)
    }

    /// Keeps everything and waits until it is on the disk.
    pub fn keep_now(&mut self) -> io::Result<()> {
        // Again when someone removed files that were there.
        for _ in 0..3 {
            self.send_to_disk();
            let waiting = std::mem::take(&mut self.saving);
            let answers = waiting
                .into_iter()
                .map(|answer| answer.recv().unwrap_or_else(|_| Err(stopped())));
            if self.saved_sessions(answers.collect())? {
                break;
            }
        }
        Ok(())
    }

    fn session(&self) -> Session {
        let mut place = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let known = unsafe { GetWindowPlacement(self.window, &mut place) }.is_ok();
        let r = place.rcNormalPosition;
        // Notes with nothing in them do not come back, except when there is nothing else.
        let tabs: Vec<&Tab> = self.tabs.iter().filter(|tab| !tab.is_blank()).collect();
        let active = tabs.iter().position(|tab| tab.id == self.tabs[self.active].id);
        Session {
            tabs: tabs.iter().map(|tab| tab.record()).collect(),
            active: active.unwrap_or(0),
            closed: self.closed.iter().map(|closed| closed.tab.clone()).collect(),
            window: known.then_some([r.left, r.top, r.right, r.bottom]),
            maximized: unsafe { IsZoomed(self.window) }.as_bool() || place.flags == WPF_RESTORETOMAXIMIZED,
            zoom: (self.zoom != ZOOM.1).then_some(self.zoom),
            no_wrap: !self.page.wrap,
            font: (self.font != Font::default()).then(|| self.font.clone()),
            offered: self.offered,
        }
    }
}

fn stopped() -> io::Error {
    io::Error::other("the thread that writes stopped")
}

/// Posts a message from any thread.
fn post(window: HWND, message: u32) -> impl Fn() + Send + Sync + 'static {
    let window = window.0 as usize;
    move || unsafe {
        let _ = PostMessageW(Some(HWND(window as _)), message, WPARAM(0), LPARAM(0));
    }
}

fn unit_at(doc: &Document, at: usize, unit: u32) -> Range<usize> {
    match unit {
        1 => at..at,
        2 => doc.word_at(at),
        _ => {
            let line = doc.line_of(at);
            let end = if line + 1 < doc.lines() {
                doc.line_start(line + 1)
            } else {
                doc.len()
            };
            doc.line_start(line)..end
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// When a file was changed the last time, in milliseconds since 1970. None when there is no file.
pub fn stamp(path: &Path) -> Option<u64> {
    let changed = fs::metadata(path).ok()?.modified().ok()?;
    Some(changed.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

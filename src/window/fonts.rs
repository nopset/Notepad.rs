//! The panel to choose the font: the families that are installed, each in its own letters, and the
//! weights that the chosen one has. The text of the window is the preview. It changes with each
//! step of the keyboard, and Esc puts back what was there.
//!
//! The panel only exists while it is open. It ends when something else gets the keyboard. As in
//! `panel`, no function that sends messages is called while the state here is held.

use super::{
    command, down, high, low,
    paint::{self, Canvas, rect},
    panel, shortcut, watch_mouse, with,
};
use notepad_rs::session::Font;
use std::cell::{Cell, OnceCell, RefCell};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{DirectWrite::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

const FAMILIES: usize = 0;
const WEIGHTS: usize = 1;

/// The height of a row.
const ROW: i32 = 28;
/// The most rows in view.
const MOST: usize = 13;

struct Row {
    name: String,
    /// None in a title, which cannot be chosen.
    font: Option<Font>,
    /// The name as it is drawn, since it was first in view.
    layout: OnceCell<Option<IDWriteTextLayout>>,
}

impl Row {
    fn new(name: String, font: Option<Font>) -> Self {
        Self {
            name,
            font,
            layout: OnceCell::new(),
        }
    }
}

#[derive(Default)]
struct List {
    rows: Vec<Row>,
    chosen: Option<usize>,
    /// Pixels of the rows that are above the first one in view.
    top: i32,
}

struct State {
    main: HWND,
    window: HWND,
    write: IDWriteFactory,
    installed: IDWriteFontCollection,
    lists: [List; 2],
    /// The list that has the keyboard.
    active: usize,
    /// The weight that was last asked for. Not all families have it.
    weight: u16,
    /// What Esc puts back.
    before: Font,
    hover: Option<(usize, usize)>,
    /// Holding the scrollbar of a list this far below the top of its thumb.
    held: Option<(usize, i32)>,
    /// The letters that were typed, and when.
    typed: (String, i32),
    wheel: i32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// Fonts were installed or removed since the list was last read.
    static CHANGED: Cell<bool> = const { Cell::new(false) };
}

fn state<R>(run: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

/// Everything in the panel is placed from its size.
#[derive(Clone, Copy)]
struct Places {
    scale: f32,
    width: i32,
    height: i32,
}

impl Places {
    fn px(&self, size: i32) -> i32 {
        (size as f32 * self.scale).round() as i32
    }

    fn list(&self, list: usize) -> RECT {
        let (gap, middle) = (self.px(6), self.width - self.px(140));
        if list == FAMILIES {
            rect(gap, gap, middle - gap, self.height - gap)
        } else {
            rect(middle + gap, gap, self.width - gap, self.height - gap)
        }
    }

    /// The pixels of a list that do not fit.
    fn past(&self, lists: &[List; 2], list: usize) -> i32 {
        let area = self.list(list);
        let all = lists[list].rows.len() as i32 * self.px(ROW);
        (all - (area.bottom - area.top)).max(0)
    }

    fn row(&self, lists: &[List; 2], list: usize, row: usize) -> RECT {
        let area = self.list(list);
        let top = area.top - lists[list].top + row as i32 * self.px(ROW);
        let beside = if self.past(lists, list) > 0 { self.px(10) } else { 0 };
        rect(area.left, top, area.right - beside, top + self.px(ROW))
    }

    fn row_at(&self, lists: &[List; 2], x: i32, y: i32) -> Option<(usize, usize)> {
        let list = self.list_at(x, y)?;
        let row = (y - self.list(list).top + lists[list].top) / self.px(ROW);
        lists[list].rows.get(row as usize)?.font.as_ref()?;
        Some((list, row as usize))
    }

    fn list_at(&self, x: i32, y: i32) -> Option<usize> {
        [FAMILIES, WEIGHTS].into_iter().find(|list| {
            let area = self.list(*list);
            x >= area.left && x < area.right && y >= area.top && y < area.bottom
        })
    }

    /// What moves in the scrollbar. None when all rows are in view.
    fn thumb(&self, lists: &[List; 2], list: usize) -> Option<RECT> {
        let (area, past) = (self.list(list), self.past(lists, list));
        let seen = area.bottom - area.top;
        if past == 0 || seen <= 0 {
            return None;
        }
        let size = (f64::from(seen) * f64::from(seen) / f64::from(seen + past)) as i32;
        let size = size.max(self.px(28)).min(seen);
        let place = f64::from(lists[list].top) / f64::from(past);
        let top = area.top + (f64::from(seen - size) * place) as i32;
        Some(rect(area.right - self.px(6), top, area.right, top + size))
    }
}

impl State {
    fn new(main: HWND, window: HWND) -> Result<Self> {
        let known = with(|app| (app.write(), app.fonts()));
        let (write, (before, used)) = known.ok_or(E_UNEXPECTED)?;
        let installed = unsafe {
            let mut installed = None;
            // Looking for changes takes much longer than all the rest.
            write.GetSystemFontCollection(&mut installed, CHANGED.take())?;
            installed.ok_or(E_UNEXPECTED)?
        };
        let count = unsafe { installed.GetFontFamilyCount() };
        let mut families: Vec<_> = (0..count).filter_map(|n| family(&installed, n).ok()?).collect();
        // The ones where all letters have the same width come first, as they are wanted more here.
        families.sort_by_cached_key(|(name, fixed)| (!fixed, name.to_lowercase()));
        let mut list = List::default();
        for (title, wanted) in [("Fixed width", true), ("Others", false)] {
            list.rows.push(Row::new(title.into(), None));
            let rows = families.iter().filter(|(_, fixed)| *fixed == wanted);
            list.rows.extend(rows.map(|(name, _)| {
                let font = Font {
                    name: name.clone(),
                    ..Font::default()
                };
                Row::new(name.clone(), Some(font))
            }));
        }
        let mut state = Self {
            main,
            window,
            write,
            installed,
            lists: [list, List::default()],
            active: FAMILIES,
            weight: before.weight,
            before,
            hover: None,
            held: None,
            typed: (String::new(), 0),
            wheel: 0,
        };
        let name = used.name.to_lowercase();
        let is_used = |row: &Row| row.font.is_some() && row.name.to_lowercase() == name;
        if let Some(row) = state.lists[FAMILIES].rows.iter().position(is_used) {
            state.choose(FAMILIES, row);
        }
        Ok(state)
    }

    /// Fills the list of weights when a family is chosen. Gives the new font.
    fn choose(&mut self, list: usize, row: usize) -> Option<Font> {
        let font = self.lists[list].rows.get(row)?.font.clone()?;
        self.lists[list].chosen = Some(row);
        if list == WEIGHTS {
            self.weight = font.weight;
            return Some(font);
        }
        let weights = weights(&self.installed, &font.name).unwrap_or_default();
        let nearest = (0..weights.len()).min_by_key(|n| weights[*n].abs_diff(self.weight));
        let row = |weight: &u16| {
            let font = Font {
                name: font.name.clone(),
                weight: *weight,
            };
            Row::new(weight_name(*weight), Some(font))
        };
        self.lists[WEIGHTS] = List {
            rows: weights.iter().map(row).collect(),
            chosen: nearest,
            top: 0,
        };
        self.lists[WEIGHTS].rows.get(nearest?)?.font.clone()
    }

    /// The rows that can be chosen, and which of them is.
    fn choices(&self) -> (Vec<usize>, Option<usize>) {
        let list = &self.lists[self.active];
        let rows = 0..list.rows.len();
        let rows: Vec<usize> = rows.filter(|row| list.rows[*row].font.is_some()).collect();
        let chosen = rows.iter().position(|row| Some(*row) == list.chosen);
        (rows, chosen)
    }

    /// Goes some rows up or down in the active list.
    fn step(&mut self, by: isize) -> Option<Font> {
        let (rows, chosen) = self.choices();
        let to = chosen.map_or(0, |chosen| chosen.saturating_add_signed(by));
        self.choose(self.active, *rows.get(to.min(rows.len().checked_sub(1)?))?)
    }

    /// Goes to the next name that starts with what was typed. The same letter again goes on to the
    /// one after it.
    fn type_letter(&mut self, letter: char, time: i32) -> Option<Font> {
        if time.wrapping_sub(self.typed.1) > 1000 {
            self.typed.0.clear();
        }
        self.typed.0.extend(letter.to_lowercase());
        self.typed.1 = time;
        let mut start = self.typed.0.clone();
        let again = start.chars().all(|letter| start.starts_with(letter));
        if again {
            start.truncate(start.chars().next()?.len_utf8());
        }
        let (rows, chosen) = self.choices();
        let first = chosen.map_or(0, |chosen| chosen + usize::from(again));
        let list = &self.lists[self.active].rows;
        let mut rows = rows.iter().cycle().skip(first).take(rows.len());
        let row = rows.find(|row| list[**row].name.to_lowercase().starts_with(&start));
        self.choose(self.active, *row?)
    }

    fn scroll(&mut self, places: Places, list: usize, by: i32) {
        let past = places.past(&self.lists, list);
        let top = &mut self.lists[list].top;
        *top = (*top + by).clamp(0, past);
    }

    /// Has the chosen rows in view: in the middle when the panel opens, and after that with as
    /// little movement as possible.
    fn reveal(&mut self, places: Places, middle: bool) {
        for list in [FAMILIES, WEIGHTS] {
            let area = places.list(list);
            let by = self.lists[list].chosen.map_or(0, |chosen| {
                let row = places.row(&self.lists, list, chosen);
                if middle {
                    (row.top + row.bottom - area.top - area.bottom) / 2
                } else {
                    // The title over the first rows comes with them.
                    let first = chosen == 1 && list == FAMILIES;
                    let above = if first { places.px(ROW) } else { 0 };
                    (row.bottom - area.bottom).max(0) + (row.top - above - area.top).min(0)
                }
            });
            self.scroll(places, list, by);
        }
    }

    fn drag(&mut self, places: Places, y: i32) {
        let Some((list, grab)) = self.held else { return };
        let Some(thumb) = places.thumb(&self.lists, list) else {
            return;
        };
        let area = places.list(list);
        let room = (area.bottom - area.top - (thumb.bottom - thumb.top)).max(1);
        let place = f64::from(y - grab - area.top) / f64::from(room);
        let past = places.past(&self.lists, list);
        self.lists[list].top = (place * f64::from(past)) as i32;
        self.scroll(places, list, 0);
    }

    /// The button of the mouse goes down. Gives the font of the row there.
    fn press(&mut self, places: Places, x: i32, y: i32) -> Option<Font> {
        let list = places.list_at(x, y)?;
        self.active = list;
        if let Some(thumb) = places.thumb(&self.lists, list)
            && x >= thumb.left - places.px(4)
        {
            let inside = y >= thumb.top && y < thumb.bottom;
            let middle = (thumb.bottom - thumb.top) / 2;
            self.held = Some((list, if inside { y - thumb.top } else { middle }));
            self.drag(places, y);
            return None;
        }
        let (list, row) = places.row_at(&self.lists, x, y)?;
        self.before = self.choose(list, row)?;
        Some(self.before.clone())
    }
}

/// The name of a family, and whether its letters have all the same width. None for the ones that
/// have signs in the places of letters.
fn family(installed: &IDWriteFontCollection, n: u32) -> Result<Option<(String, bool)>> {
    unsafe {
        let family = installed.GetFontFamily(n)?;
        let font = family.GetFirstMatchingFont(
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
        )?;
        if font.IsSymbolFont().as_bool() {
            return Ok(None);
        }
        let names = family.GetFamilyNames()?;
        let (mut at, mut found) = (0, BOOL(0));
        names.FindLocaleName(w!("en-us"), &mut at, &mut found)?;
        let at = if found.as_bool() { at } else { 0 };
        let mut name = vec![0; names.GetStringLength(at)? as usize + 1];
        names.GetString(at, &mut name)?;
        name.pop();
        let fixed = font.cast::<IDWriteFont1>()?.IsMonospacedFont().as_bool();
        Ok(Some((String::from_utf16_lossy(&name), fixed)))
    }
}

/// The weights of a family, from thin to thick.
fn weights(installed: &IDWriteFontCollection, name: &str) -> Result<Vec<u16>> {
    unsafe {
        let (mut n, mut found) = (0, BOOL(0));
        installed.FindFamilyName(&HSTRING::from(name), &mut n, &mut found)?;
        let family = installed.GetFontFamily(n)?;
        let mut weights = Vec::new();
        for n in 0..family.GetFontCount() {
            weights.push(family.GetFont(n)?.GetWeight());
        }
        weights.sort_by_key(|weight| weight.0);
        weights.dedup();
        // Some are only there for italic or narrow letters.
        weights.retain(|weight| {
            let (normal, upright) = (DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL);
            let font = family.GetFirstMatchingFont(*weight, normal, upright);
            font.is_ok_and(|font| font.GetWeight() == *weight)
        });
        Ok(weights.into_iter().map(|weight| weight.0 as u16).collect())
    }
}

fn weight_name(weight: u16) -> String {
    let name = match weight {
        100 => "Thin",
        200 => "Extra light",
        300 => "Light",
        350 => "Semilight",
        400 => "Regular",
        500 => "Medium",
        600 => "Semibold",
        700 => "Bold",
        800 => "Extra bold",
        900 => "Black",
        950 => "Extra black",
        _ => return weight.to_string(),
    };
    name.into()
}

/// Fonts were installed or removed.
pub fn changed() {
    CHANGED.set(true);
}

/// Opens the panel, or goes to it when it is open.
pub fn open(main: HWND) {
    if let Some(window) = state(|state| state.window) {
        let _ = unsafe { SetFocus(Some(window)) };
        return;
    }
    panel::close(main);
    let Ok(window) = create(main) else { return };
    match State::new(main, window) {
        Ok(new) => STATE.set(Some(new)),
        Err(_) => {
            let _ = unsafe { DestroyWindow(window) };
            return;
        }
    }
    place();
    if let Some(places) = places() {
        state(|state| state.reveal(places, true));
    }
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNA);
        let _ = SetFocus(Some(window));
    }
}

fn create(main: HWND) -> Result<HWND> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = w!("notepad.rs fonts");
        let kind = WNDCLASSW {
            lpfnWndProc: Some(receive),
            hInstance: module.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        // It is already there from the second time on.
        RegisterClassW(&kind);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Font"),
            WS_CHILD,
            0,
            0,
            0,
            0,
            Some(main),
            None,
            Some(module.into()),
            None,
        )
    }
}

/// Ends the panel. The text keeps the font that it shows, or gets back the one from before.
fn close(keep: bool) {
    let Some(state) = STATE.take() else { return };
    if !keep {
        with(|app| app.set_font(state.before));
    }
    unsafe {
        if GetFocus() == state.window {
            let _ = SetFocus(Some(state.main));
        }
        let _ = DestroyWindow(state.window);
    }
}

/// DirectWrite has to go before the program ends.
pub fn release() {
    STATE.take();
}

fn places() -> Option<Places> {
    let (window, scale) = (state(|state| state.window)?, with(|app| app.look().1)?);
    let mut area = RECT::default();
    unsafe { GetClientRect(window, &mut area).ok()? };
    Some(Places {
        scale,
        width: area.right,
        height: area.bottom,
    })
}

/// Puts the panel in its corner, with the colors and the scale of the main window.
pub fn place() {
    let Some((window, rows)) = state(|state| (state.window, state.lists[FAMILIES].rows.len())) else {
        return;
    };
    let main = with(|app| (app.look().1, app.size(), app.bar_height()));
    let Some((scale, (width, height), bar)) = main.filter(|(_, (width, _), _)| *width > 0) else {
        return;
    };
    let mut places = Places { scale, width, height };
    let top = bar + places.px(8);
    places.width = places.px(470).min(width - places.px(32)).max(0);
    let wanted = rows.min(MOST) as i32 * places.px(ROW) + 2 * places.px(6);
    places.height = wanted.min(height - top - places.px(26)).max(0);
    let left = width - places.px(18) - places.width;
    let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS;
    unsafe {
        let _ = SetWindowPos(window, None, left, top, places.width, places.height, flags);
    }
    state(|state| {
        for row in state.lists.iter_mut().flat_map(|list| &mut list.rows) {
            row.layout.take();
        }
        state.reveal(places, false);
    });
    redraw(window);
}

fn redraw(window: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(window), None, false);
    }
}

/// Marks the row under the mouse, and draws only the rows where that changes something.
fn hover(window: HWND, places: Places, row: Option<(usize, usize)>) {
    let changed = state(|state| {
        let before = std::mem::replace(&mut state.hover, row);
        let changed = [before, row].into_iter().filter(|_| before != row).flatten();
        let areas = changed.map(|(list, row)| places.row(&state.lists, list, row));
        areas.collect::<Vec<_>>()
    });
    for area in changed.into_iter().flatten() {
        unsafe {
            let _ = InvalidateRect(Some(window), Some(&area), false);
        }
    }
}

/// Does something in the panel, and gives the text the font that comes out of it.
fn act(window: HWND, run: impl FnOnce(&mut State, Places) -> Option<Font>) {
    let Some(places) = places() else { return };
    let font = state(|state| {
        let font = run(state, places);
        if font.is_some() {
            state.reveal(places, false);
        }
        font
    });
    if let Some(Some(font)) = font {
        with(|app| app.set_font(font));
    }
    redraw(window);
}

/// Draws a part of the panel, or all of it.
fn paint(dc: HDC, part: Option<RECT>) {
    let (Some(places), Some((theme, scale))) = (places(), with(|app| app.look())) else {
        return;
    };
    let area = rect(0, 0, places.width, places.height);
    state(|state| {
        let State { write, lists, .. } = state;
        let layout = |row: &Row, area: RECT| -> Result<IDWriteTextLayout> {
            let (width, height) = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
            let format = match &row.font {
                Some(font) => paint::name_format(write, font, 14.0 * scale, height)?,
                None => paint::label_format(write, 12.0 * scale)?,
            };
            let name: Vec<u16> = row.name.encode_utf16().collect();
            unsafe { write.CreateTextLayout(&name, &format, width.max(0.0), height) }
        };
        paint::draw(write, dc, part.unwrap_or(area), |canvas: &Canvas| {
            let unit = |size: f32| size * scale;
            canvas.fill(area, theme.paper);
            // The ink of some fonts goes over the rows around: these are drawn too, and what is
            // behind the names comes first.
            let in_view = |list: usize| {
                let rows = (0..lists[list].rows.len()).map(move |row| (list, row));
                rows.filter(|(list, row)| {
                    let (at, more) = (places.row(lists, *list, *row), places.px(ROW));
                    canvas.shows(rect(at.left, at.top - more, at.right, at.bottom + more))
                })
            };
            for (list, row) in in_view(FAMILIES).chain(in_view(WEIGHTS)) {
                let color = if lists[list].chosen == Some(row) {
                    if state.active == list {
                        theme.selection
                    } else {
                        theme.hover
                    }
                } else if state.hover == Some((list, row)) {
                    theme.bar
                } else {
                    continue;
                };
                canvas.fill_round(places.row(lists, list, row), unit(5.0), color);
            }
            for (list, row) in in_view(FAMILIES).chain(in_view(WEIGHTS)) {
                let (at, row) = (places.row(lists, list, row), &lists[list].rows[row]);
                let at = rect(at.left + places.px(8), at.top, at.right - places.px(4), at.bottom);
                if let Some(name) = row.layout.get_or_init(|| layout(row, at).ok()) {
                    let color = if row.font.is_some() { theme.ink } else { theme.soft };
                    canvas.layout(at.left, at.top, name, color, false);
                }
            }
            let (above, below) = (places.list(FAMILIES).top, places.list(FAMILIES).bottom);
            canvas.fill(rect(0, 0, area.right, above), theme.paper);
            canvas.fill(rect(0, below, area.right, area.bottom), theme.paper);
            for list in [FAMILIES, WEIGHTS] {
                if let Some(thumb) = places.thumb(lists, list) {
                    let held = state.held.is_some_and(|(held, _)| held == list);
                    let color = if held { theme.soft } else { theme.hover };
                    canvas.fill_round(thumb, unit(3.0), color);
                }
            }
            let middle = (places.list(FAMILIES).right + places.list(WEIGHTS).left) / 2;
            canvas.fill(rect(middle, above, middle + places.px(1), below), theme.hover);
            canvas.outline(area, unit(7.0), unit(2.0), theme.hover);
        });
    });
}

extern "system" fn receive(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let (x, y) = (low(l.0), high(l.0));
    unsafe {
        match message {
            WM_LBUTTONDOWN => {
                SetFocus(Some(window)).ok();
                SetCapture(window);
                act(window, |state, places| state.press(places, x, y));
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
            }
            WM_CAPTURECHANGED => {
                state(|state| state.held = None);
                redraw(window);
            }
            WM_MOUSEMOVE => {
                let Some(places) = places() else {
                    return LRESULT(0);
                };
                if state(|state| state.held.is_some()) == Some(true) {
                    state(|state| state.drag(places, y));
                    redraw(window);
                } else {
                    let row = state(|state| places.row_at(&state.lists, x, y)).flatten();
                    hover(window, places, row);
                }
                watch_mouse(window, TRACKMOUSEEVENT_FLAGS(0));
            }
            WM_MOUSELEAVE => {
                if let Some(places) = places() {
                    hover(window, places, None);
                }
            }
            WM_MOUSEWHEEL => {
                let mut at = POINT { x, y };
                let _ = ScreenToClient(window, &mut at);
                act(window, |state, places| {
                    let list = places.list_at(at.x, at.y).unwrap_or(state.active);
                    state.wheel -= high(w.0 as isize) * 3 * places.px(ROW);
                    let by = state.wheel / 120;
                    state.wheel -= by * 120;
                    state.scroll(places, list, by);
                    state.hover = places.row_at(&state.lists, at.x, at.y);
                    None
                });
            }
            WM_KEYDOWN => key(window, VIRTUAL_KEY(w.0 as u16)),
            WM_CHAR => {
                let letter = char::from_u32(w.0 as u32).filter(|letter| !letter.is_control());
                if let Some(letter) = letter {
                    let time = GetMessageTime();
                    act(window, |state, _| state.type_letter(letter, time));
                }
            }
            // The main window can only lose the keyboard and the mouse after this message.
            WM_KILLFOCUS => {
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            WM_CLOSE if GetFocus() == window => {}
            WM_CLOSE => close(true),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut area = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut area);
                paint(dc, Some(area.rcPaint));
                let _ = EndPaint(window, &area);
            }
            WM_PRINTCLIENT => paint(HDC(w.0 as _), None),
            _ => return DefWindowProcW(window, message, w, l),
        }
    }
    LRESULT(0)
}

fn key(window: HWND, key: VIRTUAL_KEY) {
    let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
    if ctrl && !alt {
        if let (Some(chosen), Some(main)) = (shortcut(key, shift), state(|state| state.main)) {
            command(main, chosen);
        }
        return;
    }
    match key {
        VK_RETURN => close(true),
        VK_ESCAPE => close(false),
        VK_LEFT => act(window, |state, _| {
            state.active = FAMILIES;
            None
        }),
        VK_RIGHT => act(window, |state, _| {
            state.active = WEIGHTS;
            None
        }),
        VK_TAB => act(window, |state, _| {
            state.active = 1 - state.active;
            None
        }),
        VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_HOME | VK_END => act(window, |state, places| {
            let area = places.list(state.active);
            let page = ((area.bottom - area.top) / places.px(ROW) - 1).max(1) as isize;
            state.step(match key {
                VK_UP => -1,
                VK_DOWN => 1,
                VK_PRIOR => -page,
                VK_NEXT => page,
                VK_HOME => isize::MIN,
                _ => isize::MAX,
            })
        }),
        _ => {}
    }
}

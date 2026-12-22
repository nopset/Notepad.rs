//! The panel to find and replace: a small window over the text. The fields are the ones of Windows,
//! which bring input methods, undo and screen readers with them. Everything else is drawn here.
//!
//! Windows sends messages in the middle of its functions, so none is called while the state here or
//! the state of the main window is held.

use super::{
    app::Command,
    command, down, high, low,
    paint::{self, Canvas, Surface, Tools, rect},
    shortcut, watch_mouse, with,
};
use notepad_rs::search::Options;
use std::cell::{Cell, RefCell};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{DirectWrite::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{EM_LIMITTEXT, EM_REPLACESEL, EM_SETCUEBANNER, EM_SETSEL, WM_MOUSELEAVE},
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    core::*,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    MatchCase,
    Regex,
    Previous,
    Next,
    Close,
    Replace,
    ReplaceAll,
}

/// The windows, which are the same from the first time to the end.
#[derive(Clone, Copy)]
struct Windows {
    main: HWND,
    panel: HWND,
    find: HWND,
    replace: HWND,
}

struct Look {
    surface: Surface,
    middle: IDWriteTextFormat,
    count: IDWriteTextFormat,
    font: HFONT,
    scale: f32,
}

thread_local! {
    static WINDOWS: Cell<Option<Windows>> = const { Cell::new(None) };
    static LOOK: RefCell<Option<Look>> = const { RefCell::new(None) };
    /// Open, and with the row to replace.
    static OPEN: Cell<(bool, bool)> = const { Cell::new((false, false)) };
    static HOVER: Cell<Option<Button>> = const { Cell::new(None) };
    static PRESSED: Cell<Option<Button>> = const { Cell::new(None) };
    /// The colors of the fields, and the brush for the one behind the text.
    static COLORS: Cell<(u32, u32, HBRUSH)> = const { Cell::new((0, 0, HBRUSH(std::ptr::null_mut()))) };
    static FIELD: Cell<WNDPROC> = const { Cell::new(None) };
}

pub fn is_open() -> bool {
    OPEN.get().0
}

/// Opens the panel, or goes to it when it is open.
pub fn open(main: HWND, replacing: bool) {
    let Some(windows) = WINDOWS.get().or_else(|| create(main).ok()) else {
        return;
    };
    let was_open = is_open();
    let in_field = unsafe { GetFocus() } == windows.find;
    // The text to find is what is selected, when it is part of a line.
    let selected = with(|app| {
        let doc = app.doc();
        let range = doc.selection().range();
        let one_line = range.len() <= 200 && doc.line_of(range.start) == doc.line_of(range.end);
        (one_line && !range.is_empty()).then(|| doc.selected_text())
    });
    OPEN.set((true, replacing || (was_open && OPEN.get().1)));
    place();
    let is_regex = options().regex;
    if let Some(Some(selected)) = selected.filter(|_| !in_field && !is_regex) {
        set_text(windows.find, &selected);
    }
    search(windows);
    with(|app| app.count_matches());
    unsafe {
        let _ = ShowWindow(windows.panel, SW_SHOWNA);
        // Ctrl+H with something to find already goes on to what replaces it.
        let field = if replacing && was_open && in_field {
            windows.replace
        } else {
            windows.find
        };
        let _ = SetFocus(Some(field));
        SendMessageW(field, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
}

pub fn close(main: HWND) {
    let Some(windows) = WINDOWS.get().filter(|_| is_open()) else {
        return;
    };
    OPEN.set((false, false));
    unsafe {
        let _ = SetFocus(Some(main));
        let _ = ShowWindow(windows.panel, SW_HIDE);
    }
    with(|app| app.panel_closed());
}

/// Direct2D has to go before the program ends.
pub fn release() {
    LOOK.take();
}

fn create(main: HWND) -> Result<Windows> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = w!("notepad.rs panel");
        let kind = WNDCLASSW {
            lpfnWndProc: Some(receive),
            hInstance: module.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&kind);
        let window = |class, parent, style| {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                None,
                WS_CHILD | style,
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                Some(module.into()),
                None,
            )
        };
        let panel = window(class, main, WS_CLIPCHILDREN)?;
        let field = |hint: PCWSTR| -> Result<HWND> {
            let field = window(w!("EDIT"), panel, WINDOW_STYLE(ES_AUTOHSCROLL as u32))?;
            SendMessageW(field, EM_LIMITTEXT, Some(WPARAM(2000)), None);
            SendMessageW(field, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(hint.0 as isize)));
            let ours: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = receive_field;
            let before = SetWindowLongPtrW(field, GWLP_WNDPROC, ours as usize as isize);
            FIELD.set(std::mem::transmute::<isize, WNDPROC>(before));
            Ok(field)
        };
        let windows = Windows {
            main,
            panel,
            find: field(w!("Find"))?,
            replace: field(w!("Replace with"))?,
        };
        WINDOWS.set(Some(windows));
        Ok(windows)
    }
}

/// Everything that is drawn is placed from the size of the panel.
struct Places {
    scale: f32,
    width: i32,
}

impl Places {
    fn px(&self, size: i32) -> i32 {
        (size as f32 * self.scale).round() as i32
    }

    /// From the right side, in the first row or in the second.
    fn button(&self, button: Button) -> RECT {
        let (right, width, row) = match button {
            Button::Close => (5, 30, 0),
            Button::Next => (35, 30, 0),
            Button::Previous => (65, 30, 0),
            Button::Regex => (97, 30, 0),
            Button::MatchCase => (127, 30, 0),
            Button::ReplaceAll => (5, 40, 1),
            Button::Replace => (47, 66, 1),
        };
        let (right, top) = (self.width - self.px(right), self.px(6 + row * 36));
        rect(right - self.px(width), top, right, top + self.px(30))
    }

    /// The boxes of the two fields have the same width.
    fn field(&self, row: i32) -> RECT {
        let top = self.px(6 + row * 36);
        rect(self.px(6), top, self.width - self.px(235), top + self.px(30))
    }

    fn count(&self) -> RECT {
        let button = self.button(Button::MatchCase);
        rect(self.field(0).right, button.top, button.left - self.px(6), button.bottom)
    }

    fn at(&self, x: i32, y: i32, replacing: bool) -> Option<Button> {
        use Button::*;
        let last = if replacing { 7 } else { 5 };
        let all = [MatchCase, Regex, Previous, Next, Close, Replace, ReplaceAll];
        all.into_iter().take(last).find(|button| {
            let area = self.button(*button);
            x >= area.left && x < area.right && y >= area.top && y < area.bottom
        })
    }
}

fn places() -> Option<Places> {
    let scale = with(|app| app.look().1)?;
    let mut area = RECT::default();
    unsafe { GetClientRect(WINDOWS.get()?.panel, &mut area).ok()? };
    Some(Places {
        scale,
        width: area.right,
    })
}

/// Puts the panel in its corner, with the colors and the scale of the main window.
pub fn place() {
    let Some(windows) = WINDOWS.get().filter(|_| is_open()) else {
        return;
    };
    let look = with(|app| (app.look(), app.width(), app.bar_height(), app.write()));
    let Some(((theme, scale), window, bar, write)) = look else {
        return;
    };
    if window == 0 {
        return; // minimized
    }
    let mut places = Places { scale, width: 0 };
    places.width = places.px(470).min(window - places.px(32));
    let replacing = OPEN.get().1;
    let (left, top) = (window - places.px(18) - places.width, bar + places.px(8));
    let height = places.px(if replacing { 78 } else { 42 });
    let color = |rgb: u32| (rgb & 0xFF) << 16 | rgb & 0xFF00 | rgb >> 16;
    unsafe {
        let brush = CreateSolidBrush(COLORREF(color(theme.bar)));
        let (.., old) = COLORS.replace((color(theme.ink), color(theme.bar), brush));
        let _ = DeleteObject(old.into());
        if LOOK.with_borrow(|look| look.as_ref().is_none_or(|look| look.scale != scale)) {
            let font = CreateFontW(
                -places.px(14),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );
            for field in [windows.find, windows.replace] {
                SendMessageW(field, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
            let make = || -> Result<Look> {
                let middle = paint::label_format(&write, 13.0 * scale, false)?;
                middle.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                Ok(Look {
                    surface: Surface::new(windows.panel, Some(Tools::new()?)),
                    middle,
                    count: paint::label_format(&write, 12.0 * scale, true)?,
                    font,
                    scale,
                })
            };
            let old = LOOK.replace(make().ok());
            if let Some(old) = old {
                let _ = DeleteObject(old.font.into());
            }
        }
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS;
        let _ = SetWindowPos(windows.panel, None, left, top, places.width, height, flags);
        for (row, field) in [windows.find, windows.replace].into_iter().enumerate() {
            let area = places.field(row as i32);
            let (inset, line) = (places.px(8), places.px(20));
            let _ = SetWindowPos(
                field,
                None,
                area.left + inset,
                (area.top + area.bottom - line) / 2,
                area.right - area.left - 2 * inset,
                line,
                flags,
            );
            let show = if row == 0 || replacing { SW_SHOWNA } else { SW_HIDE };
            let _ = ShowWindow(field, show);
            let _ = InvalidateRect(Some(field), None, true);
        }
        let _ = InvalidateRect(Some(windows.panel), None, false);
    }
    let area = rect(left, top, left + places.width, top + height);
    with(|app| app.set_panel(Some((windows.panel, area))));
}

fn text(field: HWND) -> String {
    unsafe {
        let mut text = vec![0; GetWindowTextLengthW(field) as usize + 1];
        let length = GetWindowTextW(field, &mut text) as usize;
        String::from_utf16_lossy(&text[..length])
    }
}

fn set_text(field: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(field, &HSTRING::from(text));
    }
}

fn options() -> Options {
    with(|app| app.search_options()).unwrap_or_default()
}

fn search(windows: Windows) {
    let (text, options) = (text(windows.find), options());
    with(|app| app.set_query(text, options));
}

fn press(windows: Windows, button: Button) {
    let mut options = options();
    match button {
        Button::MatchCase | Button::Regex => {
            match button {
                Button::MatchCase => options.match_case ^= true,
                _ => options.regex ^= true,
            }
            let text = text(windows.find);
            with(|app| app.set_query(text, options));
        }
        Button::Next => command(windows.main, Command::FindNext),
        Button::Previous => command(windows.main, Command::FindPrevious),
        Button::Close => close(windows.main),
        Button::Replace => {
            let new = text(windows.replace);
            with(|app| app.replace(&new));
        }
        Button::ReplaceAll => {
            let new = text(windows.replace);
            with(|app| app.replace_all(&new));
        }
    }
    redraw();
}

fn redraw() {
    if let Some(windows) = WINDOWS.get() {
        unsafe {
            let _ = InvalidateRect(Some(windows.panel), None, false);
        }
    }
}

fn hover(button: Option<Button>) {
    if HOVER.replace(button) != button {
        redraw();
    }
}

fn paint(windows: Windows) {
    let state = with(|app| (app.look(), app.search_label(), app.search_options()));
    let (Some(places), Some(((theme, scale), label, options))) = (places(), state) else {
        return;
    };
    let mut area = RECT::default();
    let (focus, replacing) = unsafe {
        let _ = GetClientRect(windows.panel, &mut area);
        (GetFocus(), OPEN.get().1)
    };
    LOOK.with_borrow_mut(|look| {
        let Some(look) = look else { return };
        look.surface.resize(area.right, area.bottom);
        look.surface.draw(area, |canvas: &Canvas| {
            let unit = |size: f32| size * scale;
            let line = unit(1.1);
            canvas.fill(area, theme.paper);
            canvas.outline(rect(0, 0, area.right, area.bottom), unit(7.0), unit(2.0), theme.hover);
            for (row, field) in [windows.find, windows.replace].into_iter().enumerate() {
                if row == 0 || replacing {
                    let place = places.field(row as i32);
                    canvas.fill_round(place, unit(5.0), theme.bar);
                    if focus == field {
                        canvas.outline(place, unit(5.0), line, theme.rust);
                    }
                }
            }
            canvas.text(places.count(), &label, &look.count, theme.soft);

            let button = |button: Button, on: bool| {
                let area = places.button(button);
                if on || HOVER.get() == Some(button) {
                    canvas.fill_round(area, unit(5.0), if on { theme.selection } else { theme.hover });
                }
                area
            };
            let name = |area, name| canvas.text(area, name, &look.middle, theme.ink);
            name(button(Button::MatchCase, options.match_case), "Aa");
            name(button(Button::Regex, options.regex), ".*");
            for (which, way) in [(Button::Previous, -1.0), (Button::Next, 1.0)] {
                let area = button(which, false);
                let (x, y) = middle(area);
                canvas.line((x, y - unit(5.0)), (x, y + unit(5.0)), line, theme.ink);
                for side in [-4.0, 4.0] {
                    let end = (x, y + unit(5.0 * way));
                    canvas.line((x + unit(side), y + unit(way)), end, line, theme.ink);
                }
            }
            let (x, y) = middle(button(Button::Close, false));
            let size = unit(4.0);
            canvas.line((x - size, y - size), (x + size, y + size), line, theme.ink);
            canvas.line((x + size, y - size), (x - size, y + size), line, theme.ink);
            if replacing {
                name(button(Button::Replace, false), "Replace");
                name(button(Button::ReplaceAll, false), "All");
            }
        });
    });
}

fn middle(area: RECT) -> (f32, f32) {
    (
        (area.left + area.right) as f32 / 2.0,
        (area.top + area.bottom) as f32 / 2.0,
    )
}

extern "system" fn receive(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(windows) = WINDOWS.get() else {
        return unsafe { DefWindowProcW(window, message, w, l) };
    };
    let button = || places()?.at(low(l.0), high(l.0), OPEN.get().1);
    unsafe {
        match message {
            WM_CTLCOLOREDIT => {
                let (ink, paper, brush) = COLORS.get();
                let dc = HDC(w.0 as _);
                SetTextColor(dc, COLORREF(ink));
                SetBkColor(dc, COLORREF(paper));
                return LRESULT(brush.0 as isize);
            }
            WM_COMMAND if l.0 != 0 => match (w.0 >> 16) as u32 {
                EN_CHANGE if l.0 == windows.find.0 as isize && is_open() => search(windows),
                EN_SETFOCUS | EN_KILLFOCUS => redraw(),
                _ => {}
            },
            WM_MOUSEMOVE => {
                hover(button());
                watch_mouse(window, TRACKMOUSEEVENT_FLAGS(0));
            }
            WM_MOUSELEAVE => hover(None),
            WM_LBUTTONDOWN => PRESSED.set(button()),
            WM_LBUTTONUP => {
                let pressed = PRESSED.take();
                if let Some(button) = button().filter(|button| pressed == Some(*button)) {
                    press(windows, button);
                }
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let _ = ValidateRect(Some(window), None);
                paint(windows);
            }
            WM_PRINTCLIENT => {
                paint(windows);
                LOOK.with_borrow(|look| {
                    if let Some(look) = look {
                        look.surface.print(HDC(w.0 as _));
                    }
                });
            }
            _ => return DefWindowProcW(window, message, w, l),
        }
    }
    LRESULT(0)
}

extern "system" fn receive_field(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let used = match message {
        WM_KEYDOWN => field_key(window, VIRTUAL_KEY(w.0 as u16)),
        WM_SYSKEYDOWN if w.0 == VK_Z.0 as usize => {
            WINDOWS.get().inspect(|w| command(w.main, Command::WordWrap)).is_some()
        }
        WM_SYSCHAR => w.0 | 0x20 == 'z' as usize,
        // Signs that keys with Ctrl type. A field beeps at the ones that it does not know.
        WM_CHAR => w.0 == 0x7F || (w.0 < 0x20 && ![1, 3, 8, 22, 24, 26].contains(&w.0)),
        _ => false,
    };
    if used {
        return LRESULT(0);
    }
    unsafe { CallWindowProcW(FIELD.get(), window, message, w, l) }
}

/// True when the field must not get the key.
fn field_key(field: HWND, key: VIRTUAL_KEY) -> bool {
    let Some(windows) = WINDOWS.get() else { return false };
    let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
    let step = |back| {
        let way = if back { Command::FindPrevious } else { Command::FindNext };
        command(windows.main, way);
    };
    match key {
        VK_RETURN if field == windows.replace && ctrl => press(windows, Button::ReplaceAll),
        VK_RETURN if field == windows.replace && !shift => press(windows, Button::Replace),
        VK_RETURN | VK_F3 => step(shift),
        VK_ESCAPE => close(windows.main),
        VK_TAB if !ctrl => {
            if OPEN.get().1 {
                let other = if field == windows.find {
                    windows.replace
                } else {
                    windows.find
                };
                unsafe {
                    let _ = SetFocus(Some(other));
                    SendMessageW(other, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                }
            }
        }
        VK_BACK if ctrl && !alt => delete_word(field),
        _ if ctrl && !alt => {
            use Command::*;
            return match shortcut(key, shift) {
                None | Some(Undo | Redo | Cut | Copy | Paste | SelectAll) => false,
                Some(chosen) => {
                    command(windows.main, chosen);
                    true
                }
            };
        }
        _ => return false,
    }
    true
}

/// Fields of Windows do not have it.
fn delete_word(field: HWND) {
    let text: Vec<u16> = text(field).encode_utf16().collect();
    let (mut start, mut end) = (0u32, 0u32);
    unsafe {
        let (first, last) = (WPARAM(&raw mut start as usize), LPARAM(&raw mut end as isize));
        SendMessageW(field, windows::Win32::UI::Controls::EM_GETSEL, Some(first), Some(last));
        if start == end {
            let space = |unit: &u16| *unit == u16::from(b' ');
            let before = &text[..(start as usize).min(text.len())];
            let word = before.iter().rposition(|unit| !space(unit)).unwrap_or(0);
            start = before[..word].iter().rposition(space).map_or(0, |at| at as u32 + 1);
            let range = (WPARAM(start as usize), LPARAM(end as isize));
            SendMessageW(field, EM_SETSEL, Some(range.0), Some(range.1));
        }
        let nothing = w!("");
        SendMessageW(field, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(nothing.0 as isize)));
    }
}

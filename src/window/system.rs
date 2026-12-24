//! Small pieces of Windows: dialogs, clipboard, theme and menus.

use super::app::Command;
use notepad_rs::load::has_memory_for;
use ropey::Rope;
use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::*,
        Globalization::*,
        Graphics::{Dwm::*, Gdi::ClientToScreen},
        Security::*,
        System::{
            Com::*, DataExchange::*, LibraryLoader::*, Memory::*, Ole::CF_UNICODETEXT, Registry::*, Threading::*,
        },
        UI::{
            Shell::{Common::COMDLG_FILTERSPEC, *},
            WindowsAndMessaging::*,
        },
    },
    core::*,
};

/// NOTEPAD_RS_THEME is for tests, which must not change the theme of the user.
pub fn is_dark() -> bool {
    if let Some(theme) = std::env::var_os("NOTEPAD_RS_THEME") {
        return theme == "dark";
    }
    let mut light = 1u32;
    let mut size = 4;
    unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        );
    }
    light == 0
}

/// Whether Windows gave this program more rights than the others of the user have.
pub fn is_elevated() -> bool {
    let mut kind = TokenElevationTypeDefault;
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() {
            let size = size_of_val(&kind) as u32;
            let place = Some((&raw mut kind).cast());
            let _ = GetTokenInformation(token, TokenElevationType, place, size, &mut 0);
            let _ = CloseHandle(token);
        }
    }
    kind == TokenElevationTypeFull
}

/// As Windows compares names, where capital letters are the same as small ones.
pub fn is_same_path(one: &Path, other: &Path) -> bool {
    let wide = |path: &Path| path.as_os_str().encode_wide().collect::<Vec<u16>>();
    unsafe { CompareStringOrdinal(&wide(one), &wide(other), true) == CSTR_EQUAL }
}

/// The border, the shadow and the menus of the window follow the theme.
pub fn set_dark(window: HWND, dark: bool) {
    let value = BOOL::from(dark);
    unsafe {
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const value).cast(), 4);
        // Windows has no documented way to get dark menus. These two functions have kept their
        // numbers since Windows 10 1903; without them the menus are only light.
        let Ok(library) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else {
            return;
        };
        let ordinal = |n: usize| GetProcAddress(library, PCSTR(n as *const u8));
        if let (Some(mode), Some(flush)) = (ordinal(135), ordinal(136)) {
            type Function = unsafe extern "system" fn() -> isize;
            type Mode = unsafe extern "system" fn(i32) -> i32;
            type Flush = unsafe extern "system" fn();
            std::mem::transmute::<Function, Mode>(mode)(if dark { 2 } else { 3 });
            std::mem::transmute::<Function, Flush>(flush)();
        }
    }
}

pub fn message(window: HWND, text: &str, buttons: MESSAGEBOX_STYLE) -> bool {
    let answer = unsafe {
        MessageBoxW(
            Some(window),
            &HSTRING::from(text),
            w!("Notepad.rs"),
            buttons | MB_ICONWARNING,
        )
    };
    answer == IDYES || answer == IDOK
}

pub fn inform(window: HWND, text: &str) {
    let buttons = MB_OK | MB_ICONINFORMATION;
    unsafe { MessageBoxW(Some(window), &HSTRING::from(text), w!("Notepad.rs"), buttons) };
}

/// A question where nothing is wrong.
pub fn ask(window: HWND, text: &str) -> bool {
    let buttons = MB_YESNO | MB_ICONQUESTION;
    unsafe { MessageBoxW(Some(window), &HSTRING::from(text), w!("Notepad.rs"), buttons) == IDYES }
}

/// Whether to save a text before its tab closes. None when the tab stays open.
pub fn ask_to_save(window: HWND, name: &str) -> Option<bool> {
    let text = HSTRING::from(format!("Do you want to save changes to {name}?"));
    let buttons = MB_YESNOCANCEL | MB_ICONQUESTION;
    match unsafe { MessageBoxW(Some(window), &text, w!("Notepad.rs"), buttons) } {
        IDYES => Some(true),
        IDNO => Some(false),
        _ => None,
    }
}

const FILTERS: [COMDLG_FILTERSPEC; 2] = [
    COMDLG_FILTERSPEC {
        pszName: w!("Text files (*.txt)"),
        pszSpec: w!("*.txt"),
    },
    COMDLG_FILTERSPEC {
        pszName: w!("All files (*.*)"),
        pszSpec: w!("*.*"),
    },
];

fn item_path(item: &IShellItem) -> Result<PathBuf> {
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(HSTRING::from_wide(name.as_wide()).to_os_string());
        CoTaskMemFree(Some(name.0.cast()));
        Ok(path)
    }
}

/// COM is only started for the dialogs, so that it does not slow down opening the window.
fn start_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
}

pub fn ask_open(window: HWND) -> Vec<PathBuf> {
    start_com();
    let ask = || unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetFileTypes(&FILTERS)?;
        dialog.SetFileTypeIndex(2)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)?;
        dialog.Show(Some(window))?;
        let items = dialog.GetResults()?;
        (0..items.GetCount()?)
            .map(|n| item_path(&items.GetItemAt(n)?))
            .collect::<Result<Vec<_>>>()
    };
    ask().unwrap_or_default()
}

pub fn ask_save(window: HWND, name: &str) -> Option<PathBuf> {
    start_com();
    let ask = || unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetFileTypes(&FILTERS)?;
        let is_text = Path::new(name)
            .extension()
            .is_none_or(|e| e.eq_ignore_ascii_case("txt"));
        dialog.SetFileTypeIndex(if is_text { 1 } else { 2 })?;
        dialog.SetDefaultExtension(w!("txt"))?;
        dialog.SetFileName(&HSTRING::from(name))?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT)?;
        dialog.Show(Some(window))?;
        item_path(&dialog.GetResult()?)
    };
    ask().ok()
}

struct Clipboard;

impl Clipboard {
    fn open(window: HWND) -> Option<Self> {
        // Another program may have it for a moment.
        for _ in 0..25 {
            if unsafe { OpenClipboard(Some(window)) }.is_ok() {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// False when the text did not get there, so that cutting does not delete it.
pub fn copy(window: HWND, text: &Rope) -> bool {
    let Some(_open) = Clipboard::open(window) else {
        return false;
    };
    unsafe {
        // The text goes straight to its place, as it may be a very long one.
        let units = text.len_utf16_cu();
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, (units + 1) * 2) else {
            return false;
        };
        let mut place = GlobalLock(memory).cast::<u16>();
        if !place.is_null() {
            for unit in text.chunks().flat_map(str::encode_utf16).chain([0]) {
                place.write(unit);
                place = place.add(1);
            }
            let _ = GlobalUnlock(memory);
            if EmptyClipboard().is_ok() && SetClipboardData(CF_UNICODETEXT.0.into(), Some(HANDLE(memory.0))).is_ok() {
                return true;
            }
        }
        // The clipboard did not take it.
        let _ = GlobalFree(Some(memory));
        false
    }
}

/// Gives the text of the clipboard in parts. False when there is no memory for it.
pub fn paste(window: HWND, mut take: impl FnMut(&str)) -> bool {
    let Some(open) = Clipboard::open(window) else {
        return true;
    };
    unsafe {
        let Ok(data) = GetClipboardData(CF_UNICODETEXT.0.into()) else {
            return true;
        };
        let memory = HGLOBAL(data.0);
        let size = GlobalSize(memory);
        if !has_memory_for(size as u64 * 2) {
            return false;
        }
        let place = GlobalLock(memory).cast::<u16>();
        if place.is_null() {
            return true;
        }
        let units = std::slice::from_raw_parts(place, size / 2);
        let end = if GetClipboardOwner().is_ok_and(|owner| owner == window) {
            // Files that are not text have zeros in the middle, and cutting must not lose the rest.
            units.iter().rposition(|unit| *unit != 0).map_or(0, |last| last + 1)
        } else {
            units.iter().position(|unit| *unit == 0).unwrap_or(units.len())
        };
        let mut part = String::new();
        for c in char::decode_utf16(units[..end].iter().copied()) {
            part.push(c.unwrap_or(char::REPLACEMENT_CHARACTER));
            if part.len() > 64 * 1024 {
                take(&part);
                part.clear();
            }
        }
        take(&part);
        let _ = GlobalUnlock(memory);
        // Windows made a copy of the text in this program, and only lets it go when the clipboard
        // is opened again.
        if size > 64 * 1024 {
            drop(open);
            Clipboard::open(window);
        }
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Usable,
    Unusable,
    Checked,
}

impl State {
    pub fn usable(usable: bool) -> Self {
        if usable { Self::Usable } else { Self::Unusable }
    }
}

/// Name, shortcut, command and state. None is a separator.
pub type Row = Option<(&'static str, &'static str, Command, State)>;

/// Shows a menu at a point of the window, which gets the chosen command as WM_COMMAND.
pub fn menu(window: HWND, x: i32, y: i32, rows: &[Row]) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for row in rows {
            let _ = match row {
                Some((name, keys, command, state)) => {
                    let state = match state {
                        State::Usable => MF_STRING,
                        State::Unusable => MF_STRING | MF_GRAYED,
                        State::Checked => MF_STRING | MF_CHECKED,
                    };
                    AppendMenuW(
                        menu,
                        state,
                        *command as usize,
                        &HSTRING::from(format!("{name}\t{keys}")),
                    )
                }
                None => AppendMenuW(menu, MF_SEPARATOR, 0, None),
            };
        }
        let mut at = POINT { x, y };
        let _ = ClientToScreen(window, &mut at);
        let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_RIGHTBUTTON, at.x, at.y, None, window, None);
        let _ = DestroyMenu(menu);
    }
}

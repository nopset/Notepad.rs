//! Small pieces of Windows: dialogs, clipboard, theme and menus.

use super::app::Command;
use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::ClientToScreen},
        System::{Com::*, DataExchange::*, LibraryLoader::*, Memory::*, Ole::CF_UNICODETEXT, Registry::*},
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
            w!("notepad.rs"),
            buttons | MB_ICONWARNING,
        )
    };
    answer == IDYES || answer == IDOK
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
        for _ in 0..10 {
            if unsafe { OpenClipboard(Some(window)) }.is_ok() {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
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
pub fn copy(window: HWND, text: &str) -> bool {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let Some(_open) = Clipboard::open(window) else {
        return false;
    };
    unsafe {
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2) else {
            return false;
        };
        let place = GlobalLock(memory);
        if place.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), place.cast(), text.len());
        let _ = GlobalUnlock(memory);
        EmptyClipboard().is_ok() && SetClipboardData(CF_UNICODETEXT.0.into(), Some(HANDLE(memory.0))).is_ok()
    }
}

pub fn paste(window: HWND) -> Option<String> {
    let _open = Clipboard::open(window)?;
    unsafe {
        let memory = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0.into()).ok()?.0);
        let place = GlobalLock(memory).cast::<u16>();
        if place.is_null() {
            return None;
        }
        let text = std::slice::from_raw_parts(place, GlobalSize(memory) / 2);
        let end = text.iter().position(|unit| *unit == 0).unwrap_or(text.len());
        let text = String::from_utf16_lossy(&text[..end]);
        let _ = GlobalUnlock(memory);
        Some(text)
    }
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

//! Taking the place of the Windows Notepad.
//!
//! Windows can be told to start another program whenever `notepad.exe` is started, by whatever name
//! or path. That is a setting for the whole computer, in the registry, which needs an
//! administrator. The file of Windows stays as it is.

use super::{app, system};
use notepad_rs::notepad;
use std::{
    ffi::OsString,
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Environment::GetCommandLineW, Registry::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
    core::*,
};

const KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\notepad.exe";
/// What was there before, to put it back.
const BEFORE: &str = "notepad.rs before";

fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    let mut text = [0u16; 1000];
    let mut size = size_of_val(&text) as u32;
    let place = Some(text.as_mut_ptr().cast());
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let read = unsafe { RegGetValueW(root, &key, &name, RRF_RT_REG_SZ, None, place, Some(&mut size)) };
    read.is_ok()
        .then(|| String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1)]))
}

fn set_text(root: HKEY, key: &str, name: &str, text: &str) -> Result<()> {
    let text = HSTRING::from(text);
    let size = (text.len() + 1) * 2;
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    unsafe { RegSetKeyValueW(root, &key, &name, REG_SZ.0, Some(text.as_ptr().cast()), size as u32).ok() }
}

/// Windows 11 has rules of its own below the key, which send `notepad.exe` to the program of the
/// Store. They count while this is 1.
fn set_filter(root: HKEY, key: &str, on: u32) -> Result<()> {
    let value = Some((&raw const on).cast());
    unsafe { RegSetKeyValueW(root, &HSTRING::from(key), w!("UseFilter"), REG_DWORD.0, value, 4).ok() }
}

fn delete(root: HKEY, key: &str, name: &str) -> Result<()> {
    match unsafe { RegDeleteKeyValueW(root, &HSTRING::from(key), &HSTRING::from(name)) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        other => other.ok(),
    }
}

fn is_ours(command: &str) -> bool {
    command.to_lowercase().ends_with("notepad-rs.exe\" --notepad")
}

fn write(root: HKEY, key: &str, program: &str) -> Result<()> {
    if let Some(other) = text(root, key, "Debugger").filter(|command| !is_ours(command)) {
        set_text(root, key, BEFORE, &other)?;
    }
    set_filter(root, key, 0)?;
    set_text(root, key, "Debugger", &format!("\"{program}\" --notepad"))
}

fn erase(root: HKEY, key: &str) -> Result<()> {
    // Another program may have taken the place since then.
    if !text(root, key, "Debugger").is_some_and(|command| is_ours(&command)) {
        return delete(root, key, BEFORE);
    }
    if let Some(before) = text(root, key, BEFORE) {
        set_text(root, key, "Debugger", &before)?;
        return delete(root, key, BEFORE);
    }
    delete(root, key, "Debugger")?;
    let mut rules = HKEY::default();
    let open = unsafe { RegOpenKeyExW(root, &HSTRING::from(format!("{key}\\0")), None, KEY_READ, &mut rules) };
    if open.is_ok() {
        let _ = unsafe { RegCloseKey(rules) };
        return set_filter(root, key, 1);
    }
    delete(root, key, "UseFilter")
}

/// Starts this program instead of the Windows Notepad, for all users.
pub fn replace() -> Result<()> {
    let program = std::env::current_exe().map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    write(HKEY_LOCAL_MACHINE, KEY, &program.to_string_lossy())
}

pub fn restore() -> Result<()> {
    erase(HKEY_LOCAL_MACHINE, KEY)
}

/// The first part of a command line and what comes after it. Parts with spaces are in quotes.
fn split(line: &[u16]) -> (&[u16], &[u16]) {
    let is_space = |unit: &u16| *unit == 32 || *unit == 9;
    let start = line.iter().position(|unit| !is_space(unit)).unwrap_or(line.len());
    let line = &line[start..];
    let mut quoted = false;
    let end = line.iter().position(|unit| {
        quoted ^= *unit == 34;
        is_space(unit) && !quoted
    });
    line.split_at(end.unwrap_or(line.len()))
}

/// The file in a command line for the Windows Notepad, after the name of that program. As there, a
/// name with spaces needs no quotes, and one without an extension may be a text file.
fn asked_file(line: &[u16]) -> Option<PathBuf> {
    let mut rest = split(line).1;
    loop {
        let (first, after) = split(rest);
        // How to read the file, which is found out here, or to print it.
        let option = String::from_utf16_lossy(first).to_lowercase();
        if !["/a", "/w", "/p", "/pt"].contains(&option.as_str()) {
            break;
        }
        rest = after;
    }
    let name = String::from_utf16_lossy(rest);
    let start = name.chars().take_while(|letter| letter.is_whitespace()).count();
    let end = name.trim_end().encode_utf16().count();
    let mut name = rest.get(start..end)?;
    if name.first() == Some(&34) {
        name = &name[1..];
        name = &name[..name.iter().position(|unit| *unit == 34).unwrap_or(name.len())];
    }
    if name.is_empty() {
        return None;
    }
    let file = PathBuf::from(OsString::from_wide(name));
    let file = std::path::absolute(&file).unwrap_or(file);
    let with = file.with_extension("txt");
    let bare = file.extension().is_none() && !file.exists() && with.exists();
    Some(if bare { with } else { file })
}

/// The file that was asked for when Windows started this program as its Notepad.
pub fn file() -> Option<PathBuf> {
    let line = unsafe { GetCommandLineW() };
    let line = unsafe { line.as_wide() };
    // The name of this program and `--notepad`.
    asked_file(split(split(line).1).1)
}

fn closed_event(path: &Path) -> HSTRING {
    let mut hash = DefaultHasher::new();
    path.to_string_lossy().to_lowercase().hash(&mut hash);
    HSTRING::from(format!("Local\\notepad.rs-closed-{:x}", hash.finish()))
}

/// Programs that need a text from the user, as Git does, start Notepad and wait until it ends. When
/// the file goes to a window that is already open, this one ends with its tab.
pub struct Waiting(HANDLE);

impl Waiting {
    /// Before the file is given, so that no end is missed.
    pub fn new(path: &Path) -> Result<Self> {
        unsafe { CreateEventW(None, true, false, &closed_event(path)).map(Self) }
    }

    pub fn until_closed(self, window: HWND) {
        unsafe {
            let mut id = 0;
            GetWindowThreadProcessId(window, Some(&mut id));
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, id) {
                WaitForMultipleObjects(&[self.0, process], false, INFINITE);
                let _ = CloseHandle(process);
            }
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The tab of a file was closed.
pub fn tell_closed(path: &Path) {
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &closed_event(path)) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

/// Where the Notepad of Windows 11 keeps its notes. None when it is not installed. A program with
/// another data folder is a test, which has to say where to look.
pub fn notes_folder() -> Option<PathBuf> {
    let folder = match (
        std::env::var_os("NOTEPAD_RS_NOTES"),
        std::env::var_os("NOTEPAD_RS_DATA"),
    ) {
        (Some(folder), _) => PathBuf::from(folder),
        (None, Some(_)) => return None,
        (None, None) => PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Packages\\Microsoft.WindowsNotepad_8wekyb3d8bbwe\\LocalState"),
    };
    folder.is_dir().then_some(folder)
}

/// Takes the Notepad of the Store from the computer, after its notes are safe here.
pub fn remove_notepad(window: HWND) {
    let Some(folder) = notes_folder() else {
        system::message(window, "The Windows Notepad is not installed.", MB_OK);
        return;
    };
    let count = notepad::notes(&folder).len();
    let question = format!(
        "Remove the Windows Notepad from this computer?\n\nIts open notes ({count}) are opened here first. \
         It can be installed again from the Microsoft Store."
    );
    if !system::ask(window, &question) {
        return;
    }
    // Again, as something may have been typed there before the answer.
    let (notes, unread) = notepad::read(&folder);
    if unread > 0 {
        let text = format!(
            "The Windows Notepad was not removed, because {unread} of its notes could not be read whole. \
             Close the Windows Notepad and try again."
        );
        system::message(window, &text, MB_OK);
        return;
    }
    let kept = super::with(|app| {
        app.import(notes);
        app.keep_now()
    });
    if !matches!(kept, Some(Ok(()))) {
        let text = "The Windows Notepad was not removed, because its notes could not be kept here.";
        system::message(window, text, MB_OK);
        return;
    }
    let main = window.0 as usize;
    std::thread::spawn(move || {
        let failed = usize::from(!uninstall());
        let _ = unsafe { PostMessageW(Some(HWND(main as _)), app::REMOVED, WPARAM(failed), LPARAM(0)) };
    });
}

fn uninstall() -> bool {
    // Tests never remove anything from the computer. They get a file as a sign.
    if let Some(folder) = std::env::var_os("NOTEPAD_RS_DATA") {
        return std::fs::write(PathBuf::from(folder).join("removed"), "").is_ok();
    }
    let script = "$ErrorActionPreference = 'Stop'; \
         Get-AppxPackage Microsoft.WindowsNotepad | Remove-AppxPackage; \
         New-Item HKCU:\\Software\\Classes\\.txt\\ShellNew -Force | New-ItemProperty -Name NullFile -Value ''";
    let system = std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into());
    Command::new(PathBuf::from(system).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_found_in_the_command_line() {
        let here = std::env::current_dir().unwrap();
        let file = |line: &str| asked_file(&line.encode_utf16().collect::<Vec<_>>());
        assert_eq!(file("notepad"), None);
        assert_eq!(file("\"C:\\Windows\\System32\\notepad.exe\"  "), None);
        assert_eq!(
            file("notepad.exe C:\\my notes\\a b.log "),
            Some("C:\\my notes\\a b.log".into())
        );
        assert_eq!(
            file("\"C:\\a b\\notepad.exe\" \"C:\\ação 😀.md\" more"),
            Some("C:\\ação 😀.md".into())
        );
        assert_eq!(file("notepad /A x.txt"), Some(here.join("x.txt")));
        assert_eq!(file("notepad /p \"C:\\x\""), Some("C:\\x".into()));

        let there = std::env::temp_dir().join(format!("notepad-rs-bare-{}", std::process::id()));
        std::fs::write(there.with_extension("txt"), "").unwrap();
        let line = format!("notepad {}", there.display());
        assert_eq!(file(&line), Some(there.with_extension("txt")));
        std::fs::remove_file(there.with_extension("txt")).unwrap();
    }

    /// In a key of its own, away from the real one.
    #[test]
    fn the_place_is_taken_and_given_back() {
        let base = format!("Software\\notepad.rs-instead-{}", std::process::id());
        let (root, key) = (HKEY_CURRENT_USER, format!("{base}\\notepad.exe"));
        let filter = || {
            let (mut value, mut size) = (9u32, 4);
            let place = Some((&raw mut value).cast());
            let read = unsafe {
                RegGetValueW(
                    root,
                    &HSTRING::from(&key),
                    w!("UseFilter"),
                    RRF_RT_REG_DWORD,
                    None,
                    place,
                    Some(&mut size),
                )
            };
            read.is_ok().then_some(value)
        };
        let program = "C:\\my programs\\notepad-rs.exe";
        write(root, &key, program).unwrap();
        let ours = Some("\"C:\\my programs\\notepad-rs.exe\" --notepad".to_owned());
        assert_eq!((text(root, &key, "Debugger"), filter()), (ours.clone(), Some(0)));
        erase(root, &key).unwrap();
        erase(root, &key).unwrap();
        assert_eq!((text(root, &key, "Debugger"), filter()), (None, None));

        // With the rules of Windows 11, and with another program before this one.
        set_text(root, &format!("{key}\\0"), "FilterFullPath", "x").unwrap();
        write(root, &key, program).unwrap();
        erase(root, &key).unwrap();
        assert_eq!((text(root, &key, "Debugger"), filter()), (None, Some(1)));
        set_text(root, &key, "Debugger", "other.exe").unwrap();
        write(root, &key, program).unwrap();
        write(root, &key, program).unwrap();
        assert_eq!(text(root, &key, "Debugger"), ours);
        erase(root, &key).unwrap();
        assert_eq!(text(root, &key, "Debugger").as_deref(), Some("other.exe"));
        assert_eq!(text(root, &key, BEFORE), None);
        let _ = unsafe { RegDeleteTreeW(root, &HSTRING::from(base)) };
    }
}

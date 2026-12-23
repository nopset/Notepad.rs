//! Looks for a newer version, only when the user asks for it. Nothing is downloaded or installed.

use super::{app, system};
use std::{
    cell::Cell,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
use windows::{
    Win32::{Foundation::*, System::Threading::CREATE_NO_WINDOW, UI::Shell::ShellExecuteW, UI::WindowsAndMessaging::*},
    core::*,
};

const LATEST: &str = "https://github.com/nopset/Notepad.rs/releases/latest";

thread_local! {
    static LOOKING: Cell<bool> = const { Cell::new(false) };
}

/// A version such as 1.2.3 in one number that can be compared.
fn number(version: &str) -> Option<usize> {
    let mut parts = version.split('.').map(|part| part.parse::<u16>().ok());
    let number = [parts.next()??, parts.next()??, parts.next()??]
        .iter()
        .fold(0, |number, part| number << 16 | usize::from(*part));
    (parts.next().is_none() && number > 0).then_some(number)
}

/// GitHub answers with the address of the newest version, which ends with its number.
fn newest(address: &str) -> Option<usize> {
    let (_, version) = address.trim().rsplit_once("/releases/tag/v")?;
    number(version)
}

fn ask_github() -> Option<usize> {
    // Tests never go online. They say who answers instead.
    let test = std::env::var("NOTEPAD_RS_LATEST").ok();
    if test.is_none() && std::env::var_os("NOTEPAD_RS_DATA").is_some() {
        return None;
    }
    // The curl of Windows, so that the program needs no network library, which would be loaded at
    // every start.
    let system = std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into());
    let answer = Command::new(Path::new(&system).join("System32\\curl.exe"))
        .args(["-q", "-s", "-o", "NUL", "-w", "%{redirect_url}", "--max-time", "10"])
        .arg(test.as_deref().unwrap_or(LATEST))
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .ok()?;
    newest(&String::from_utf8_lossy(&answer.stdout))
}

pub fn look(window: HWND) {
    if LOOKING.replace(true) {
        return;
    }
    let main = window.0 as usize;
    std::thread::spawn(move || {
        let found = ask_github().unwrap_or(0);
        let _ = unsafe { PostMessageW(Some(HWND(main as _)), app::UPDATE, WPARAM(found), LPARAM(0)) };
    });
}

/// Tells what was found. Zero when nobody answered.
pub fn tell(window: HWND, found: usize) {
    if !LOOKING.get() {
        return;
    }
    let this = env!("CARGO_PKG_VERSION");
    let open = if found == 0 {
        system::ask(
            window,
            "The newest version could not be found out.\n\nOpen the download page?",
        )
    } else if Some(found) > number(this) {
        let [major, minor, patch] = [32, 16, 0].map(|bits| found >> bits & 0xFFFF);
        let text = format!("Version {major}.{minor}.{patch} is available. This is {this}.\n\nOpen the download page?");
        system::ask(window, &text)
    } else {
        system::inform(window, &format!("This is the newest version, {this}."));
        false
    };
    LOOKING.set(false);
    if !open {
        return;
    }
    if let Some(folder) = std::env::var_os("NOTEPAD_RS_DATA") {
        let _ = std::fs::write(PathBuf::from(folder).join("page"), LATEST);
        return;
    }
    unsafe { ShellExecuteW(Some(window), None, &HSTRING::from(LATEST), None, None, SW_SHOWNORMAL) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared() {
        assert!(number("0.10.0") > number("0.9.12") && number("1.0.0") > number("0.99.99"));
        assert!(number(env!("CARGO_PKG_VERSION")).is_some());
        for bad in ["", "1", "1.2", "1.2.3.4", "1.2.3-beta", "1.-2.3", "0.0.0", "1.2.70000"] {
            assert_eq!(number(bad), None, "{bad}");
        }
        let page = "https://github.com/nopset/Notepad.rs/releases";
        assert_eq!(newest(&format!("{page}/tag/v0.2.0\r\n")), number("0.2.0"));
        assert_eq!((newest(page), newest("")), (None, None));
    }
}

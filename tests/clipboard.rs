//! The clipboard, which is the one of the user: everything in it is put back after the test.
//! It only runs when it is asked for: cargo test --test clipboard -- --ignored
#![cfg(windows)]

mod common;

use common::*;
use std::{
    cell::Cell,
    sync::Mutex,
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{DataExchange::*, Memory::*, Ole::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

/// There is only one clipboard.
static ALONE: Mutex<()> = Mutex::new(());

/// What was in the clipboard, in every format that is plain memory.
struct Before(Vec<(u32, Vec<u8>)>, HWND);

impl Before {
    /// None when it has something that cannot be put back.
    fn read() -> Option<Self> {
        // Windows makes these again from the ones in memory.
        let made = [CF_BITMAP, CF_PALETTE, CF_METAFILEPICT, CF_ENHMETAFILE].map(|format| u32::from(format.0));
        let mut all = Vec::new();
        unsafe {
            // Without a window, Windows may refuse to take the data back.
            let owner = owner();
            open(owner);
            let mut format = EnumClipboardFormats(0);
            let mut good = true;
            while format != 0 {
                if !made.contains(&format) {
                    let memory = GetClipboardData(format).map(|data| HGLOBAL(data.0));
                    let place = memory
                        .as_ref()
                        .map_or(std::ptr::null_mut(), |memory| GlobalLock(*memory));
                    match memory {
                        Ok(memory) if !place.is_null() => {
                            let bytes = std::slice::from_raw_parts(place.cast::<u8>(), GlobalSize(memory));
                            all.push((format, bytes.to_vec()));
                            let _ = GlobalUnlock(memory);
                        }
                        _ => good = false,
                    }
                }
                format = EnumClipboardFormats(format);
            }
            let _ = CloseClipboard();
            let drawn = !all
                .iter()
                .any(|(format, _)| [CF_DIB, CF_DIBV5].iter().any(|f| u32::from(f.0) == *format));
            let has = |format: CLIPBOARD_FORMAT| IsClipboardFormatAvailable(format.0.into()).is_ok();
            good &= !((has(CF_BITMAP) && drawn) || has(CF_METAFILEPICT) || has(CF_ENHMETAFILE));
            good.then_some(Self(all, owner))
        }
    }
}

impl Drop for Before {
    fn drop(&mut self) {
        unsafe {
            // A test that failed half way may still have it open. Failing again here would end
            // everything, with what the user had in it.
            let _ = CloseClipboard();
            let clock = Instant::now();
            while OpenClipboard(Some(self.1)).is_err() && clock.elapsed() < Duration::from_secs(20) {
                sleep(Duration::from_millis(20));
            }
            let _ = EmptyClipboard();
            let good = self.0.iter().filter(|(format, bytes)| put(*format, bytes)).count();
            if good < self.0.len() {
                eprintln!("the clipboard of the user could not be put back");
            }
            let _ = CloseClipboard();
        }
    }
}

fn owner() -> HWND {
    let (class, none) = (w!("STATIC"), WINDOW_EX_STYLE(0));
    let parent = Some(HWND_MESSAGE);
    unsafe { CreateWindowExW(none, class, None, WINDOW_STYLE(0), 0, 0, 0, 0, parent, None, None, None) }.unwrap()
}

fn open(owner: HWND) {
    wait_for("the clipboard", || unsafe { OpenClipboard(Some(owner)) }.ok());
}

/// Into the clipboard, which is open.
fn put(format: u32, bytes: &[u8]) -> bool {
    unsafe {
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else {
            return false;
        };
        let place = GlobalLock(memory);
        if place.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), place.cast(), bytes.len());
        let _ = GlobalUnlock(memory);
        SetClipboardData(format, Some(HANDLE(memory.0))).is_ok()
    }
}

/// As another program copies. The units are taken as they are, also without a zero at the end.
fn copy(owner: HWND, units: &[u16]) {
    let bytes: Vec<u8> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    open(owner);
    unsafe {
        EmptyClipboard().unwrap();
        // The history of Windows does not keep it.
        let hidden = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        assert!(put(hidden, &[0; 4]) && put(CF_UNICODETEXT.0.into(), &bytes));
        CloseClipboard().unwrap();
    }
}

#[test]
#[ignore = "uses the clipboard of the user, and puts back what was there"]
fn cuts_copies_and_pastes() {
    let _alone = ALONE.lock().unwrap_or_else(|error| error.into_inner());
    let folder = Folder::new("clipboard");
    let program = Program::start(&folder, &[]);
    program.text("ação 😀\rtwo");
    program.command(SELECT_ALL);
    let before = Before::read().expect("the clipboard has something that this test could not put back");
    program.command(COPY);
    program.key(VK_RIGHT);
    program.command(PASTE);
    // Cut the last word, chosen by a double click, and paste it twice in another tab.
    program.double_click(25, 85);
    program.command(CUT);
    program.command(NEW);
    program.command(PASTE);
    program.command(PASTE);
    let formats = before.0.clone();
    drop(before);
    // A second reading, to be sure that everything is back.
    let after = std::mem::ManuallyDrop::new(Before::read().unwrap());
    let same = formats
        .iter()
        .all(|(format, bytes)| after.0.iter().any(|(f, b)| f == format && b.starts_with(bytes)));
    assert!(same, "the clipboard is not as it was");
    program.close();
    // The word that was chosen had been joined to the text pasted after it.
    assert_eq!(folder.kept(), ["ação 😀\r\n 😀\r\ntwo", "twoaçãotwoação"]);
}

/// Texts that other programs leave there, and programs that do not let go of it.
#[test]
#[ignore = "uses the clipboard of the user, and puts back what was there"]
fn a_clipboard_that_does_not_help() {
    let _alone = ALONE.lock().unwrap_or_else(|error| error.into_inner());
    let folder = Folder::new("clipboard-bad");
    let file = folder.file("zeros.txt", b"a\0b\0\0c");
    let program = Program::start(&folder, &[&file]);
    let before = Before::read().expect("the clipboard has something that this test could not put back");
    let owner = owner();

    // Cutting loses nothing, neither when the text has zeros nor when the clipboard is not free.
    program.command(SELECT_ALL);
    open(owner);
    let clock = Instant::now();
    program.command(CUT);
    assert!(clock.elapsed() < Duration::from_secs(2));
    unsafe { CloseClipboard() }.unwrap();
    program.command(CUT);
    program.command(PASTE);
    program.command(SAVE);
    assert_eq!(std::fs::read(&file).unwrap(), b"a\0b\0\0c");

    let mut expected = Vec::new();
    let mut paste = |units: &[u16], text: &str| {
        program.command(NEW);
        copy(owner, units);
        program.command(PASTE);
        program.text(&format!("{}", expected.len()));
        expected.push(format!("{text}{}", expected.len()));
    };
    let wide = |text: &str| text.encode_utf16().collect::<Vec<_>>();
    paste(&wide("ends here\0not this"), "ends here");
    // Windows puts the zero that is missing over the last one.
    paste(&wide("no zero at the end"), "no zero at the en");
    paste(&wide("one\rtwo\nthree\r\n\0"), "one\r\ntwo\r\nthree\r\n");
    paste(&[0x61, 0xD83D, 0x62, 0xDE00, 0], "a\u{FFFD}b\u{FFFD}");
    paste(&[0], "");
    paste(&wide("\u{feff}mark\0"), "\u{feff}mark");
    // Nothing that is text.
    program.command(NEW);
    open(owner);
    unsafe {
        EmptyClipboard().unwrap();
        CloseClipboard().unwrap();
    }
    program.command(PASTE);
    program.text("nothing");
    expected.push("nothing".into());

    drop(before);
    program.close();
    let mut kept = folder.kept();
    kept.sort();
    expected.sort();
    assert_eq!(kept, expected);
}

thread_local! {
    static ASKED: Cell<Option<(HWND, u32)>> = const { Cell::new(None) };
}

/// A program that only gives its text when it is asked for, as large programs do, and that takes
/// its time. The window gets messages while it waits.
#[test]
#[ignore = "uses the clipboard of the user, and puts back what was there"]
fn a_text_that_comes_late() {
    unsafe extern "system" fn late(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // Nothing here may fail: it would end the test before the clipboard is as it was.
        if message == WM_RENDERFORMAT
            && let Some((program, times)) = ASKED.get()
        {
            ASKED.set(Some((program, times + 1)));
            unsafe {
                for message in [WM_TIMER, WM_SETTINGCHANGE, WM_KILLFOCUS, WM_SETFOCUS, WM_PAINT, WM_CHAR] {
                    for n in 0..6 {
                        SendMessageW(program, message, Some(WPARAM(n + 0x61)), Some(LPARAM(0)));
                    }
                }
                // Asking for the same again, before the first one has ended.
                SendMessageW(program, WM_COMMAND, Some(WPARAM(COPY)), Some(LPARAM(0)));
                let _ = PostMessageW(Some(program), WM_CHAR, WPARAM(0x21), LPARAM(0));
            }
            let text: Vec<u8> = "late text\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
            put(w.0 as u32, &text);
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(window, message, w, l) }
    }
    let _alone = ALONE.lock().unwrap_or_else(|error| error.into_inner());
    let folder = Folder::new("clipboard-late");
    let program = Program::start(&folder, &[]);
    program.text("> ");
    let before = Before::read().expect("the clipboard has something that this test could not put back");
    let owner = owner();
    unsafe {
        SetWindowLongPtrW(owner, GWLP_WNDPROC, late as *const () as isize);
        ASKED.set(Some((program.window, 0)));
        open(owner);
        EmptyClipboard().unwrap();
        // The answer to nothing is nothing, also when it is right.
        let _ = SetClipboardData(CF_UNICODETEXT.0.into(), None);
        CloseClipboard().unwrap();
    }
    program.command(PASTE);
    assert_eq!(ASKED.get().unwrap().1, 1);
    sleep(Duration::from_millis(100));
    program.check_picture("a late text");
    drop(before);
    program.close();
    assert_eq!(folder.kept(), ["> abcdeflate text!"]);
}

/// A text that is longer than most files.
#[test]
#[ignore = "uses the clipboard of the user, and puts back what was there"]
fn a_very_long_text() {
    let _alone = ALONE.lock().unwrap_or_else(|error| error.into_inner());
    let folder = Folder::new("clipboard-long");
    let program = Program::start(&folder, &[]);
    let before = Before::read().expect("the clipboard has something that this test could not put back");
    let line = "a line of a very long text, copied from another program\r\n";
    let count = 60 * 1024 * 1024 / line.len();
    let units: Vec<u16> = line.repeat(count).encode_utf16().chain([0]).collect();
    copy(owner(), &units);
    let clock = Instant::now();
    program.command(PASTE);
    let held = memory(&program);
    println!("pasted 60 MB in {:?}, {held:.0} MB of memory", clock.elapsed());
    assert!(held < 90.0, "{held:.0} MB for a text of 60 MB");
    program.check_picture("a long text");
    let clock = Instant::now();
    program.command(SELECT_ALL);
    program.command(CUT);
    println!("cut in {:?}, {:.0} MB of memory", clock.elapsed(), memory(&program));
    let clock = Instant::now();
    program.command(PASTE);
    println!(
        "pasted again in {:?}, {:.0} MB of memory",
        clock.elapsed(),
        memory(&program)
    );
    drop(before);
    let clock = Instant::now();
    program.close();
    println!("closed in {:?}", clock.elapsed());
    let kept = folder.kept();
    assert!(kept.len() == 1 && kept[0] == line.repeat(count));
}

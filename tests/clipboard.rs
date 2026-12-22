//! The clipboard, which is the one of the user: everything in it is put back after the test.
//! It only runs when it is asked for: cargo test --test clipboard -- --ignored
#![cfg(windows)]

mod common;

use common::*;
use windows::{
    Win32::{
        Foundation::*,
        System::{DataExchange::*, Memory::*, Ole::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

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
            let owner = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .ok()?;
            OpenClipboard(Some(owner)).ok()?;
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
            for _ in 0..100 {
                if OpenClipboard(Some(self.1)).is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let _ = EmptyClipboard();
            for (format, bytes) in &self.0 {
                let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(memory).cast(), bytes.len());
                let _ = GlobalUnlock(memory);
                SetClipboardData(*format, Some(HANDLE(memory.0))).unwrap();
            }
            let _ = CloseClipboard();
        }
    }
}

#[test]
#[ignore = "uses the clipboard of the user, and puts back what was there"]
fn cuts_copies_and_pastes() {
    let folder = Folder::new("clipboard");
    let program = Program::start(&folder, &[]);
    program.text("ação 😀\rtwo");
    program.command(SELECT_ALL);
    let before = Before::read().expect("the clipboard has something that this test could not put back");
    program.command(COPY);
    program.key(VK_RIGHT);
    program.command(PASTE);
    // Cut the last word, chosen by a double click, and paste it twice in another tab.
    for _ in 0..2 {
        program.mouse(WM_LBUTTONDOWN, 25, 85);
        program.mouse(WM_LBUTTONUP, 25, 85);
    }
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

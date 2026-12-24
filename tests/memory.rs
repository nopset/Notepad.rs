//! What the program does with memory: how much each thing takes, and that it comes back afterwards.
//! The limits are a little over what was measured.
//! cargo test --release --test memory -- --ignored --nocapture
#![cfg(windows)]

mod common;

use common::*;
use std::{thread::sleep, time::Duration};
use windows::Win32::{
    Foundation::*,
    System::ProcessStatus::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const MB: usize = 1 << 20;

/// In MB, for a window with little text.
const SMALL: f64 = 9.0;
/// For a text of 100 MB, which takes 14% more than its size.
const LARGE: f64 = 130.0;

/// What only this program uses, the most that it was, and all that it has at hand, in MB.
fn memory(program: &Program) -> [f64; 3] {
    let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&memory) as u32;
    unsafe { GetProcessMemoryInfo(program.process, (&raw mut memory).cast(), size).unwrap() };
    [memory.PrivateUsage, memory.PeakPagefileUsage, memory.WorkingSetSize].map(|bytes| bytes as f64 / MB as f64)
}

/// Fails when the program has more than `limit`, or had more than `most` at any time before.
fn check(what: &str, program: &Program, limit: f64, most: f64) {
    let [now, peak, working] = memory(program);
    println!("{what}: {now:.1} MB, peak {peak:.1}, {working:.1} with what programs share");
    assert!(now <= limit && peak <= most, "{what}: {now:.1} MB, peak {peak:.1}");
}

fn moment(milliseconds: u64) {
    sleep(Duration::from_millis(milliseconds));
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn empty_window() {
    let folder = Folder::new("memory-empty");
    let program = Program::start(&folder, &[]);
    moment(1500);
    check("empty", &program, SMALL, SMALL);
    for (width, height) in [(400, 300), (1300, 900), (2560, 1400)] {
        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
        unsafe { SetWindowPos(program.window, None, 0, 0, width, height, flags).unwrap() };
        moment(300);
        check(&format!("{width}x{height}"), &program, SMALL, SMALL);
    }
    let _ = unsafe { ShowWindow(program.window, SW_MINIMIZE) };
    moment(300);
    check("minimized", &program, SMALL, SMALL);
    program.close();
}

fn lines(size: usize) -> Vec<u8> {
    let line = "The quick brown fox jumps over the lazy dog; 0123456789 text = value;\r\n";
    line.repeat(size / line.len()).into_bytes()
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn large_file() {
    let folder = Folder::new("memory-large");
    let file = folder.file("large.txt", &lines(100 * MB));
    let program = Program::start(&folder, &[&file]);
    moment(500);
    check("100 MB", &program, LARGE, LARGE);
    for _ in 0..1500 {
        program.key(VK_NEXT);
    }
    check("100 MB, 1500 pages later", &program, LARGE, LARGE);
    program.text("a");
    program.command(SAVE);
    check("100 MB, saved", &program, LARGE, LARGE);
    moment(500);
    program.command(CLOSE_TAB);
    moment(1500);
    check("100 MB, closed", &program, SMALL, LARGE);
    program.close();
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn long_line() {
    let folder = Folder::new("memory-line");
    let file = folder.file("line.txt", "word ".repeat(10 * MB).as_bytes());
    let program = Program::start(&folder, &[&file]);
    moment(500);
    check("line of 50 MB", &program, LARGE * 0.55, LARGE * 0.55);
    for _ in 0..1500 {
        program.key(VK_NEXT);
    }
    check("line of 50 MB, 1500 pages later", &program, LARGE * 0.55, LARGE * 0.55);
    program.close();
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn undoing() {
    let folder = Folder::new("memory-undo");
    let file = folder.file("undo.txt", &lines(100 * MB));
    let program = Program::start(&folder, &[&file]);
    moment(500);
    check("undo, start", &program, LARGE, LARGE);
    program.command(SELECT_ALL);
    program.text("a");
    check("undo, all deleted", &program, LARGE, LARGE);
    program.command(UNDO);
    check("undo, back", &program, LARGE, LARGE);
    program.command(REPLACE);
    let [_, find, with] = program.panel();
    for n in 0..4 {
        program.fill(find, ["fox", "cat"][n % 2]);
        program.fill(with, ["cat", "fox"][n % 2]);
        program.press(445, 57);
        moment(1500);
        // The history has a limit, and the new text comes before the oldest one goes.
        check(
            &format!("undo, replaced {} times", n + 1),
            &program,
            LARGE * 3.0,
            LARGE * 4.0,
        );
    }
    program.close();
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn unsaved_and_closed() {
    let folder = Folder::new("memory-closed");
    let file = folder.file("closed.txt", &lines(100 * MB));
    let program = Program::start(&folder, &[&file]);
    program.text("a");
    moment(500);
    check("unsaved", &program, LARGE, LARGE);
    program.close_unsaved(IDNO);
    // A long text goes to the disk after some seconds, and only then out of memory.
    for _ in 0..40 {
        if memory(&program)[0] > SMALL {
            moment(500);
        }
    }
    check("unsaved, closed and kept", &program, SMALL, LARGE);
    program.command(REOPEN);
    moment(500);
    check("unsaved, open again", &program, LARGE, LARGE);
    program.close();
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn other_encodings() {
    let folder = Folder::new("memory-encodings");
    let mut ansi = lines(100 * MB);
    ansi[10] = 0xE7;
    let wide: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(lines(50 * MB).into_iter().flat_map(|b| [b, 0]))
        .collect();
    for (name, bytes, limit) in [("ansi", ansi, LARGE), ("utf-16", wide, LARGE * 0.55)] {
        let file = folder.file(&format!("{name}.txt"), &bytes);
        drop(bytes);
        let program = Program::start(&folder, &[&file]);
        moment(500);
        check(&format!("{name}, 100 MB"), &program, limit, limit);
        program.text("a");
        program.command(SAVE);
        moment(500);
        check(&format!("{name}, saved"), &program, limit, limit);
        program.close();
    }
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn searching() {
    let folder = Folder::new("memory-search");
    let file = folder.file("search.txt", &lines(100 * MB));
    let program = Program::start(&folder, &[&file]);
    moment(300);
    program.command(REPLACE);
    let [_, find, _] = program.panel();
    program.fill(find, "dog");
    moment(700);
    check("search", &program, LARGE, LARGE);
    program.press(358, 21);
    program.fill(find, "zebra\\n");
    moment(1500);
    check("search over lines", &program, LARGE, LARGE);
    program.command(WORD_WRAP);
    program.close();
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn dialogs() {
    let folder = Folder::new("memory-dialog");
    let program = Program::start(&folder, &[]);
    moment(500);
    check("before the dialog", &program, SMALL, SMALL);
    for n in 0..2 {
        program.post(WM_COMMAND, OPEN, 0);
        let dialog = wait_for("the dialog", || window_like(&program, windows::core::w!("#32770")));
        moment(1500);
        if n == 0 {
            check("dialog open", &program, 50.0, 50.0);
        }
        unsafe { PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
        wait_for("the end of the dialog", || {
            (!unsafe { IsWindow(Some(dialog)) }.as_bool()).then_some(())
        });
        moment(1500);
        // The rest are libraries of Windows, which stay.
        check("dialog closed", &program, 25.0, 50.0);
    }
    program.close();
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn many_tabs() {
    let folder = Folder::new("memory-tabs");
    let program = Program::start(&folder, &[]);
    moment(500);
    check("one tab", &program, SMALL, SMALL);
    for _ in 0..500 {
        program.command(NEW);
        program.text("a note\r");
    }
    check("500 tabs", &program, SMALL, SMALL);
    for _ in 0..500 {
        program.close_unsaved(IDNO);
    }
    moment(1500);
    check("500 tabs closed", &program, SMALL, SMALL);
    program.close();
}

#[test]
#[ignore = "takes some gigabytes of memory"]
fn all_sizes_of_letters() {
    let folder = Folder::new("memory-zoom");
    let file = folder.file("letters.txt", "abc ação 日本語 😀 العربية\r\n".repeat(400).as_bytes());
    let program = Program::start(&folder, &[&file]);
    moment(500);
    check("zoom, start", &program, SMALL, SMALL);
    for round in 0..3 {
        for _ in 0..40 {
            program.command(ZOOM_IN);
        }
        for _ in 0..45 {
            program.command(ZOOM_OUT);
        }
        check(&format!("zoom, round {round}"), &program, SMALL, SMALL);
    }
    program.close();
}

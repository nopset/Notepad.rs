//! Drawing, sessions and searches in the real window. See `common`.
#![cfg(windows)]

mod common;

use common::*;
use std::{
    fs,
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{ProcessStatus::*, Threading::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[test]
fn unsaved_text_comes_back_without_questions() {
    let folder = Folder::new("back");
    let program = Program::start(&folder, &[]);
    program.text("ação 😀\rsecond");
    program.command(NEW);
    program.text("other");
    program.close();
    assert_eq!(folder.kept(), ["ação 😀\r\nsecond", "other"]);

    // Opening and closing without looking at every tab keeps them all.
    Program::start(&folder, &[]).close();
    assert_eq!(folder.kept(), ["ação 😀\r\nsecond", "other"]);

    let program = Program::start(&folder, &[]);
    program.text("!");
    program.command(CLOSE_TAB);
    program.close();
    assert_eq!(folder.kept(), ["ação 😀\r\nsecond", "other!"]);
    let program = Program::start(&folder, &[]);
    program.command(REOPEN);
    program.text("?");
    program.close();
    assert_eq!(folder.kept(), ["ação 😀\r\nsecond", "other!?"]);
}

#[test]
fn text_is_kept_while_the_program_runs() {
    let folder = Folder::new("crash");
    let program = Program::start(&folder, &[]);
    program.text("not lost");
    sleep(Duration::from_millis(1800));
    drop(program); // ends the process at once
    assert_eq!(folder.kept(), ["not lost"]);
}

#[test]
fn files_keep_their_encoding_and_line_endings() {
    let folder = Folder::new("files");
    let ansi = folder.file("ansi.txt", b"a\xE7\xE3o\n");
    let wide = folder.file("wide.txt", b"\xFF\xFEh\0\r\0\n\0");
    let program = Program::start(&folder, &[&ansi, &wide]);
    program.text("x\r");
    program.command(SAVE);
    program.command(NEXT_TAB);
    program.text("\u{e9}\r");
    program.command(SAVE);
    program.close();
    assert_eq!(fs::read(wide).unwrap(), b"\xFF\xFEx\0\r\0\n\0h\0\r\0\n\0");
    assert_eq!(fs::read(ansi).unwrap(), b"\xE9\na\xE7\xE3o\n");
    assert!(folder.kept().is_empty());
}

#[test]
fn a_second_start_uses_the_open_window() {
    let folder = Folder::new("second");
    let file = folder.file("note.txt", b"from the file");
    let program = Program::start(&folder, &[]);
    let (second, _) = launch(&folder, &[&file]);
    assert_eq!(unsafe { WaitForSingleObject(second, 10_000) }, WAIT_OBJECT_0);
    program.text("> ");
    program.command(SAVE);
    program.close();
    assert_eq!(fs::read(file).unwrap(), b"> from the file");
}

#[test]
fn mouse_selects_words_and_lines() {
    let folder = Folder::new("mouse");
    let program = Program::start(&folder, &[]);
    program.text("one two three\rfour five\rsix");
    let click = |x, y| {
        program.mouse(WM_LBUTTONDOWN, x, y);
        program.mouse(WM_LBUTTONUP, x, y);
    };
    // The second word, by a double click.
    click(65, 60);
    click(65, 60);
    program.text("2");
    program.check_picture("double click");
    // From the second line to the end of the page.
    program.mouse(WM_LBUTTONDOWN, 21, 84);
    program.mouse(WM_MOUSEMOVE, 400, 400);
    program.check_picture("dragging");
    program.save_picture("selection");
    program.mouse(WM_LBUTTONUP, 400, 400);
    program.key(VK_BACK);
    program.close();
    assert_eq!(folder.kept(), ["one 2 three\r\n"]);
}

#[test]
fn finds_and_replaces() {
    const ALL: (i32, i32) = (445, 57);
    const ONE: (i32, i32) = (390, 57);
    const REGEX: (i32, i32) = (358, 21);
    let folder = Folder::new("find");
    let program = Program::start(&folder, &[]);
    program.text("ação um\rAÇÃO dois\ração");
    program.key(VK_PRIOR);
    program.key(VK_HOME);
    program.command(REPLACE);
    let [_, find, with] = program.panel();
    program.fill(find, "ação");
    program.save_picture("find");
    program.fill(with, "x");
    program.press(ONE.0, ONE.1);
    // The second one is selected now, and typing goes over it.
    program.text("y");
    program.check_picture("replacing");
    program.press(ALL.0, ALL.1);
    program.fill(find, r"(\w+) (\w+)$");
    program.fill(with, "$2_$1");
    program.press(REGEX.0, REGEX.1);
    program.save_picture("regex");
    program.press(ALL.0, ALL.1);
    program.fill(find, "(");
    program.press(ALL.0, ALL.1);
    program.save_picture("not-valid");
    program.send_to(find, WM_KEYDOWN, VK_ESCAPE.0.into(), 0);
    program.check_picture("closed");
    program.close();
    assert_eq!(folder.kept(), ["um_x\r\ndois_y\r\nx"]);
}

#[test]
fn a_match_is_not_behind_the_panel() {
    let folder = Folder::new("behind");
    let file = folder.file("wide.txt", format!("{}needle\r\nlast", " ".repeat(90)).as_bytes());
    let program = Program::start(&folder, &[&file]);
    let first = program.picture();
    program.command(FIND);
    program.fill(program.panel()[1], "needle");
    program.save_picture("behind");
    program.check_picture("behind");
    // Closing the panel puts the text back where it was.
    program.send_to(program.panel()[1], WM_KEYDOWN, VK_ESCAPE.0.into(), 0);
    program.key(VK_LEFT);
    program.check_picture("back");
    let rows = |picture: &[u32]| picture[900 * 75..900 * 100].to_vec();
    let last = program.picture();
    let same = rows(&first).iter().zip(rows(&last)).filter(|(a, b)| **a == *b).count();
    assert!(same > 900 * 24, "the text moved: {same}");
    program.close();
}

#[test]
fn zoom_and_word_wrap_are_kept() {
    let folder = Folder::new("zoom");
    let program = Program::start(&folder, &[]);
    program.text(&"a long line ".repeat(30));
    program.command(ZOOM_IN);
    program.command(ZOOM_IN);
    program.command(WORD_WRAP);
    program.check_picture("zoom");
    program.save_picture("zoom");
    program.close();
    let session = fs::read_to_string(folder.0.join("data/session.json")).unwrap();
    assert!(session.contains(r#""zoom":120,"no_wrap":true"#), "{session}");
    let program = Program::start(&folder, &[]);
    program.command(ZOOM_OUT);
    program.close();
    let session = fs::read_to_string(folder.0.join("data/session.json")).unwrap();
    assert!(session.contains(r#""zoom":110,"no_wrap":true"#), "{session}");
}

/// The same random steps for each seed.
fn check_random_steps(first_seed: u32) {
    let folder = Folder::new(&format!("parts-{first_seed}"));
    let mut text = String::new();
    for n in 0..300 {
        let words = "ação e reação, the quick brown fox 😀 ".repeat(n % 7);
        text += &format!("{n}\t{words}\r\n");
    }
    text += &"x".repeat(10_000);
    let file = folder.file("long.txt", text.as_bytes());
    let program = Program::start(&folder, &[&file]);
    program.save_picture("text");
    if first_seed.is_multiple_of(2) {
        program.command(REPLACE);
        program.fill(program.panel()[1], "FOX");
    }
    let mut seed = first_seed;
    let mut random = |below: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) % below
    };
    let keys = [
        VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_PRIOR, VK_NEXT, VK_HOME, VK_END, VK_BACK, VK_DELETE, VK_DOWN, VK_DOWN,
    ];
    let mut done = Vec::new();
    for step in 0..100 {
        let (x, y) = (random(860) as i32, 50 + random(520) as i32);
        let action = random(15);
        match action {
            0..=3 => program.key(keys[random(keys.len() as u32) as usize]),
            4 => program.text("w"),
            5 => program.text("\r"),
            6 => program.text("a longer piece of text that may wrap the line "),
            7 => {
                let delta = [120i32, -120, -360, 40][random(4) as usize];
                program.send(WM_MOUSEWHEEL, (delta << 16) as u32 as usize, 0);
            }
            8 => program.command(if random(3) == 0 { REDO } else { UNDO }),
            9 => {
                program.mouse(WM_LBUTTONDOWN, x, y);
                program.mouse(WM_MOUSEMOVE, random(860) as i32, 50 + random(520) as i32);
                program.mouse(WM_LBUTTONUP, x, y);
            }
            10 => {
                program.mouse(WM_LBUTTONDOWN, x, y);
                program.mouse(WM_LBUTTONUP, x, y);
            }
            12 => program.command([FIND_NEXT, FIND_PREVIOUS, FIND][random(3) as usize]),
            13 => program.command([ZOOM_IN, ZOOM_OUT, WORD_WRAP][random(3) as usize]),
            14 => {
                let delta = [120i32, 360, -120][random(3) as usize];
                program.send(WM_MOUSEHWHEEL, (delta << 16) as u32 as usize, 0);
            }
            _ if step % 5 == 0 => program.command(SELECT_ALL),
            // Several changes before anything is drawn.
            _ => {
                program.key(VK_DOWN);
                program.send(WM_MOUSEWHEEL, (-120i32 << 16) as u32 as usize, 0);
                program.text("z");
            }
        }
        done.push(action);
        let last = &done[done.len().saturating_sub(4)..];
        program.check_picture(&format!("step {step}, after {last:?}"));
        // Typing over everything would leave nothing to test.
        if step % 5 == 0 && action == 11 {
            program.key(VK_LEFT);
        }
    }
    program.save_picture("after");
}

#[test]
fn drawing_in_parts_1() {
    check_random_steps(1);
}

#[test]
fn drawing_in_parts_2() {
    check_random_steps(22);
}

#[test]
fn drawing_in_parts_3() {
    check_random_steps(333);
}

#[test]
fn drawing_in_parts_4() {
    check_random_steps(4444);
}

/// cargo test --release --test window -- --ignored --nocapture
#[test]
#[ignore = "measures, and needs a quiet computer"]
fn speed() {
    let folder = Folder::new("speed");
    let line = "The quick brown fox jumps over the lazy dog; 0123456789 text = value;\r\n";
    let big = folder.file("big.txt", line.repeat(100 * 1024 * 1024 / line.len()).as_bytes());
    let median = |mut all: Vec<Duration>| {
        all.sort();
        all[all.len() / 2].as_secs_f64() * 1e3
    };
    let start = |files: &[&Path]| {
        median(
            (0..7)
                .map(|_| {
                    let program = Program::start(&folder, files);
                    let time = program.started;
                    program.command(CLOSE_TAB);
                    program.close();
                    time
                })
                .collect(),
        )
    };
    println!("start: {:.1} ms", start(&[]));
    println!("start with 100 MB: {:.1} ms", start(&[&big]));
    for (name, files) in [("empty", vec![]), ("100 MB", vec![big.as_path()])] {
        let program = Program::start(&folder, &files);
        let time = |action: &dyn Fn()| {
            median(
                (0..200)
                    .map(|_| {
                        let clock = Instant::now();
                        action();
                        unsafe {
                            let _ = UpdateWindow(program.window);
                        }
                        program.send(WM_NULL, 0, 0);
                        clock.elapsed()
                    })
                    .collect(),
            )
        };
        println!("{name}: type {:.2} ms", time(&|| program.text("x")));
        println!(
            "{name}: scroll {:.2} ms",
            time(&|| {
                program.send(WM_MOUSEWHEEL, (-120i32 << 16) as u32 as usize, 0);
            })
        );
        program.command(FIND);
        let [_, find, _] = program.panel();
        // Each letter searches the whole text, as nothing is found.
        program.fill(find, "zzzz");
        println!(
            "{name}: type in the search {:.2} ms",
            time(&|| program.send_to(find, WM_CHAR, 'z' as usize, 0))
        );
        program.fill(find, "FOX");
        println!("{name}: next match {:.2} ms", time(&|| program.command(FIND_NEXT)));
        program.send_to(find, WM_KEYDOWN, VK_ESCAPE.0.into(), 0);
        let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
        let size = size_of_val(&memory) as u32;
        unsafe { GetProcessMemoryInfo(program.process, (&raw mut memory).cast(), size).unwrap() };
        println!("{name}: {:.1} MB", memory.PrivateUsage as f64 / 1048576.0);
        program.command(CLOSE_TAB);
        program.close();
    }
}

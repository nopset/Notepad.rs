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
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{ProcessStatus::*, Threading::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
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
    program.close_unsaved(IDNO);
    program.close();
    assert_eq!(folder.kept(), ["ação 😀\r\nsecond", "other!"]);
    let program = Program::start(&folder, &[]);
    program.command(REOPEN);
    program.text("?");
    program.close();
    assert_eq!(folder.kept(), ["ação 😀\r\nsecond", "other!?"]);
}

#[test]
fn closing_a_tab_asks_to_save() {
    let folder = Folder::new("ask");
    let file = folder.file("file.txt", b"old");
    let program = Program::start(&folder, &[&file]);
    let is_open = |name: &str| title(&program).starts_with(name);
    program.text("new ");
    let question = program.close_unsaved(IDCANCEL);
    assert_eq!(question, "Do you want to save changes to file.txt?");
    assert!(is_open("file.txt"));
    // What was undone is as it was saved. The question is about the rest.
    program.command(UNDO);
    program.command(CLOSE_TAB);
    assert!(is_open("Untitled"));
    program.command(REOPEN);
    program.text("new ");
    program.close_unsaved(IDNO);
    assert_eq!(fs::read(&file).unwrap(), b"old");
    // It can still be opened again, with its text.
    program.command(REOPEN);
    program.text("and ");
    program.close_unsaved(IDYES);
    assert!(is_open("Untitled"));
    assert_eq!(fs::read(&file).unwrap(), b"new and old");

    // Another program changed it, and its text stays: so does the tab.
    program.command(REOPEN);
    program.text("mine ");
    fs::write(&file, "theirs").unwrap();
    program.post(WM_COMMAND, CLOSE_TAB, 0);
    answer(&program, IDYES);
    assert!(answer(&program, IDNO).contains("changed by another program"));
    program.send(WM_NULL, 0, 0);
    assert!(is_open("file.txt"));
    assert_eq!(fs::read(&file).unwrap(), b"theirs");
    program.close();
}

#[test]
fn closing_a_note_asks_for_its_name() {
    let folder = Folder::new("ask-name");
    let file = folder.0.join("named.txt");
    let program = Program::start(&folder, &[]);
    program.text("a note");
    let save = |button: MESSAGEBOX_RESULT| {
        program.post(WM_COMMAND, CLOSE_TAB, 0);
        assert!(answer(&program, IDYES).contains("Untitled"));
        let field = || window_like(&program, w!("#32770")).and_then(name_field);
        let field = wait_for("the dialog to save", field);
        let name = HSTRING::from(file.as_os_str());
        unsafe {
            SendMessageW(field, WM_SETTEXT, None, Some(LPARAM(name.as_ptr() as isize)));
            let dialog = window_like(&program, w!("#32770")).unwrap();
            PostMessageW(Some(dialog), WM_COMMAND, WPARAM(button.0 as usize), LPARAM(0)).unwrap();
        }
        wait_for("the end of the dialog", || {
            window_like(&program, w!("#32770")).is_none().then_some(())
        });
        program.send(WM_NULL, 0, 0);
    };
    save(IDCANCEL);
    program.text("!");
    assert!(!file.exists());
    save(IDOK);
    wait_for("the file", || (fs::read(&file).ok()? == b"a note!").then_some(()));
    program.close();
    assert!(folder.kept().is_empty());
}

#[test]
fn closing_a_tab_with_nothing_to_lose_does_not_ask() {
    let folder = Folder::new("ask-nothing");
    let file = folder.file("file.txt", b"text");
    let new = folder.0.join("new.txt");
    // A name without a file yet, and nothing was written.
    let program = Program::start(&folder, &[&file, &new]);
    assert!(title(&program).starts_with("new.txt"));
    program.command(CLOSE_TAB);
    assert!(title(&program).starts_with("file.txt"));
    program.text("saved ");
    program.command(SAVE);
    program.command(CLOSE_TAB);
    // A note that was emptied.
    program.text("a");
    program.key(VK_BACK);
    program.command(CLOSE_TAB);
    program.command(CLOSE_TAB);
    // All the text of a file is something to lose.
    program.command(REOPEN);
    program.command(SELECT_ALL);
    program.key(VK_DELETE);
    program.close_unsaved(IDNO);
    program.close();
    assert_eq!(fs::read(&file).unwrap(), b"saved text");
    assert!(!new.exists());
}

/// The tab that the question is about is in view meanwhile, also when it was not read yet.
#[test]
fn closing_another_tab_shows_it_while_asking() {
    let folder = Folder::new("ask-other");
    let files = ["a", "b", "c"].map(|name| folder.file(name, name.as_bytes()));
    let program = Program::start(&folder, &[&files[0], &files[1], &files[2]]);
    for _ in &files {
        program.text("1");
        program.command(NEXT_TAB);
    }
    program.close();

    let program = Program::start(&folder, &[]);
    let shows = |name: &str| wait_for(name, || title(&program).starts_with(name).then_some(()));
    shows("c - ");
    // The first two of three tabs, which are 170 pixels wide from 48 on.
    let at = |x: isize| 25 << 16 | x;
    program.post(WM_MBUTTONUP, 0, at(100));
    shows("a - ");
    assert!(answer(&program, IDYES).contains("changes to a?"));
    shows("c - ");
    assert_eq!(fs::read(&files[0]).unwrap(), b"1a");
    program.check_picture("after the question");
    // Now with the cross, which is at the end of the tab.
    for button in [IDCANCEL, IDNO] {
        program.command(NEXT_TAB);
        while !title(&program).starts_with("c - ") {
            program.command(NEXT_TAB);
        }
        program.post(WM_LBUTTONDOWN, 0, at(48 + 170 - 17));
        program.post(WM_LBUTTONUP, 0, at(48 + 170 - 17));
        shows("b - ");
        answer(&program, button);
        program.send(WM_NULL, 0, 0);
        shows(if button == IDCANCEL { "b - " } else { "c - " });
        program.check_picture("after the question with the cross");
    }
    // A file that comes during the question stays in front.
    program.post(WM_COMMAND, CLOSE_TAB, 0);
    wait_for("the question", || window_like(&program, w!("#32770")));
    give(&folder, &[&files[0]]);
    shows("a - ");
    assert!(answer(&program, IDYES).contains("changes to c?"));
    wait_for("the file", || (fs::read(&files[2]).unwrap() == b"1c").then_some(()));
    program.send(WM_NULL, 0, 0);
    shows("a - ");
    program.close();
    assert_eq!(fs::read(&files[1]).unwrap(), b"b");
    // The one that was not saved can still be opened again.
    assert_eq!(folder.kept(), ["1b"]);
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
    // The second word.
    program.double_click(65, 60);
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

/// Marks that go one over the other leave their row, also far away.
#[test]
fn letters_taller_than_their_rows() {
    let folder = Folder::new("tall");
    let program = Program::start(&folder, &[]);
    let (up, down) = ("\u{30d}".repeat(30), "\u{316}".repeat(30));
    let tall = format!("plain E{up} and E{down} ཀྐྐྐྐྐྐ");
    for (n, text) in ["1", "2", "3", "4", "5", "6", &tall, "8", "9", "10", "11", "12", "13"]
        .iter()
        .enumerate()
    {
        program.text(&format!("{text}\r"));
        program.check_picture(&format!("line {}", n + 1));
    }
    program.save_picture("tall");
    for step in 0..12 {
        program.key(VK_UP);
        program.text("x");
        program.check_picture(&format!("a letter {step} lines above"));
    }
    // In a line of many rows, the ink stays inside of the line.
    program.text(&format!("{} {tall} {}", "word ".repeat(150), "word ".repeat(150)));
    program.check_picture("a long line");
    for step in 0..6 {
        program.send(WM_MOUSEWHEEL, ((-120i32) << 16) as u32 as usize, 0);
        program.check_picture(&format!("scrolling {step}"));
    }
    program.close();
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

/// Top and bottom of the thumb of the scrollbar.
fn thumb(program: &Program) -> Option<(i32, i32)> {
    let ((width, height), picture) = (program.size(), program.picture());
    let is_thumb = |y: &i32| picture[(y * width + width - 6) as usize] == 0x3A3A3A;
    let mut rows = (45..height).filter(is_thumb);
    let first = rows.next()?;
    Some((first, rows.next_back().unwrap_or(first)))
}

/// Programs write files that are a single line. With and without word wrap.
#[test]
fn the_scrollbar_goes_through_a_long_line() {
    let folder = Folder::new("scrollbar");
    let program = Program::start(&folder, &[]);
    program.text("a short note");
    assert_eq!(thumb(&program), None);
    program.command(FIND);
    assert_eq!(thumb(&program), None);
    program.send_to(program.panel()[1], WM_KEYDOWN, VK_ESCAPE.0.into(), 0);
    let numbers: String = (0..60_000).map(|n| format!("{n:05} ")).collect();
    for (name, text) in [
        ("line", numbers.clone()),
        ("lines", numbers.replace("0 ", "0\n")),
        ("mixed", format!("{}{numbers}", "\n".repeat(20))),
    ] {
        for wrap in [true, false] {
            let file = folder.file(&format!("{name} {wrap}.txt"), text.as_bytes());
            give(&folder, &[&file]);
            wait_for("the file", || {
                title(&program).starts_with(&format!("{name} {wrap}")).then_some(())
            });
            let (width, height) = program.size();
            let (top, bottom) = thumb(&program).expect("a scrollbar");
            assert!(top < 48 && bottom < 200, "{name} {wrap}: {top} to {bottom}");
            let mut places = Vec::new();
            for (n, part) in [0.5, 0.25, 0.75].into_iter().enumerate() {
                // A press beside the thumb brings it there.
                let y = 44 + ((height - 48) as f64 * part) as i32;
                program.mouse(WM_LBUTTONDOWN, width - 5, y);
                program.mouse(WM_LBUTTONUP, width - 5, y);
                program.mouse(WM_MOUSEMOVE, 300, 300);
                let (top, bottom) = thumb(&program).expect("a scrollbar");
                assert!(
                    ((top + bottom) / 2 - y).abs() < 12,
                    "{name} {wrap}: {top} to {bottom}, not {y}"
                );
                places.push(f64::from(top - 44) / f64::from(height - 48 - (bottom + 1 - top)));
                program.click(24, 70);
                program.text(&format!("<{n}>"));
            }
            program.mouse(WM_LBUTTONDOWN, width - 5, height - 3);
            program.mouse(WM_LBUTTONUP, width - 5, height - 3);
            program.mouse(WM_MOUSEMOVE, 300, 300);
            program.click(width - 40, height - 40);
            program.text("<3>");
            let (_, bottom) = thumb(&program).expect("a scrollbar");
            assert!(bottom > height - 8, "{name} {wrap}: {bottom} of {height}");
            program.check_picture(name);
            program.command(SAVE);
            let saved = fs::read_to_string(&file).unwrap();
            // The row at the top of the page, and where its text is in the long line.
            let rows = saved.len() as f64 / if wrap { 104.0 } else { 4096.0 };
            let before = if name == "mixed" { 20.0 } else { 0.0 };
            for (n, place) in places.into_iter().enumerate() {
                let at = saved.find(&format!("<{n}>")).unwrap() as f64 / saved.len() as f64;
                let row = place * (before + rows - 22.0);
                let wanted = if name == "lines" { place } else { (row - before) / rows };
                assert!((at - wanted).abs() < 0.05, "{name} {wrap}: {at:.3} and not {wanted:.3}");
            }
            // Without word wrap, a part of a long line goes on past the side of the window.
            let after = saved.len() - saved.find("<3>").unwrap();
            let most = if wrap && name != "lines" { 4 } else { 4096 };
            assert!(after <= most, "{name} {wrap}: {after} after the last one");
            program.command(WORD_WRAP);
        }
    }
    program.close();
}

/// Goes down through texts whose rows are hard to guess, and back with the keyboard.
#[test]
fn the_scrollbar_follows_the_text() {
    let folder = Folder::new("follow");
    let program = Program::start(&folder, &[]);
    let long = format!("{}\n", "some words of a paragraph ".repeat(20));
    let addresses = format!("{}\n", format!("{} ", "x".repeat(60)).repeat(9));
    for (name, text) in [
        ("long first", format!("{}{}", long.repeat(30), "short\n".repeat(30))),
        ("short first", format!("{}{}", "short\n".repeat(30), long.repeat(30))),
        ("little rows", addresses.repeat(9)),
        ("one row more", "short\n".repeat(23)),
        ("Arabic", "\u{627}\u{644}\u{646}\u{635} ".repeat(900)),
    ] {
        let file = folder.file(&format!("{name}.txt"), text.as_bytes());
        give(&folder, &[&file]);
        wait_for("the file", || title(&program).starts_with(name).then_some(()));
        let height = program.size().1;
        let first = thumb(&program).expect(name);
        assert!(first.0 <= 45, "{name}: {first:?} at the start");
        let (mut before, mut steps) = (first, 0);
        loop {
            program.send(WM_MOUSEWHEEL, (-40i32 << 16) as u32 as usize, 0);
            let now = thumb(&program).expect(name);
            if now == before && now.1 >= height - 6 {
                break;
            }
            assert!(now.0 >= before.0 - 1, "{name}: from {before:?} to {now:?}");
            (before, steps) = (now, steps + 1);
            assert!(steps < 900, "{name}: it stays at {now:?} of {height}");
        }
        // What the keyboard reaches is the same end.
        let picture = program.picture();
        program.command(SELECT_ALL);
        program.key(VK_RIGHT);
        let last = thumb(&program).expect(name);
        assert_eq!(last, before, "{name}");
        program.key(VK_LEFT);
        program.check_picture(name);
        program.command(SELECT_ALL);
        program.key(VK_LEFT);
        assert_eq!(thumb(&program), Some(first), "{name}");
        drop(picture);
    }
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
    let program = Program::start(&folder, &[&folder.long_file()]);
    program.save_picture("text");
    program.random_steps(first_seed, 100);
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
        program.close_unsaved(IDNO);
        program.close();
    }
}

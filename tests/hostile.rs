//! Tries to break the program: senseless input, bad files, damaged sessions, sudden ends and sizes
//! that nobody uses.
#![cfg(windows)]

mod common;

use common::*;
use std::{
    fs,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{DataExchange::COPYDATASTRUCT, StationsAndDesktops::*, Threading::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

/// NOTEPAD_RS_SEED tries other steps. `memory` is a limit in MB.
fn senseless_input(seed: u32, memory: Option<usize>) {
    let more = std::env::var("NOTEPAD_RS_SEED").map_or(0, |more| more.parse().unwrap());
    let seed = seed + more * 7;
    let folder = Folder::new(&format!("senseless-{seed}"));
    let mut mixed = String::new();
    for n in 0..400 {
        mixed += [
            "\r",
            "\n",
            "\r\n",
            "\n\r",
            "\0",
            "é\u{301}\u{302}",
            "عربي שלום",
            "👨‍👩‍👧‍👦",
            "\t\t",
            "\u{2028}",
        ][n % 10];
        mixed += &"word ".repeat(n % 40);
    }
    let files = [
        folder.file("mixed.txt", mixed.as_bytes()),
        folder.file("empty.txt", b""),
        folder.file("bytes.txt", &(0..=255u8).cycle().take(9000).collect::<Vec<_>>()),
        // More than there is memory for, when there is a limit.
        folder.file(
            "words.txt",
            &b"word a word\r\n".repeat(if memory.is_some() { 900_000 } else { 9 }),
        ),
    ];
    let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    let program = match memory {
        Some(megabytes) => Program::start_with_memory(&folder, &files, megabytes),
        None => Program::start(&folder, &files),
    };
    answer_questions(&program);
    let mut random = Random(seed);
    let mut last = Vec::new();
    let long = "a long line that wraps ".repeat(20);
    let tall = "Z\u{30d}\u{30e}\u{304}\u{305}\u{33f}\u{311}\u{316}\u{317}\u{318}\u{319} ཧཱུྃ ஸ்ரீ ";
    let texts = ["\r\r\r", "ab", "é\r", "\t", "x y z ", &long, tall, "שלום a עולם", "\r"];
    // No dialogs, no clipboard, and nothing that registers the program.
    let commands = [
        100, 104, 105, 106, 107, 108, 109, 113, 114, 116, 117, 118, 119, 120, 121, 122, 123, 125, 126, 127, 0, 999,
        65535,
    ];
    for step in 0..500 {
        let far = |random: &mut Random| [-30000, -1, 0, 5, 30, 300, 899, 901, 30000][random.below(9)];
        let action = random.below(15);
        match action {
            0 | 1 => program.command(commands[random.below(commands.len())]),
            2 => {
                let units = [
                    0xD83D, 0xDE00, 0xDC00, 0xD800, 0, 8, 9, 13, 27, 127, 0x301, 0x200D, 0xFFFF, 0x61,
                ];
                program.send(WM_CHAR, units[random.below(units.len())], 0);
            }
            3 => program.key(VIRTUAL_KEY(8 + random.below(80) as u16)),
            4 => {
                let message = [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MBUTTONUP][random.below(4)];
                let (x, y) = (far(&mut random), far(&mut random));
                // The menu would wait for an answer.
                if !(0..42).contains(&x) || !(0..40).contains(&y) {
                    program.mouse(message, x, y);
                }
            }
            5 => {
                let message = [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MBUTTONUP][random.below(4)];
                program.mouse(message, PAST_MENU + random.below(800) as i32, random.below(40) as i32);
            }
            6 => {
                let delta = [1, -1, 32767, -32768, 120, -120][random.below(6)];
                let keys = [0, 4, 8, 12][random.below(4)];
                let message = [WM_MOUSEWHEEL, WM_MOUSEHWHEEL][random.below(2)];
                program.send(message, ((delta << 16) as u32 | keys) as usize, 0);
            }
            7 => {
                let (width, height) = (random.below(1500) as i32, random.below(1000) as i32);
                let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = unsafe { SetWindowPos(program.window, None, 0, 0, width, height, flags) };
            }
            8 => {
                let show = [SW_MINIMIZE, SW_RESTORE, SW_MAXIMIZE][random.below(3)];
                let _ = unsafe { ShowWindow(program.window, show) };
            }
            9 => {
                program.send(WM_TIMER, random.below(6), 0);
                // The messages of the program itself, and one to change the scale.
                let own = [1, 2, 3, 4, 5, 7, 8][random.below(7)];
                let w = if own == 7 {
                    0
                } else {
                    [96, 120, 144, 240][random.below(4)]
                };
                program.send(WM_APP + own, w, 0);
                program.send(WM_SETTINGCHANGE, 0, 0);
                program.send(
                    [WM_SETFOCUS, WM_KILLFOCUS, WM_MOUSELEAVE_, WM_CAPTURECHANGED][random.below(4)],
                    0,
                    0,
                );
            }
            10 => program.text(texts[random.below(texts.len())]),
            // A tab that is taken somewhere, and often is not let go.
            13 => {
                let from = (PAST_MENU + random.below(700) as i32, random.below(40) as i32);
                program.hold(from, (from.0 + random.below(900) as i32 - 450, far(&mut random)));
                if random.below(2) == 0 {
                    program.mouse(WM_LBUTTONUP, from.0, from.1);
                }
            }
            14 => {
                program.command(127);
                for _ in 0..random.below(9) {
                    // It ends by itself when another window gets the keyboard.
                    let Some(fonts) = program.fonts() else { break };
                    let (x, y) = (random.below(480) as isize, random.below(400) as isize);
                    let far = [far(&mut random) as isize, y << 16 | x][random.below(2)];
                    let (message, w) = match random.below(6) {
                        0 => (WM_KEYDOWN, 8 + random.below(80)),
                        1 => (WM_CHAR, [0x61, 0x63, 0x20, 0xD83D, 0xFFFF, 0][random.below(6)]),
                        2 => (WM_MOUSEWHEEL, [0x780000, 0xFF880000, 0x7FFF0000][random.below(3)]),
                        3 => (WM_LBUTTONDOWN, 0),
                        4 => ([WM_LBUTTONUP, WM_MOUSELEAVE_, WM_CAPTURECHANGED][random.below(3)], 0),
                        _ => (WM_MOUSEMOVE, 0),
                    };
                    // A key may be the end of it.
                    unsafe {
                        let _ = PostMessageW(Some(fonts), message, WPARAM(w), LPARAM(far));
                    }
                    program.send(WM_NULL, 0, 0);
                }
            }
            11 => {
                program.command(REPLACE);
                let [_, find, with] = program.panel();
                let texts = [
                    "", "^", "$", "x*", "(", ".", "\\n", "word", "a|b|", "\\r", "$0$0", "\\b",
                ];
                program.fill(find, texts[random.below(texts.len())]);
                program.fill(with, texts[random.below(texts.len())]);
                program.press(random.below(470) as i32, random.below(78) as i32);
            }
            _ => {
                program.send(WM_SYSCOMMAND, SC_KEYMENU as usize, 0);
                program.send(WM_PAINT, 0, 0);
                program.send(WM_NCHITTEST, 0, far(&mut random) as isize);
            }
        }
        last.push(action);
        if step % 10 == 0 && !unsafe { IsIconic(program.window) }.as_bool() {
            // A selection goes on with the mouse, also between two pictures, and tabs slide.
            program.send(WM_CAPTURECHANGED, 0, 0);
            sleep(Duration::from_millis(150));
            program.check_picture(&format!(
                "seed {seed}, step {step}, after {:?}",
                &last[last.len().saturating_sub(10)..]
            ));
        }
    }
    program.close();
    // What was left behind opens again.
    Program::start(&folder, &[]).close();
}

/// What is sent to the window waits until a question about closing a tab has its answer, which is
/// "No" and "Cancel" by turns.
fn answer_questions(program: &Program) {
    let window = program.window.0 as usize;
    std::thread::spawn(move || unsafe {
        SetThreadDesktop(HDESK(*DESKTOP.get().unwrap() as _)).unwrap();
        let program = Program {
            process: HANDLE::default(),
            window: HWND(window as _),
            started: Duration::ZERO,
        };
        let mut answers = [IDNO, IDCANCEL].into_iter().cycle();
        while IsWindow(Some(program.window)).as_bool() {
            if let Some(question) = window_like(&program, w!("#32770")) {
                let answer = answers.next().unwrap().0 as usize;
                let _ = PostMessageW(Some(question), WM_COMMAND, WPARAM(answer), LPARAM(0));
            }
            sleep(Duration::from_millis(5));
        }
    });
}

const WM_MOUSELEAVE_: u32 = 0x2A3;
/// Where the button of the menu ends with the largest scale. The menu would wait for an answer.
const PAST_MENU: i32 = 106;

#[test]
fn senseless_input_1() {
    senseless_input(1, None);
}

#[test]
fn senseless_input_2() {
    senseless_input(2222, None);
}

#[test]
fn senseless_input_3() {
    senseless_input(31, None);
}

#[test]
fn senseless_input_with_little_memory() {
    senseless_input(404, Some(60));
}

/// Another window may take the mouse before the button is released.
#[test]
fn a_selection_ends_when_the_mouse_is_taken() {
    let folder = Folder::new("taken");
    let program = Program::start(&folder, &[]);
    program.text("one two three\rfour");
    program.mouse(WM_LBUTTONDOWN, 21, 60);
    program.mouse(WM_MOUSEMOVE, 45, 60);
    program.send(WM_CAPTURECHANGED, 0, 0);
    program.mouse(WM_MOUSEMOVE, 400, 400);
    program.key(VK_DELETE);
    program.close();
    assert_eq!(folder.kept(), [" two three\r\nfour"]);
}

#[test]
fn messages_from_other_programs() {
    let folder = Folder::new("messages");
    let good = folder.file("good.txt", b"good");
    let program = Program::start(&folder, &[]);
    let give = |kind: usize, bytes: &[u8]| {
        let data = COPYDATASTRUCT {
            dwData: kind,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr() as _,
        };
        program.send(WM_COPYDATA, 0, &raw const data as isize);
    };
    let mut random = Random(3);
    for size in [0, 1, 2, 3, 7, 1000] {
        let bytes: Vec<u8> = (0..size).map(|_| random.below(256) as u8 | 1).collect();
        give(0, &bytes);
        give(usize::MAX, &bytes);
    }
    // A list with an odd number of bytes, no end, and empty names.
    let mut names: Vec<u8> = [0, 0].to_vec();
    names.extend(good.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
    names.push(7);
    give(1, &names);
    wait_for("the file", || title(&program).starts_with("good.txt").then_some(()));
    program.close();
}

/// Every message of Windows, with values that make no sense.
#[test]
fn messages_of_every_kind() {
    // These end the window or the program, wait for the mouse in menus and frames, or use the
    // clipboard.
    let mut not = vec![
        0x02, 0x10, 0x12, 0x16, 0x7B, 0x82, 0xA1, 0xA3, 0xA4, 0xA5, 0x111, 0x112, 0x313,
    ];
    not.extend(0x300..=0x304);
    let folder = Folder::new("every-message");
    let program = Program::start(&folder, &[]);
    let mut random = Random(9);
    let values = [
        0,
        1,
        -1,
        7,
        0x7FFF,
        0x10000,
        i32::MAX as isize,
        i32::MIN as isize,
        isize::MAX,
    ];
    let mut delivered = 0;
    for message in (0..0x400).filter(|message| !not.contains(message)) {
        for _ in 0..12 {
            let (w, l) = (values[random.below(9)], values[random.below(9)]);
            // Windows does not take the ones that carry memory from another program.
            let sent = unsafe { PostMessageW(Some(program.window), message, WPARAM(w as usize), LPARAM(l)) };
            delivered += sent.is_ok() as u32;
        }
        program.send(WM_NULL, 0, 0);
        let ended = unsafe { WaitForSingleObject(program.process, 0) } == WAIT_OBJECT_0;
        assert!(!ended, "it ended after message {message:#x}");
    }
    println!("{delivered} messages");
    // One of them stops all drawing, until it comes again.
    program.send(WM_SETREDRAW, 1, 0);
    program.send(WM_CAPTURECHANGED, 0, 0);
    program.check_picture("after all messages");
    program.command(NEW);
    program.text("still here");
    program.close();
    assert!(folder.kept().contains(&"still here".to_owned()));
}

#[test]
fn files_that_cannot_be_read_or_written() {
    let folder = Folder::new("bad-files");
    let locked = folder.file("locked.txt", b"locked");
    let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&locked).unwrap();
    let program = Program::start(&folder, &[]);
    let open = |path: &Path| {
        let (second, _) = launch(&folder, &[path]);
        assert_eq!(
            unsafe { WaitForSingleObject(second, 10_000) },
            WAIT_OBJECT_0,
            "{}",
            path.display()
        );
    };
    open(&locked);
    assert!(answer(&program, IDOK).contains("could not be opened"));
    open(&folder.0);
    assert!(answer(&program, IDOK).contains("could not be opened"));
    open(&folder.0.join("no folder/a.txt"));
    assert!(answer(&program, IDOK).contains("could not be opened"));
    drop(lock);

    // A file that only can be read: the text stays, with the mark of not saved.
    let only_read = folder.file("read.txt", b"read");
    let mut rights = fs::metadata(&only_read).unwrap().permissions();
    rights.set_readonly(true);
    fs::set_permissions(&only_read, rights.clone()).unwrap();
    open(&only_read);
    program.text("more ");
    program.post(WM_COMMAND, SAVE, 0);
    assert!(answer(&program, IDOK).contains("could not be saved"));
    #[allow(clippy::permissions_set_readonly_false)]
    rights.set_readonly(false);
    fs::set_permissions(&only_read, rights).unwrap();
    assert_eq!(fs::read(&only_read).unwrap(), b"read");
    program.command(SAVE);
    assert_eq!(fs::read(&only_read).unwrap(), b"more read");

    // Changed by another program: No keeps the file, Yes replaces it.
    sleep(Duration::from_millis(50));
    fs::write(&only_read, "from another program, and longer").unwrap();
    program.text("mine ");
    program.post(WM_COMMAND, SAVE, 0);
    assert!(answer(&program, IDNO).contains("changed by another program"));
    assert_eq!(fs::read(&only_read).unwrap(), b"from another program, and longer");
    program.post(WM_COMMAND, SAVE, 0);
    answer(&program, IDYES);
    wait_for("the file", || {
        (fs::read(&only_read).unwrap() == b"more mine read").then_some(())
    });

    // Deleted: saving makes it again. A new name becomes a file.
    fs::remove_file(&only_read).unwrap();
    program.text("again ");
    program.command(SAVE);
    assert_eq!(fs::read(&only_read).unwrap(), b"more mine again read");
    let new = folder.0.join("new.txt");
    open(&new);
    program.text("new");
    program.command(SAVE);
    assert_eq!(fs::read(&new).unwrap(), b"new");

    // Characters that the encoding of the file does not have.
    let ansi = folder.file("ansi.txt", b"\xE7");
    open(&ansi);
    program.text("😀");
    program.post(WM_COMMAND, SAVE, 0);
    assert!(answer(&program, IDNO).contains("ANSI"));
    assert_eq!(fs::read(&ansi).unwrap(), b"\xE7");
    program.post(WM_COMMAND, SAVE, 0);
    answer(&program, IDYES);
    wait_for("the file", || {
        (fs::read(&ansi).unwrap() == "😀ç".as_bytes()).then_some(())
    });

    // A path that is longer than what old programs accept.
    let mut deep = PathBuf::from(format!(r"\\?\{}", folder.0.display()));
    for _ in 0..6 {
        deep.push("folder with a long name ".repeat(3).trim());
    }
    fs::create_dir_all(&deep).unwrap();
    let deep = deep.join("deep.txt");
    fs::write(&deep, "deep").unwrap();
    open(Path::new(deep.to_str().unwrap().strip_prefix(r"\\?\").unwrap()));
    program.text("very ");
    program.command(SAVE);
    assert_eq!(fs::read(&deep).unwrap(), b"very deep");
    program.close();
    assert!(folder.kept().is_empty(), "{:?}", folder.kept());
}

#[test]
fn damaged_sessions() {
    let folder = Folder::new("damaged");
    let data = folder.0.join("data");
    fs::create_dir_all(&data).unwrap();
    let far = u64::MAX;
    let tab = |id: u64, unsaved: bool, path: &str| {
        format!(
            r#"{{"id":{id},"name":"t","path":{path},"unsaved":{unsaved},"anchor":{far},"caret":{far},"top":{far},"stamp":{far}}}"#
        )
    };
    let lists = [
        format!(
            r#"{{"tabs":[{}],"active":{far},"window":[-2147483648,-2147483648,2147483647,2147483647],"zoom":4294967295}}"#,
            tab(5, true, "null")
        ),
        format!(
            r#"{{"tabs":[{},{}],"window":[5,5,5,5],"zoom":0}}"#,
            tab(5, true, "null"),
            tab(5, true, "null")
        ),
        format!(r#"{{"tabs":[{}]}}"#, tab(5, false, r#""C:\\no\\such file.txt""#)),
        format!(r#"{{"tabs":[{},{}]}}"#, tab(far, true, "null"), tab(6, true, "null")),
        r#"{"tabs":[],"closed":[]}"#.to_owned(),
        "[]".to_owned(),
        String::new(),
        "\0".repeat(3000),
    ];
    for list in lists {
        fs::write(data.join("session.json"), &list).unwrap();
        fs::write(data.join("5.txt"), "precious").unwrap();
        let _ = fs::remove_file(data.join("6.txt"));
        let program = Program::start(&folder, &[]);
        let clock = Instant::now();
        while clock.elapsed() < Duration::from_millis(400) {
            if window_like(&program, w!("#32770")).is_some() {
                answer(&program, IDOK);
            }
            sleep(Duration::from_millis(20));
        }
        program.fit();
        program.check_picture(&list);
        program.close();
        assert_eq!(folder.kept(), ["precious"], "{list}");
    }
}

#[test]
fn ending_at_any_moment_loses_no_more_than_the_last_moment() {
    let folder = Folder::new("ended");
    let mut random = Random(17);
    let mut written = 0;
    for round in 0..12 {
        let program = Program::start(&folder, &[]);
        let clock = Instant::now();
        let time = Duration::from_millis(1300 + random.below(1500) as u64);
        // What was typed more than two seconds before the end has to be there.
        let mut safe = written;
        let mut typed = Vec::new();
        while clock.elapsed() < time {
            written += 1;
            program.text(&format!("{written},"));
            typed.push((Instant::now(), written));
            sleep(Duration::from_millis(5));
        }
        drop(program);
        let end = Instant::now();
        for (at, number) in typed {
            if end - at > Duration::from_millis(1800) {
                safe = number;
            }
        }
        let kept = folder.kept().join("");
        let found: Vec<u32> = kept.split(',').filter_map(|n| n.parse().ok()).collect();
        let last = found.iter().max().copied().unwrap_or(0);
        assert!(last >= safe, "round {round}: {last} of {safe}");
        assert!(found.len() as u32 >= last, "round {round}: numbers are missing");
        written = last;
    }
}

#[test]
fn many_starts_at_once_use_one_window() {
    let folder = Folder::new("many");
    let files: Vec<PathBuf> = (0..10).map(|n| folder.file(&format!("{n}.txt"), b"text")).collect();
    let all: Vec<_> = files.iter().map(|file| launch(&folder, &[file])).collect();
    let clock = Instant::now();
    let running = || {
        all.iter()
            .filter(|(process, _)| unsafe { WaitForSingleObject(*process, 0) } == WAIT_TIMEOUT)
            .copied()
            .collect::<Vec<_>>()
    };
    while running().len() > 1 {
        assert!(
            clock.elapsed() < Duration::from_secs(15),
            "{} are running",
            running().len()
        );
        sleep(Duration::from_millis(50));
    }
    let (process, id) = running()[0];
    let window = wait_for("the window", || window_of(id));
    let started = clock.elapsed();
    let program = Program {
        process,
        window,
        started,
    };
    sleep(Duration::from_millis(300));
    program.close();
    let list = fs::read_to_string(folder.0.join("data/session.json")).unwrap();
    for n in 0..10 {
        assert!(list.contains(&format!("\"{n}.txt\"")), "{n} did not open: {list}");
    }
}

#[test]
fn nothing_is_left_after_long_use() {
    let folder = Folder::new("leaks");
    let program = Program::start(&folder, &[]);
    let objects = || unsafe {
        let gdi = GetGuiResources(program.process, GR_GDIOBJECTS);
        (gdi, GetGuiResources(program.process, GR_USEROBJECTS))
    };
    let work = |times: usize| {
        for n in 0..times {
            program.command(NEW);
            program.text("some text\r");
            program.command(FIND);
            program.fill(program.panel()[1], "text");
            program.command(ZOOM_IN);
            program.command(WORD_WRAP);
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = unsafe { SetWindowPos(program.window, None, 0, 0, 700 + n as i32 % 9, 500, flags) };
            program.command(ZOOM_OUT);
            program.send_to(program.panel()[1], WM_KEYDOWN, VK_ESCAPE.0.into(), 0);
            program.close_unsaved(IDNO);
        }
        sleep(Duration::from_millis(300));
    };
    work(60);
    let (before, size) = (objects(), memory(&program));
    work(300);
    let (after, larger) = (objects(), memory(&program));
    println!("objects {before:?} then {after:?}, memory {size:.1} MB then {larger:.1} MB");
    assert!(
        after.0 <= before.0 + 5 && after.1 <= before.1 + 5,
        "{before:?} then {after:?}"
    );
    assert!(larger < size + 6.0, "{size:.1} MB then {larger:.1} MB");
    program.close();
}

/// The longest time that the window does not answer, for each action.
#[test]
#[ignore = "measures, and needs a quiet computer"]
fn enormous_files() {
    let folder = Folder::new("enormous");
    let one_line = "word ".repeat(10 << 20);
    let files = [
        ("one line of 50 MB", folder.file("line.txt", one_line.as_bytes())),
        ("one word of 50 MB", folder.file("word.txt", &vec![b'x'; 50 << 20])),
        (
            "20 million empty lines",
            folder.file("lines.txt", &vec![b'\n'; 20 << 20]),
        ),
    ];
    for (name, file) in &files {
        let clock = Instant::now();
        let program = Program::start(&folder, &[file]);
        println!("{name}: open {} ms", clock.elapsed().as_millis());
        let time = |what: &str, act: &dyn Fn()| {
            let clock = Instant::now();
            act();
            unsafe {
                let _ = UpdateWindow(program.window);
            }
            program.send(WM_NULL, 0, 0);
            let time = clock.elapsed().as_millis();
            if time > 30 {
                println!("{name}: {what} {time} ms");
            }
        };
        time("type", &|| program.text("a"));
        time("end of the line", &|| program.key(VK_END));
        time("page down", &|| program.key(VK_NEXT));
        time("double click", &|| program.double_click(200, 200));
        time("wrap off", &|| program.command(WORD_WRAP));
        time("type without wrap", &|| program.text("a"));
        time("wrap on", &|| program.command(WORD_WRAP));
        time("select all", &|| program.command(SELECT_ALL));
        time("type over everything", &|| program.text("a"));
        time("undo", &|| program.command(UNDO));
        time("delete", &|| program.key(VK_BACK));
        time("undo again", &|| program.command(UNDO));
        println!("{name}: memory with undo {:.0} MB", memory(&program));
        program.command(REPLACE);
        let [_, find, with] = program.panel();
        time("search", &|| program.fill(find, "o"));
        time("fill", &|| program.fill(with, "other"));
        time("replace all", &|| program.press(445, 57));
        sleep(Duration::from_millis(1500));
        program.save_picture(&format!("enormous-{}", name.len()));
        time("after replacing", &|| program.text("a"));
        time("regex", &|| program.press(358, 21));
        time("hard regex", &|| program.fill(find, "a{0,8000}b"));
        time("next hard regex", &|| program.command(FIND_NEXT));
        time("new tab", &|| program.command(NEW));
        time("tab back", &|| program.command(NEXT_TAB));
        println!("{name}: memory {:.0} MB", memory(&program));
        let clock = Instant::now();
        program.close();
        println!("{name}: close {} ms", clock.elapsed().as_millis());
        let _ = fs::remove_dir_all(folder.0.join("data"));
    }
}

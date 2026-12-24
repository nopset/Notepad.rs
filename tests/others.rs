//! Other programs, other starts of this one and Windows itself, doing things at the same time.
#![cfg(windows)]

mod common;

use common::*;
use std::{
    ffi::OsString,
    fs,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    thread::{self, sleep},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{DataExchange::COPYDATASTRUCT, Memory::*, Pipes::*, Threading::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

fn moment(milliseconds: u64) {
    sleep(Duration::from_millis(milliseconds));
}

fn shows(program: &Program, name: &str) {
    wait_for(name, || title(program).starts_with(name).then_some(()));
}

fn dialog_of(id: u32) -> Option<HWND> {
    let mut last = None;
    unsafe {
        while let Ok(window) = FindWindowExW(None, last, w!("#32770"), None) {
            let mut owner = 0;
            GetWindowThreadProcessId(window, Some(&mut owner));
            if owner == id && IsWindowVisible(window).as_bool() {
                return Some(window);
            }
            last = Some(window);
        }
    }
    None
}

fn ended(process: HANDLE) -> bool {
    unsafe { WaitForSingleObject(process, 0) == WAIT_OBJECT_0 }
}

fn exit_code(process: HANDLE) -> u32 {
    let mut code = 1;
    unsafe { GetExitCodeProcess(process, &mut code).unwrap() };
    code
}

/// When a file was changed must not depend on who asks, or each save would ask about the last one.
#[test]
fn saving_again_and_again_asks_nothing() {
    let folder = Folder::new("again");
    let file = folder.file("again.txt", b"");
    let program = Program::start(&folder, &[&file]);
    let mut expected = String::new();
    for n in 0..40 {
        program.text(&format!("{n} "));
        expected += &format!("{n} ");
        moment(n % 7 * 5);
        // With a question, this would not be answered.
        program.command(SAVE);
    }
    program.close();
    let program = Program::start(&folder, &[]);
    program.text("x");
    program.command(SAVE);
    program.close();
    assert_eq!(fs::read_to_string(&file).unwrap(), expected + "x");
}

#[test]
fn a_name_that_another_program_took() {
    let folder = Folder::new("taken-name");
    let file = folder.0.join("new.txt");
    let program = Program::start(&folder, &[&file]);
    program.text("mine");
    fs::write(&file, "theirs").unwrap();
    program.post(WM_COMMAND, SAVE, 0);
    assert!(answer(&program, IDNO).contains("changed by another program"));
    assert_eq!(fs::read(&file).unwrap(), b"theirs");
    program.post(WM_COMMAND, SAVE, 0);
    answer(&program, IDYES);
    wait_for("the file", || (fs::read(&file).unwrap() == b"mine").then_some(()));
    program.close();
}

#[test]
fn a_start_while_the_last_one_closes() {
    let folder = Folder::new("closing");
    for round in 0..16 {
        let file = folder.file(&format!("{round}.txt"), b"");
        let first = Program::start(&folder, &[]);
        first.text(&format!("{round},"));
        first.post(WM_CLOSE, 0, 0);
        moment(round * 3);
        let clock = Instant::now();
        let (process, id) = launch(&folder, &[&file]);
        let window = loop {
            if let Some(window) = window_of(id) {
                break Some(window);
            }
            assert!(dialog_of(id).is_none(), "round {round}: a message instead of the file");
            if ended(process) {
                break None;
            }
            assert!(clock.elapsed() < Duration::from_secs(10), "round {round}");
            moment(1);
        };
        let time = clock.elapsed();
        assert!(time < Duration::from_millis(1500), "round {round}: {time:?}");
        let started = Duration::ZERO;
        let last = match window {
            Some(window) => Program {
                process,
                window,
                started,
            },
            // The first one was still open, and has the file.
            None => {
                assert_eq!(exit_code(process), 0);
                first
            }
        };
        shows(&last, &format!("{round}.txt"));
        last.close();
    }
    let kept = folder.kept().concat();
    let list = fs::read_to_string(folder.0.join("data/session.json")).unwrap();
    for round in 0..16 {
        assert!(kept.contains(&format!("{round},")), "{round} of {kept}");
        assert!(list.contains(&format!("\"{round}.txt\"")), "{round} of {list}");
    }
    assert!(!list.contains("Recovered"), "{list}");
}

/// A window that has decided to close is still there for a moment. The files that it takes then
/// have to be open the next time.
#[test]
fn files_given_to_a_window_that_closes() {
    let folder = Folder::new("given");
    let mut random = Random(5);
    let (mut taken, mut refused, mut gone) = (Vec::new(), 0, 0);
    for round in 0..60 {
        let name = format!("given {round}.txt");
        let file = folder.file(&name, b"");
        let program = Program::start(&folder, &[]);
        let clock = Instant::now();
        program.post(WM_CLOSE, 0, 0);
        // It writes the session for some milliseconds before it goes.
        let wait = Duration::from_micros(random.below(6000) as u64);
        while clock.elapsed() < wait {
            std::hint::spin_loop();
        }
        let mut path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
        let data = COPYDATASTRUCT {
            dwData: 1,
            cbData: path.len() as u32 * 2,
            lpData: path.as_mut_ptr().cast(),
        };
        let mut answer = 0;
        let (w, l) = (WPARAM(0), LPARAM(&raw const data as isize));
        let sent = unsafe {
            SendMessageTimeoutW(
                program.window,
                WM_COPYDATA,
                w,
                l,
                SMTO_NORMAL,
                10_000,
                Some(&mut answer),
            )
        };
        match (sent.0, answer) {
            (0, _) => gone += 1,
            (_, 0) => refused += 1,
            _ => taken.push(name),
        }
        // Either it goes, or it stays open with the file.
        wait_for("the end or the file", || {
            let stays = sent.0 != 0 && answer != 0 && title(&program).starts_with("given");
            (ended(program.process) || stays).then_some(())
        });
        if !ended(program.process) {
            program.close();
        }
    }
    println!(
        "{} files taken, {refused} refused, {gone} times it was gone",
        taken.len()
    );
    let list = fs::read_to_string(folder.0.join("data/session.json")).unwrap();
    let lost: Vec<_> = taken.iter().filter(|name| !list.contains(*name)).collect();
    assert!(lost.is_empty(), "{lost:?} of {}", taken.len());
}

#[test]
fn a_window_that_does_not_answer() {
    let folder = Folder::new("hung");
    let program = Program::start(&folder, &[]);
    program.text("first");
    wait_for("the text", || (folder.kept() == ["first"]).then_some(()));
    let file = folder.file("second.txt", b"second");
    unsafe {
        let id = GetWindowThreadProcessId(program.window, None);
        let thread = OpenThread(THREAD_SUSPEND_RESUME, false, id).unwrap();
        SuspendThread(thread);
        let (second, id) = launch(&folder, &[&file]);
        let dialog = wait_for("the message", || dialog_of(id));
        assert_eq!(folder.kept(), ["first"]);
        PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        assert_eq!(WaitForSingleObject(second, 5_000), WAIT_OBJECT_0);
        ResumeThread(thread);
        CloseHandle(thread).unwrap();
    }
    // For a moment more, Windows says that it hangs.
    wait_for("the window", || {
        (!unsafe { IsHungAppWindow(program.window) }.as_bool()).then_some(())
    });
    program.send(WM_NULL, 0, 0);
    moment(100);
    program.command(NEW);
    program.text("third");
    program.close();
    assert_eq!(folder.kept(), ["first", "third"]);
}

/// Another program may close the window at any time.
#[test]
fn closing_with_something_open() {
    let folder = Folder::new("close-dialog");
    let file = folder.file("file.txt", b"old");
    let dialog = |program: &Program| window_like(program, w!("#32770"));
    type Open<'a> = &'a dyn Fn(&Program);
    let ways: [(&str, Open); 5] = [
        ("the question about a tab", &|program| {
            program.post(WM_COMMAND, CLOSE_TAB, 0);
            wait_for("the question", || dialog(program));
        }),
        ("the question", &|program| {
            fs::write(&file, "changed by another one").unwrap();
            program.post(WM_COMMAND, SAVE, 0);
            wait_for("the question", || dialog(program));
        }),
        ("the dialog to open", &|program| {
            program.post(WM_COMMAND, OPEN, 0);
            wait_for("the dialog", || dialog(program).and_then(name_field));
        }),
        ("the dialog to save", &|program| {
            program.post(WM_COMMAND, SAVE_AS, 0);
            wait_for("the dialog", || dialog(program).and_then(name_field));
        }),
        ("the menu", &|program| {
            program.post(WM_LBUTTONDOWN, 0, 20 << 16 | 20);
            program.post(WM_LBUTTONUP, 0, 20 << 16 | 20);
            wait_for("the menu", || window_like(program, w!("#32768")));
        }),
    ];
    for (n, (what, open)) in ways.into_iter().enumerate() {
        let program = Program::start(&folder, &[&file]);
        program.key(VK_END);
        program.text(&format!(" {n}"));
        open(&program);
        moment(200);
        program.post(WM_CLOSE, 0, 0);
        wait_for(what, || ended(program.process).then_some(()));
        assert_eq!(exit_code(program.process), 0, "{what}");
        let kept = folder.kept();
        assert_eq!(kept.len(), 1, "{what}: {kept:?}");
        assert!(kept[0].ends_with(&format!(" {n}")), "{what}: {kept:?}");
        assert!(!folder.0.join("data/session.bad.json").exists());
    }
}

#[test]
fn a_thousand_tabs() {
    let folder = Folder::new("thousand");
    let data = folder.0.join("data");
    fs::create_dir_all(&data).unwrap();
    let mut tabs = Vec::new();
    for n in 1..=1000 {
        if n % 2 == 0 {
            fs::write(data.join(format!("{n}.txt")), format!("text {n}")).unwrap();
            tabs.push(format!(r#"{{"id":{n},"name":"note {n}","unsaved":true}}"#));
        } else {
            let file = folder.file(&format!("file {n}.txt"), format!("file {n}").as_bytes());
            let path = file.display().to_string().replace('\\', "\\\\");
            tabs.push(format!(r#"{{"id":{n},"name":"file {n}.txt","path":"{path}"}}"#));
        }
    }
    fs::write(
        data.join("session.json"),
        format!(r#"{{"tabs":[{}],"active":500}}"#, tabs.join(",")),
    )
    .unwrap();
    let program = Program::start(&folder, &[]);
    println!("start {:?}", program.started);
    shows(&program, "file 501.txt");
    program.check_picture("many tabs");
    let clock = Instant::now();
    for _ in 0..100 {
        program.command(NEXT_TAB);
    }
    println!("100 tabs shown in {:?}", clock.elapsed());
    shows(&program, "file 601.txt");
    program.text("new ");
    for n in 601..631 {
        if n == 601 || n % 2 == 0 {
            program.close_unsaved(IDNO);
        } else {
            program.command(CLOSE_TAB);
        }
    }
    // The first one in view, and the button to close it.
    program.click(175, 23);
    program.command(NEW);
    program.text("one more");
    program.check_picture("tabs after closing");
    let clock = Instant::now();
    program.close();
    println!("closed in {:?}", clock.elapsed());
    let kept = folder.kept();
    // 15 notes were closed. The last 20 closed tabs can be opened again, and notes stay for longer
    // than what is in a file.
    assert_eq!(kept.len(), 502, "{kept:?}");
    assert!(kept.contains(&"new file 601".to_owned()) && kept.contains(&"one more".to_owned()));
}

#[test]
fn names_that_are_not_files() {
    let folder = Folder::new("names");
    let program = Program::start(&folder, &[]);
    // Several, as each time that one is opened takes one.
    let pipe = format!(r"\\.\pipe\notepad-rs-test-{}", std::process::id());
    let pipes: Vec<HANDLE> = (0..4)
        .map(|_| unsafe {
            let name = HSTRING::from(&pipe);
            CreateNamedPipeW(&name, PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE, 4, 100, 100, 0, None)
        })
        .collect();
    assert!(pipes.iter().all(|pipe| !pipe.is_invalid()));
    let long = "x".repeat(300);
    // Reading any of these could wait for something that never comes.
    for name in [&pipe, "CON", "NUL", "COM9", "LPT1", "CONIN$"] {
        give(&folder, &[Path::new(name)]);
        let text = answer(&program, IDOK);
        assert!(text.contains("could not be opened"), "{name}: {text}");
    }
    shows(&program, "Untitled");
    let names = [
        r"C:\",
        r"C:",
        r"C:\Windows\",
        "*.txt",
        "a?b",
        "a|b",
        "",
        " ",
        ".",
        "..",
        r"\\",
        r"\\?\",
        r"\\.\",
        "a:b:c",
        &long,
        r"\\.\NUL\x",
        "//",
        "x::$DATA",
        r"\\?\C:\*",
        "\u{FFFF}",
        r"\\server that is not there\x\y.txt",
    ];
    let names: Vec<&Path> = names.iter().map(Path::new).collect();
    give(&folder, &names);
    let text = answer(&program, IDOK);
    println!("{text}\n{:?}", title(&program));
    moment(200);
    assert!(window_like(&program, w!("#32770")).is_none());
    program.check_picture("after names that are not files");
    program.close();
    for pipe in pipes {
        let _ = unsafe { CloseHandle(pipe) };
    }
}

#[test]
fn a_path_longer_than_the_old_limit() {
    let folder = Folder::new("long-path");
    let deep = (0..6).fold(folder.0.clone(), |path, n| {
        path.join(format!("{n}{}", "folder".repeat(9)))
    });
    fs::create_dir_all(&deep).unwrap();
    let file = deep.join("the file.txt");
    assert!(file.as_os_str().len() > 380);
    fs::write(&file, "deep").unwrap();
    let program = Program::start(&folder, &[]);
    give(&folder, &[&file]);
    shows(&program, "the file.txt");
    program.text("very ");
    program.command(SAVE);
    assert_eq!(fs::read(&file).unwrap(), b"very deep");
    // A name that does not exist yet, too.
    let new = deep.join("new one.txt");
    give(&folder, &[&new]);
    shows(&program, "new one.txt");
    program.text("new");
    program.command(SAVE);
    assert_eq!(fs::read(&new).unwrap(), b"new");
    program.close();
    let program = Program::start(&folder, &[]);
    assert!(title(&program).starts_with("new one.txt"));
    program.text("again ");
    program.command(SAVE);
    program.close();
    assert_eq!(fs::read(&new).unwrap(), b"newagain ");
}

/// Windows lets the name of a file have half of a character.
#[test]
fn a_name_that_is_not_text() {
    let folder = Folder::new("half-name");
    let name: Vec<u16> = "half ?.txt".encode_utf16().collect();
    let name: Vec<u16> = name
        .iter()
        .map(|unit| if *unit == 63 { 0xD83D } else { *unit })
        .collect();
    let file = folder.0.join(OsString::from_wide(&name));
    fs::write(&file, "old").unwrap();
    for round in ["new ", "newer "] {
        let program = Program::start(&folder, &[&file]);
        shows(&program, "half \u{FFFD}.txt");
        program.text(round);
        program.command(SAVE);
        program.close();
        // The list of tabs can only have a name that is text.
        let program = Program::start(&folder, &[]);
        let text = answer(&program, IDOK);
        assert!(text.contains("half \u{FFFD}.txt could not be opened"), "{text}");
        give(&folder, &[&file]);
        shows(&program, "half \u{FFFD}.txt");
        program.command(CLOSE_TAB);
        program.close();
    }
    assert_eq!(fs::read(&file).unwrap(), b"newer new old");
    assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 2, "the file and the data");
}

/// Without memory for something, the program says so and goes on.
#[test]
fn a_computer_without_memory() {
    let folder = Folder::new("little-memory");
    let line = "some words of a line, 0123456789\r\n";
    let file = |name: &str, megabytes: usize| {
        let text = line.repeat((megabytes << 20) / line.len());
        folder.file(name, text.as_bytes())
    };
    let files: Vec<PathBuf> = (0..8).map(|n| file(&format!("{n}.txt"), 20)).collect();
    let large = file("large.txt", 200);
    let program = Program::start_with_memory(&folder, &[], 150);
    program.text("a note");
    give(&folder, &[&large]);
    let text = answer(&program, IDOK);
    assert!(
        text.contains("large.txt") && text.contains("not enough free memory"),
        "{text}"
    );
    program.text(" goes on");

    // Text that grows many times, and a search that needs all of it together.
    give(&folder, &[&files[0]]);
    shows(&program, "0.txt");
    program.command(REPLACE);
    let [_, find, with] = program.panel();
    for (what, new) in [
        ("o", "o".repeat(500)),
        ("o", "0123456789".to_owned()),
        ("e", "é".repeat(30)),
    ] {
        program.fill(find, what);
        program.fill(with, &new);
        for _ in 0..3 {
            program.press(445, 57);
            moment(500);
            println!("{what}: {:.0} MB", memory(&program));
        }
    }
    program.press(358, 21);
    for expression in ["\\n", "(a|b)*\\r\\n[^x]*", "[^x]+\\z"] {
        program.fill(find, expression);
        moment(500);
        program.press(445, 57);
        moment(500);
        println!("{expression}: {:.0} MB", memory(&program));
    }
    program.send_to(find, WM_KEYDOWN, VK_ESCAPE.0.into(), 0);
    program.close_unsaved(IDNO);

    // One after another, until there is no memory for the next.
    let mut failed = 0;
    for file in &files {
        give(&folder, &[file]);
        moment(200);
        if window_like(&program, w!("#32770")).is_some() {
            let text = answer(&program, IDOK);
            assert!(text.contains("not enough free memory"), "{text}");
            failed += 1;
        }
        println!("{failed}: {:.0} MB", memory(&program));
    }
    assert!(failed > 0, "all files fit");
    program.close();
    assert!(folder.kept().iter().any(|text| text == "a note goes on"));
}

#[test]
fn many_files_that_fail_are_one_message() {
    let folder = Folder::new("many-fail");
    let good = folder.file("good.txt", b"good");
    let files: Vec<PathBuf> = (0..12).map(|n| folder.file(&format!("{n}.txt"), b"text")).collect();
    let locks: Vec<_> = files
        .iter()
        .map(|file| fs::OpenOptions::new().read(true).share_mode(0).open(file).unwrap())
        .collect();
    let program = Program::start(&folder, &[&good]);
    let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    give(&folder, &files);
    let text = answer(&program, IDOK);
    assert!(
        text.contains("0.txt") && text.contains("4.txt") && !text.contains("5.txt"),
        "{text}"
    );
    assert!(text.contains("7 more"), "{text}");
    moment(200);
    assert!(window_like(&program, w!("#32770")).is_none());
    shows(&program, "good.txt");
    drop(locks);
    program.close();
}

/// A program may keep others from reading a part of a file. That is only seen when it is read.
#[test]
fn a_file_that_cannot_be_read_does_not_change_the_tab() {
    let folder = Folder::new("goes-back");
    let files: Vec<PathBuf> = (0..4).map(|n| folder.file(&format!("{n}.txt"), b"text")).collect();
    let program = Program::start(&folder, &[&files[0], &files[1], &files[2]]);
    program.command(NEXT_TAB);
    shows(&program, "0.txt");
    let holder = fs::OpenOptions::new().read(true).write(true).open(&files[3]).unwrap();
    unsafe { LockFile(HANDLE(holder.as_raw_handle()), 0, 0, u32::MAX, 0).unwrap() };
    give(&folder, &[&files[3]]);
    assert!(answer(&program, IDOK).contains("3.txt could not be opened"));
    shows(&program, "0.txt");
    drop(holder);
    // It can be tried again.
    program.command(REOPEN);
    shows(&program, "3.txt");
    program.close();
}

/// The text that is saved is the one of the tab where the dialog was opened.
#[test]
fn a_dialog_stays_with_its_tab() {
    let folder = Folder::new("dialog-tab");
    let other = folder.file("other.txt", b"other");
    let mine = folder.0.join("mine.txt");
    let program = Program::start(&folder, &[]);
    program.text("mine");
    program.post(WM_COMMAND, SAVE, 0);
    let field = || window_like(&program, w!("#32770")).and_then(name_field);
    let field = wait_for("the dialog", field);
    give(&folder, &[&other]);
    shows(&program, "other.txt");
    moment(300);
    let name = HSTRING::from(mine.as_os_str());
    unsafe {
        SendMessageW(field, WM_SETTEXT, None, Some(LPARAM(name.as_ptr() as isize)));
        let dialog = window_like(&program, w!("#32770")).unwrap();
        PostMessageW(Some(dialog), WM_COMMAND, WPARAM(IDOK.0 as usize), LPARAM(0)).unwrap();
    }
    wait_for("the file", || (fs::read(&mine).ok()? == b"mine").then_some(()));
    moment(100);
    shows(&program, "other.txt");
    program.close();
    assert_eq!(fs::read(&other).unwrap(), b"other");
    assert!(folder.kept().is_empty());
}

#[test]
fn the_folder_of_the_program_goes_away() {
    let folder = Folder::new("gone");
    let data = folder.0.join("data");
    let program = Program::start(&folder, &[]);
    program.text("one");
    program.command(NEW);
    program.text("closed");
    program.close_unsaved(IDNO);
    program.command(NEW);
    program.text("two");
    wait_for("the texts", || {
        (folder.kept() == ["closed", "one", "two"]).then_some(())
    });
    moment(300);
    fs::rename(&data, folder.0.join("elsewhere")).unwrap();
    program.text("!");
    // The text of the closed tab was only there.
    wait_for("the texts again", || (folder.kept() == ["one", "two!"]).then_some(()));

    // Something else takes its place, and nothing can be kept.
    moment(300);
    fs::rename(&data, folder.0.join("elsewhere too")).unwrap();
    fs::write(&data, "a file").unwrap();
    program.text("?");
    moment(1500);
    program.post(WM_CLOSE, 0, 0);
    assert!(answer(&program, IDNO).contains("could not be kept"));
    program.text("!");
    fs::remove_file(&data).unwrap();
    program.close();
    assert_eq!(folder.kept(), ["one", "two!?!"]);
    let program = Program::start(&folder, &[]);
    program.close();
    assert_eq!(folder.kept(), ["one", "two!?!"]);
}

/// Programs that look for viruses, or that make copies, have files for a moment.
#[test]
fn kept_files_that_are_in_use_for_a_moment() {
    let folder = Folder::new("in-use");
    let file = folder.file("a file.txt", b"in a file");
    let program = Program::start(&folder, &[&file]);
    program.command(NEW);
    program.text("a note");
    program.close();
    let list = folder.0.join("data/session.json");
    let text = fs::read_dir(folder.0.join("data"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path());
    let text = text
        .into_iter()
        .find(|path| path.extension().is_some_and(|e| e == "txt"))
        .unwrap();
    for held in [&list, &text] {
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(held).unwrap();
        let free = thread::spawn(move || {
            moment(350);
            drop(lock);
        });
        let program = Program::start(&folder, &[]);
        free.join().unwrap();
        program.text("+");
        program.close();
        let now = fs::read_to_string(&list).unwrap();
        assert!(now.contains("a file.txt") && !now.contains("Recovered"), "{now}");
        assert!(!now.contains(r#""closed":[{"#), "{now}");
    }
    assert_eq!(folder.kept(), ["a note++"]);

    // While it runs: everything is kept when the file is free again.
    let program = Program::start(&folder, &[]);
    let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&text).unwrap();
    program.text("?");
    moment(2500);
    drop(lock);
    wait_for("the text", || (folder.kept() == ["a note++?"]).then_some(()));
    drop(program);
}

#[test]
fn windows_ends() {
    let folder = Folder::new("ends");
    let program = Program::start(&folder, &[]);
    program.text("before");
    // Another program may refuse, and everything goes on.
    assert_eq!(program.send(WM_QUERYENDSESSION, 0, 0), 1);
    program.send(WM_ENDSESSION, 0, 0);
    program.text(" the end");
    assert_eq!(program.send(WM_QUERYENDSESSION, 0, 0), 1);
    program.send(WM_ENDSESSION, 1, 0);
    // Windows ends the program without another word.
    drop(program);
    assert_eq!(folder.kept(), ["before the end"]);
}

/// Writing over a file may fail at the start, as when the disk is full. The file stays as it was.
#[test]
fn a_file_that_cannot_change_its_size() {
    let folder = Folder::new("mapped");
    let old = b"0123456789".repeat(1000);
    let file = folder.file("mapped.txt", &old);
    let program = Program::start(&folder, &[&file]);
    program.command(SELECT_ALL);
    program.text("short");
    unsafe {
        let holder = fs::OpenOptions::new().read(true).write(true).open(&file).unwrap();
        let holder = HANDLE(holder.as_raw_handle());
        let map = CreateFileMappingW(holder, None, PAGE_READWRITE, 0, 0, None).unwrap();
        let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
        program.post(WM_COMMAND, SAVE, 0);
        assert!(answer(&program, IDOK).contains("could not be saved"));
        assert!(fs::read(&file).unwrap() == old);
        UnmapViewOfFile(view).unwrap();
        CloseHandle(map).unwrap();
    }
    program.command(SAVE);
    assert_eq!(fs::read(&file).unwrap(), b"short");
    program.close();
}

#[test]
fn working_while_everything_is_replaced() {
    let folder = Folder::new("while-replacing");
    let text = "one two three four\r\n".repeat(150_000);
    let file = folder.file("large.txt", text.as_bytes());
    let program = Program::start(&folder, &[&file]);
    program.command(REPLACE);
    let [_, find, with] = program.panel();
    program.fill(find, "o");
    program.fill(with, "00");
    let replace_all = || program.press(445, 57);
    // Typing goes first, over the match that is selected, and nothing is replaced any more.
    replace_all();
    program.text("typed ");
    moment(300);
    program.command(SAVE);
    let text = format!("typed {}", &text[1..]);
    assert!(fs::read_to_string(&file).unwrap() == text);
    // As closing the tab does, and going to another one.
    replace_all();
    program.post(WM_COMMAND, CLOSE_TAB, 0);
    moment(300);
    if window_like(&program, w!("#32770")).is_some() {
        answer(&program, IDNO);
    }
    replace_all();
    program.command(REOPEN);
    replace_all();
    program.command(NEW);
    program.text("a note with o");
    replace_all();
    program.command(PREVIOUS_TAB);
    replace_all();
    program.command(UNDO);
    replace_all();
    program.command(FIND_NEXT);
    replace_all();
    replace_all();
    // The last one is left in peace.
    let expected = text.replace('o', "00");
    wait_for("the new text", || {
        moment(500);
        program.command(SAVE);
        (fs::read_to_string(&file).unwrap() == expected).then_some(())
    });
    program.check_picture("after replacing");
    program.close();
    assert_eq!(folder.kept(), ["a n00te with 00"]);
}

#[test]
fn text_that_does_not_come_from_keys() {
    let folder = Folder::new("other-text");
    let program = Program::start(&folder, &[]);
    const NO_CHARACTER: usize = 0xFFFF;
    // It says no, and the other program sends WM_CHAR instead.
    assert_eq!(program.send(WM_UNICHAR, NO_CHARACTER, 0), 0);
    program.send(WM_IME_CHAR, 0x3042, 0);
    moment(100);
    program.send(WM_IME_STARTCOMPOSITION, 0, 0);
    program.send(WM_IME_ENDCOMPOSITION, 0, 0);
    // Halves of a character that never come together.
    program.send(WM_CHAR, 0xD83D, 0);
    program.key(VK_LEFT);
    program.send(WM_CHAR, 0x61, 0);
    program.send(WM_CHAR, 0xDE00, 0);
    program.close();
    assert_eq!(folder.kept(), ["a\u{FFFD}あ"]);
}

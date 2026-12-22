//! Runs the program on a desktop of its own, so that no window shows up on the screen.
//! NOTEPAD_RS_PICTURES names a folder that gets pictures of the window.
#![cfg(windows)]

use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
        System::{ProcessStatus::*, StationsAndDesktops::*, Threading::*},
        UI::{Controls::EM_SETSEL, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

const NEW: usize = 100;
const SAVE: usize = 102;
const CLOSE_TAB: usize = 104;
const REOPEN: usize = 105;
const NEXT_TAB: usize = 106;
const UNDO: usize = 108;
const REDO: usize = 109;
const SELECT_ALL: usize = 114;
const FIND: usize = 116;
const REPLACE: usize = 117;
const FIND_NEXT: usize = 118;
const FIND_PREVIOUS: usize = 119;
const WORD_WRAP: usize = 120;
const ZOOM_IN: usize = 121;
const ZOOM_OUT: usize = 122;

static DESKTOP: OnceLock<usize> = OnceLock::new();

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("notepad-rs-window-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn kept(&self) -> Vec<String> {
        let entries = fs::read_dir(self.0.join("data"))
            .unwrap()
            .flatten()
            .map(|entry| entry.path());
        let texts = entries.filter(|path| path.extension().is_some_and(|e| e == "txt"));
        let mut texts: Vec<_> = texts.map(|path| fs::read_to_string(path).unwrap()).collect();
        texts.sort();
        texts
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Program {
    process: HANDLE,
    window: HWND,
    started: Duration,
}

fn launch(folder: &Folder, files: &[&Path]) -> (HANDLE, u32) {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let mut line = format!("\"{}\"", env!("CARGO_BIN_EXE_notepad-rs"));
    for file in files {
        line += &format!(" \"{}\"", file.display());
    }
    let mut variables: Vec<(String, String)> = std::env::vars().filter(|(name, _)| name != "NOTEPAD_RS_DATA").collect();
    variables.push(("NOTEPAD_RS_DATA".into(), folder.0.join("data").display().to_string()));
    let mut block: Vec<u16> = variables
        .iter()
        .flat_map(|(name, value)| wide(&format!("{name}={value}")))
        .collect();
    block.push(0);
    let (mut line, mut desktop) = (wide(&line), wide("notepad-rs-tests"));
    unsafe {
        // One handle for all tests: opening the desktop again may be denied.
        let desk = *DESKTOP.get_or_init(|| {
            let name = PCWSTR(desktop.as_ptr());
            CreateDesktopW(name, None, None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, None)
                .unwrap()
                .0 as usize
        });
        SetThreadDesktop(HDESK(desk as _)).unwrap();
        let info = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        CreateProcessW(
            None,
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT,
            Some(block.as_ptr().cast()),
            None,
            &info,
            &mut process,
        )
        .unwrap();
        let _ = CloseHandle(process.hThread);
        (process.hProcess, process.dwProcessId)
    }
}

fn window_of(id: u32) -> Option<HWND> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let (id, found) = unsafe { &mut *(found.0 as *mut (u32, Option<HWND>)) };
        let (mut owner, mut class) = (0, [0; 64]);
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut owner));
            let length = GetClassNameW(window, &mut class) as usize;
            let ours = String::from_utf16_lossy(&class[..length]).starts_with("notepad.rs-");
            if owner == *id && ours && IsWindowVisible(window).as_bool() {
                *found = Some(window);
            }
        }
        BOOL(found.is_none().into())
    }
    let mut found = (id, None);
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut found as isize));
    }
    found.1
}

/// All windows of the desktop, to understand a failure.
fn titles() -> Vec<String> {
    unsafe extern "system" fn each(window: HWND, all: LPARAM) -> BOOL {
        let mut text = [0; 200];
        let all = unsafe { &mut *(all.0 as *mut Vec<String>) };
        let length = unsafe { GetWindowTextW(window, &mut text) } as usize;
        all.push(String::from_utf16_lossy(&text[..length]));
        BOOL(1)
    }
    let mut all = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
    }
    all
}

impl Program {
    fn start(folder: &Folder, files: &[&Path]) -> Self {
        let clock = Instant::now();
        let (process, id) = launch(folder, files);
        loop {
            if let Some(window) = window_of(id) {
                let program = Self {
                    process,
                    window,
                    started: clock.elapsed(),
                };
                program.fit();
                return program;
            }
            if clock.elapsed() > Duration::from_secs(10) {
                let mut code = 0;
                unsafe {
                    let _ = GetExitCodeProcess(process, &mut code);
                    let _ = TerminateProcess(process, 1);
                }
                panic!("the window did not open, exit code {code:#x}, windows: {:?}", titles());
            }
            sleep(Duration::from_millis(1));
        }
    }

    /// Gives the inside of the window 900 x 600 pixels, the size of the pictures.
    fn fit(&self) {
        let (mut outside, mut inside) = (RECT::default(), RECT::default());
        unsafe {
            GetWindowRect(self.window, &mut outside).unwrap();
            GetClientRect(self.window, &mut inside).unwrap();
            let width = outside.right - outside.left - inside.right + 900;
            let height = outside.bottom - outside.top - inside.bottom + 600;
            SetWindowPos(
                self.window,
                None,
                0,
                0,
                width,
                height,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .unwrap();
        }
    }

    fn send(&self, message: u32, w: usize, l: isize) -> isize {
        let mut answer = 0;
        let (w, l) = (WPARAM(w), LPARAM(l));
        let sent =
            unsafe { SendMessageTimeoutW(self.window, message, w, l, SMTO_ABORTIFHUNG, 10_000, Some(&mut answer)) };
        assert!(sent.0 != 0, "the program stopped answering message {message:#x}");
        answer as isize
    }

    fn text(&self, text: &str) {
        for unit in text.encode_utf16() {
            self.send(WM_CHAR, unit.into(), 0);
        }
    }

    fn key(&self, key: VIRTUAL_KEY) {
        self.send(WM_KEYDOWN, key.0.into(), 0);
    }

    fn command(&self, command: usize) {
        self.send(WM_COMMAND, command, 0);
    }

    /// The panel to find, and its two fields.
    fn panel(&self) -> [HWND; 3] {
        unsafe {
            let panel = FindWindowExW(Some(self.window), None, w!("notepad.rs panel"), None).unwrap();
            let find = FindWindowExW(Some(panel), None, w!("EDIT"), None).unwrap();
            let other = FindWindowExW(Some(panel), Some(find), w!("EDIT"), None).unwrap();
            [panel, find, other]
        }
    }

    fn send_to(&self, window: HWND, message: u32, w: usize, l: isize) {
        Program {
            process: HANDLE::default(),
            window,
            started: Duration::ZERO,
        }
        .send(message, w, l);
    }

    fn fill(&self, field: HWND, text: &str) {
        self.send_to(field, EM_SETSEL, 0, -1);
        self.send_to(field, WM_CLEAR, 0, 0);
        for unit in text.encode_utf16() {
            self.send_to(field, WM_CHAR, unit.into(), 0);
        }
    }

    fn press(&self, x: i32, y: i32) {
        let at = (y << 16 | x) as isize;
        self.send_to(self.panel()[0], WM_LBUTTONDOWN, 0, at);
        self.send_to(self.panel()[0], WM_LBUTTONUP, 0, at);
    }

    fn mouse(&self, message: u32, x: i32, y: i32) {
        self.send(message, 0, (y << 16 | x & 0xFFFF) as isize);
    }

    /// Closes the window and waits for the end of the program.
    fn close(self) {
        self.send(WM_CLOSE, 0, 0);
        assert_eq!(unsafe { WaitForSingleObject(self.process, 10_000) }, WAIT_OBJECT_0);
        let mut code = 1;
        unsafe { GetExitCodeProcess(self.process, &mut code).unwrap() };
        assert_eq!(code, 0);
    }

    fn picture(&self) -> Vec<u32> {
        let (width, height) = (900, 600);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: 40,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let before = SelectObject(dc, bitmap.into());
            assert!(PrintWindow(self.window, dc, PRINT_WINDOW_FLAGS(1)).as_bool());
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), (width * height) as usize);
            let pixels = pixels.iter().map(|pixel| pixel & 0xFF_FFFF).collect();
            SelectObject(dc, before);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            pixels
        }
    }

    fn save_picture(&self, name: &str) {
        let Some(folder) = std::env::var_os("NOTEPAD_RS_PICTURES") else {
            return;
        };
        let mut file = b"P6 900 600 255\n".to_vec();
        for pixel in self.picture() {
            file.extend(&pixel.to_be_bytes()[1..]);
        }
        fs::write(Path::new(&folder).join(format!("{name}.ppm")), file).unwrap();
    }

    /// What was drawn in parts must be the same as drawing everything at once.
    fn check_picture(&self, when: &str) {
        // What the panel says comes from another thread, at its own time.
        let mut panel = RECT::default();
        unsafe {
            if let Ok(window) = FindWindowExW(Some(self.window), None, w!("notepad.rs panel"), None)
                && IsWindowVisible(window).as_bool()
            {
                GetWindowRect(window, &mut panel).unwrap();
                let mut corners = [
                    POINT {
                        x: panel.left,
                        y: panel.top,
                    },
                    POINT {
                        x: panel.right,
                        y: panel.bottom,
                    },
                ];
                MapWindowPoints(None, Some(self.window), &mut corners);
                (panel.left, panel.top) = (corners[0].x, corners[0].y);
                (panel.right, panel.bottom) = (corners[1].x, corners[1].y);
            }
        }
        let picture = || {
            let mut picture = self.picture();
            for y in panel.top..panel.bottom {
                picture[(y * 900 + panel.left) as usize..(y * 900 + panel.right) as usize].fill(0);
            }
            picture
        };
        let parts = picture();
        unsafe {
            let _ = InvalidateRect(Some(self.window), None, false);
        }
        let mut whole = picture();
        // The caret may have blinked in between. In its next turn it is the same again, and what
        // was left behind by mistake is not.
        let clock = Instant::now();
        while whole != parts && clock.elapsed() < Duration::from_millis(1500) {
            sleep(Duration::from_millis(50));
            whole = picture();
        }
        let wrong: Vec<_> = (0..whole.len()).filter(|n| parts[*n] != whole[*n]).collect();
        if let (Some(first), Some(last)) = (wrong.first(), wrong.last()) {
            let columns = wrong.iter().map(|n| n % 900);
            let (left, right) = (columns.clone().min().unwrap(), columns.max().unwrap());
            panic!(
                "{when}: {} pixels differ, x {left}-{right}, y {}-{}",
                wrong.len(),
                first / 900,
                last / 900
            );
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        unsafe {
            if self.process.is_invalid() {
                return;
            }
            // Only does something when a test failed half way.
            let _ = TerminateProcess(self.process, 1);
            let _ = CloseHandle(self.process);
        }
    }
}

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

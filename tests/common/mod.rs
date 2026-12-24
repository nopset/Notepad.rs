//! Runs the program on a desktop of its own, so that no window shows up on the screen.
//! NOTEPAD_RS_PICTURES names a folder that gets pictures of the window.
#![allow(dead_code)]

use std::{
    ffi::OsString,
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::OnceLock,
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{JobObjects::*, ProcessStatus::*, StationsAndDesktops::*, Threading::*},
        UI::{Controls::EM_SETSEL, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

pub const NEW: usize = 100;
pub const OPEN: usize = 101;
pub const SAVE: usize = 102;
pub const SAVE_AS: usize = 103;
pub const CLOSE_TAB: usize = 104;
pub const REOPEN: usize = 105;
pub const NEXT_TAB: usize = 106;
pub const PREVIOUS_TAB: usize = 107;
pub const UNDO: usize = 108;
pub const REDO: usize = 109;
pub const CUT: usize = 110;
pub const COPY: usize = 111;
pub const PASTE: usize = 112;
pub const SELECT_ALL: usize = 114;
pub const FIND: usize = 116;
pub const REPLACE: usize = 117;
pub const FIND_NEXT: usize = 118;
pub const FIND_PREVIOUS: usize = 119;
pub const WORD_WRAP: usize = 120;
pub const ZOOM_IN: usize = 121;
pub const ZOOM_OUT: usize = 122;
pub const MOVE_TAB_LEFT: usize = 125;
pub const MOVE_TAB_RIGHT: usize = 126;
pub const FONT: usize = 127;
pub const UPDATE: usize = 128;

pub static DESKTOP: OnceLock<usize> = OnceLock::new();

pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("notepad-rs-window-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    /// Lines of all lengths, with tabs, accents and emoji, and one that is very long.
    pub fn long_file(&self) -> PathBuf {
        let mut text = String::new();
        for n in 0..300 {
            let words = "ação e reação, the quick brown fox 😀 ".repeat(n % 7);
            text += &format!("{n}\t{words}\r\n");
        }
        text += &"x".repeat(10_000);
        self.file("long.txt", text.as_bytes())
    }

    /// The texts that are kept in the folder of the program.
    pub fn kept(&self) -> Vec<String> {
        let entries = fs::read_dir(self.0.join("data")).into_iter().flatten().flatten();
        let texts = entries
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "txt"));
        let mut texts: Vec<_> = texts.filter_map(|path| fs::read_to_string(path).ok()).collect();
        texts.sort();
        texts
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Program {
    pub process: HANDLE,
    pub window: HWND,
    pub started: Duration,
}

pub fn launch(folder: &Folder, files: &[&Path]) -> (HANDLE, u32) {
    launch_with(folder, files, &[])
}

/// With more environment variables.
pub fn launch_with(folder: &Folder, files: &[&Path], more: &[(&str, &str)]) -> (HANDLE, u32) {
    launch_program(Path::new(env!("CARGO_BIN_EXE_notepad-rs")), folder, files, more)
}

pub fn launch_program(program: &Path, folder: &Folder, files: &[&Path], more: &[(&str, &str)]) -> (HANDLE, u32) {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let mut line = OsString::from(format!("\"{}\"", program.display()));
    for file in files {
        line.push(" \"");
        line.push(file);
        // A bar before the quote would make the quote part of the name.
        if file.to_string_lossy().ends_with('\\') {
            line.push("\\");
        }
        line.push("\"");
    }
    let mut line: Vec<u16> = line.encode_wide().chain([0]).collect();
    let mut variables: Vec<(String, String)> = std::env::vars().filter(|(name, _)| name != "NOTEPAD_RS_DATA").collect();
    variables.push(("NOTEPAD_RS_DATA".into(), folder.0.join("data").display().to_string()));
    variables.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));
    let mut block: Vec<u16> = variables
        .iter()
        .flat_map(|(name, value)| wide(&format!("{name}={value}")))
        .collect();
    block.push(0);
    // Other tests that run at the same time would take the keyboard from the windows of these.
    let mut desktop = wide(&format!("notepad-rs-tests-{}", std::process::id()));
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

pub fn window_of(id: u32) -> Option<HWND> {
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
pub fn titles() -> Vec<String> {
    unsafe extern "system" fn each(window: HWND, all: LPARAM) -> BOOL {
        let mut text = [0; 200];
        let all = unsafe { &mut *(all.0 as *mut Vec<String>) };
        let mut class = [0; 100];
        let length = unsafe { GetWindowTextW(window, &mut text) } as usize;
        let name = unsafe { GetClassNameW(window, &mut class) } as usize;
        all.push(format!(
            "{} ({}, visible {})",
            String::from_utf16_lossy(&text[..length]),
            String::from_utf16_lossy(&class[..name]),
            unsafe { IsWindowVisible(window) }.as_bool()
        ));
        BOOL(1)
    }
    let mut all = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
    }
    all
}

/// Opens files as Windows does while the program is open: with another start, which ends by itself.
pub fn give(folder: &Folder, files: &[&Path]) {
    let (second, _) = launch(folder, files);
    let end = unsafe { WaitForSingleObject(second, 10_000) };
    assert_eq!(end, WAIT_OBJECT_0, "{files:?}");
}

impl Program {
    pub fn start(folder: &Folder, files: &[&Path]) -> Self {
        Self::start_with(folder, files, &[])
    }

    pub fn start_with(folder: &Folder, files: &[&Path], more: &[(&str, &str)]) -> Self {
        let clock = Instant::now();
        let (process, id) = launch_with(folder, files, more);
        loop {
            if let Some(window) = window_of(id) {
                let program = Self {
                    process,
                    window,
                    started: clock.elapsed(),
                };
                program.keep_what_is_drawn();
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

    /// The program can have this much memory and no more, as when others took the rest.
    pub fn start_with_memory(folder: &Folder, files: &[&Path], megabytes: usize) -> Self {
        let program = Self::start_with(folder, files, &[("NOTEPAD_RS_MEMORY", &megabytes.to_string())]);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            ProcessMemoryLimit: megabytes << 20,
            ..Default::default()
        };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        unsafe {
            let job = CreateJobObjectW(None, None).unwrap();
            let (kind, size) = (JobObjectExtendedLimitInformation, size_of_val(&limits) as u32);
            SetInformationJobObject(job, kind, (&raw const limits).cast(), size).unwrap();
            AssignProcessToJobObject(job, program.process).unwrap();
        }
        program
    }

    /// On a desktop that is not seen, Windows forgets what is drawn, except in layered windows.
    fn keep_what_is_drawn(&self) {
        unsafe {
            let style = GetWindowLongPtrW(self.window, GWL_EXSTYLE) | WS_EX_LAYERED.0 as isize;
            SetWindowLongPtrW(self.window, GWL_EXSTYLE, style);
            SetLayeredWindowAttributes(self.window, COLORREF(0), 255, LWA_ALPHA).unwrap();
        }
    }

    /// Gives the inside of the window 900 x 600 pixels, the size of the pictures.
    pub fn fit(&self) {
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

    pub fn send(&self, message: u32, w: usize, l: isize) -> isize {
        let mut answer = 0;
        let (w, l) = (WPARAM(w), LPARAM(l));
        let sent =
            unsafe { SendMessageTimeoutW(self.window, message, w, l, SMTO_ABORTIFHUNG, 10_000, Some(&mut answer)) };
        if sent.0 == 0 {
            let error = unsafe { GetLastError() };
            let mut code = 0;
            let _ = unsafe { GetExitCodeProcess(self.process, &mut code) };
            // It waits for an answer to its menu, or to a question.
            let open = [w!("#32768"), w!("#32770")].map(|class| window_like(self, class).is_some());
            panic!(
                "the program stopped answering message {message:#x} with {w:?} {l:?}, exit code {code:#x}, {error:?}, \
                 menu and question open: {open:?}"
            );
        }
        answer as isize
    }

    pub fn text(&self, text: &str) {
        for unit in text.encode_utf16() {
            self.send(WM_CHAR, unit.into(), 0);
        }
    }

    pub fn key(&self, key: VIRTUAL_KEY) {
        self.send(WM_KEYDOWN, key.0.into(), 0);
    }

    /// Presses a key as the keyboard does, with the ones that are held. The message goes through
    /// the queue of the program to the window that has the focus there.
    pub fn stroke(&self, held: &[VIRTUAL_KEY], key: VIRTUAL_KEY) {
        unsafe {
            let ours = GetCurrentThreadId();
            let theirs = GetWindowThreadProcessId(self.window, None);
            AttachThreadInput(ours, theirs, true).unwrap();
            let mut state = [0u8; 256];
            for held in held {
                state[held.0 as usize] = 0x80;
            }
            SetKeyboardState(&state).unwrap();
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            GetGUIThreadInfo(theirs, &mut info).unwrap();
            let to = if info.hwndFocus.is_invalid() {
                self.window
            } else {
                info.hwndFocus
            };
            let alt = held.contains(&VK_MENU) && !held.contains(&VK_CONTROL);
            let message = if alt { WM_SYSKEYDOWN } else { WM_KEYDOWN };
            let code = (MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_VSC) << 16 | 1 | u32::from(alt) << 29) as isize;
            PostMessageW(Some(to), message, WPARAM(key.0.into()), LPARAM(code)).unwrap();
            // Time for the key, and for the character that it posts after it.
            sleep(Duration::from_millis(60));
            self.send(WM_NULL, 0, 0);
            SetKeyboardState(&[0; 256]).unwrap();
            let _ = AttachThreadInput(ours, theirs, false);
        }
    }

    pub fn type_keys(&self, text: &str) {
        for c in text.chars() {
            self.stroke(&[], VIRTUAL_KEY(c.to_ascii_uppercase() as u16));
        }
    }

    pub fn size(&self) -> (i32, i32) {
        let mut inside = RECT::default();
        unsafe { GetClientRect(self.window, &mut inside).unwrap() };
        (inside.right, inside.bottom)
    }

    pub fn post(&self, message: u32, w: usize, l: isize) {
        unsafe { PostMessageW(Some(self.window), message, WPARAM(w), LPARAM(l)).unwrap() };
    }

    pub fn command(&self, command: usize) {
        self.send(WM_COMMAND, command, 0);
    }

    /// Closes the active tab when its text is not saved, and answers the question about it. The
    /// answer is the question.
    pub fn close_unsaved(&self, button: MESSAGEBOX_RESULT) -> String {
        self.post(WM_COMMAND, CLOSE_TAB, 0);
        let question = answer(self, button);
        self.send(WM_NULL, 0, 0);
        question
    }

    /// The panel to find, and its two fields.
    pub fn panel(&self) -> [HWND; 3] {
        unsafe {
            let panel = FindWindowExW(Some(self.window), None, w!("notepad.rs panel"), None).unwrap();
            let find = FindWindowExW(Some(panel), None, w!("EDIT"), None).unwrap();
            let other = FindWindowExW(Some(panel), Some(find), w!("EDIT"), None).unwrap();
            [panel, find, other]
        }
    }

    /// The panel to choose the font, while it is open.
    pub fn fonts(&self) -> Option<HWND> {
        unsafe { FindWindowExW(Some(self.window), None, w!("notepad.rs fonts"), None).ok() }
    }

    pub fn send_to(&self, window: HWND, message: u32, w: usize, l: isize) {
        Program {
            process: HANDLE::default(),
            window,
            started: Duration::ZERO,
        }
        .send(message, w, l);
    }

    pub fn fill(&self, field: HWND, text: &str) {
        self.send_to(field, EM_SETSEL, 0, -1);
        self.send_to(field, WM_CLEAR, 0, 0);
        for unit in text.encode_utf16() {
            self.send_to(field, WM_CHAR, unit.into(), 0);
        }
    }

    pub fn press(&self, x: i32, y: i32) {
        let at = (y << 16 | x) as isize;
        self.send_to(self.panel()[0], WM_LBUTTONDOWN, 0, at);
        self.send_to(self.panel()[0], WM_LBUTTONUP, 0, at);
    }

    pub fn mouse(&self, message: u32, x: i32, y: i32) {
        self.send(message, 0, (y << 16 | x & 0xFFFF) as isize);
    }

    pub fn click(&self, x: i32, y: i32) {
        self.mouse(WM_LBUTTONDOWN, x, y);
        self.mouse(WM_LBUTTONUP, x, y);
    }

    /// Holds what is at one point and takes it to another, without letting it go.
    pub fn hold(&self, from: (i32, i32), to: (i32, i32)) {
        self.mouse(WM_LBUTTONDOWN, from.0, from.1);
        for step in 1..=5 {
            let part = |from: i32, to: i32| from + (to - from) * step / 5;
            self.mouse(WM_MOUSEMOVE, part(from.0, to.0), part(from.1, to.1));
        }
    }

    pub fn drag(&self, from: (i32, i32), to: (i32, i32)) {
        self.hold(from, to);
        self.mouse(WM_LBUTTONUP, to.0, to.1);
    }

    pub fn double_click(&self, x: i32, y: i32) {
        // A message that is sent has the time of the last one that was posted.
        self.post(WM_NULL, 0, 0);
        sleep(Duration::from_millis(30));
        self.click(x, y);
        self.click(x, y);
    }

    /// Closes the window and waits for the end of the program.
    pub fn close(self) {
        self.send(WM_CLOSE, 0, 0);
        assert_eq!(unsafe { WaitForSingleObject(self.process, 10_000) }, WAIT_OBJECT_0);
        let mut code = 1;
        unsafe { GetExitCodeProcess(self.process, &mut code).unwrap() };
        assert_eq!(code, 0);
    }

    /// What is in the window, without asking the program to draw it again.
    pub fn picture(&self) -> Vec<u32> {
        let (width, height) = self.size();
        // It may be in the middle of something, and what it marks then is drawn at its own time.
        wait_for("the drawing", || unsafe {
            self.send(WM_NULL, 0, 0);
            let _ = RedrawWindow(Some(self.window), None, None, RDW_UPDATENOW | RDW_ALLCHILDREN);
            (!GetUpdateRect(self.window, None, false).as_bool()).then_some(())
        });
        self.send(WM_NULL, 0, 0);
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
            // From the window itself, with the panel. What Windows composes of it comes later, and
            // is something else while a window grows or shrinks.
            let from = GetDCEx(Some(self.window), None, DCX_CACHE);
            BitBlt(dc, 0, 0, width, height, Some(from), 0, 0, SRCCOPY).unwrap();
            ReleaseDC(Some(self.window), from);
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), (width * height) as usize);
            let pixels = pixels.iter().map(|pixel| pixel & 0xFF_FFFF).collect();
            SelectObject(dc, before);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            pixels
        }
    }

    /// Moves, edits, scrolls and selects, and looks at the picture after each step.
    pub fn random_steps(&self, first_seed: u32, steps: usize) {
        if first_seed.is_multiple_of(2) {
            self.command(REPLACE);
            self.fill(self.panel()[1], "FOX");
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
        for step in 0..steps {
            let (x, y) = (random(860) as i32, 50 + random(520) as i32);
            let action = random(15);
            match action {
                0..=3 => self.key(keys[random(keys.len() as u32) as usize]),
                4 => self.text("w"),
                5 => self.text("\r"),
                6 => self.text("a longer piece of text that may wrap the line "),
                7 => {
                    let delta = [120i32, -120, -360, 40][random(4) as usize];
                    self.send(WM_MOUSEWHEEL, (delta << 16) as u32 as usize, 0);
                }
                8 => self.command(if random(3) == 0 { REDO } else { UNDO }),
                9 => {
                    self.mouse(WM_LBUTTONDOWN, x, y);
                    self.mouse(WM_MOUSEMOVE, random(860) as i32, 50 + random(520) as i32);
                    self.mouse(WM_LBUTTONUP, x, y);
                }
                10 => {
                    self.click(x, y);
                }
                12 => self.command([FIND_NEXT, FIND_PREVIOUS, FIND][random(3) as usize]),
                13 => self.command([ZOOM_IN, ZOOM_OUT, WORD_WRAP][random(3) as usize]),
                14 => {
                    let delta = [120i32, 360, -120][random(3) as usize];
                    self.send(WM_MOUSEHWHEEL, (delta << 16) as u32 as usize, 0);
                }
                _ if step % 5 == 0 => self.command(SELECT_ALL),
                // Several changes before anything is drawn.
                _ => {
                    self.key(VK_DOWN);
                    self.send(WM_MOUSEWHEEL, (-120i32 << 16) as u32 as usize, 0);
                    self.text("z");
                }
            }
            done.push(action);
            let last = &done[done.len().saturating_sub(4)..];
            self.check_picture(&format!("step {step}, after {last:?}"));
            // Typing over everything would leave nothing to test.
            if step % 5 == 0 && action == 11 {
                self.key(VK_LEFT);
            }
        }
    }

    pub fn save_picture(&self, name: &str) {
        save(name, &self.picture(), self.size());
    }

    /// Whether the window looks as in a picture, in some turn of the caret.
    pub fn looks_like(&self, before: &[u32]) -> bool {
        let clock = Instant::now();
        while clock.elapsed() < Duration::from_millis(1500) {
            let now = self.picture();
            let wrong: Vec<_> = (0..now.len()).filter(|n| now[*n] != before[*n]).collect();
            if wrong.is_empty() || is_rounding(&now, before, &wrong, self.size().0 as usize).0 {
                return true;
            }
            sleep(Duration::from_millis(50));
        }
        false
    }

    /// What was drawn in parts must be the same as drawing everything at once.
    pub fn check_picture(&self, when: &str) {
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
        let (row, height) = self.size();
        let picture = || {
            let mut picture = self.picture();
            // With a large scale, it may be larger than the window.
            for y in panel.top..panel.bottom.min(height) {
                let (left, right) = (panel.left.clamp(0, row), panel.right.clamp(0, row));
                picture[(y * row + left) as usize..(y * row + right) as usize].fill(0);
            }
            picture
        };
        let parts = picture();
        unsafe {
            let _ = RedrawWindow(Some(self.window), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
        let compare = |whole: &[u32]| (0..whole.len()).filter(|n| parts[*n] != whole[*n]).collect();
        let mut whole = picture();
        let mut wrong: Vec<usize> = compare(&whole);
        // The caret may have blinked in between. In its next turn it is the same again, and what
        // was left behind by mistake is not.
        let clock = Instant::now();
        while !wrong.is_empty() && clock.elapsed() < Duration::from_millis(1500) {
            sleep(Duration::from_millis(50));
            let next = picture();
            let less = compare(&next);
            if less.len() < wrong.len() {
                (whole, wrong) = (next, less);
            }
        }
        if let (Some(first), Some(last)) = (wrong.first(), wrong.last()) {
            let row = row as usize;
            save("failed-parts", &parts, self.size());
            save("failed-whole", &whole, self.size());
            let columns = wrong.iter().map(|n| n % row);
            let (left, right) = (columns.clone().min().unwrap(), columns.max().unwrap());
            let (rounding, far, together) = is_rounding(&parts, &whole, &wrong, row);
            if rounding {
                println!("rounding: {} pixels by up to {far}, {together} together", wrong.len());
                return;
            }
            panic!(
                "{when}: {} pixels differ by up to {far}, {together} together, x {left}-{right}, y {}-{}",
                wrong.len(),
                first / row,
                last / row
            );
        }
    }
}

/// Windows keeps the letters that it has drawn, and uses them again at places that differ by a small
/// part of a pixel. Then some of their edges are a little lighter or darker than before. A mistake
/// of the program is larger, or has more pixels together. Also gives the largest difference of a
/// color, and the most wrong pixels that are near each other.
fn is_rounding(one: &[u32], other: &[u32], wrong: &[usize], row: usize) -> (bool, i32, usize) {
    let near = |a: usize, b: usize| (a % row).abs_diff(b % row) <= 4 && (a / row).abs_diff(b / row) <= 4;
    let around = |n: usize| wrong.iter().filter(|other| near(n, **other)).count();
    let color = |pixel: u32, shift: u32| (pixel >> shift & 0xFF) as i32;
    let far = |n: usize, shift: u32| (color(one[n], shift) - color(other[n], shift)).abs();
    let most = wrong.iter().flat_map(|n| [0, 8, 16].map(|shift| far(*n, shift)));
    // Counting takes long when much is wrong.
    let together = wrong.iter().take(2000).map(|n| around(*n));
    let (far, together) = (most.max().unwrap_or(0), together.max().unwrap_or(0));
    let faint = far <= 64 && together <= 40 || far <= 80 && together <= 12;
    // With a new font size it may be the whole page.
    let most = one.len() / if far <= 32 { 50 } else { 500 };
    (wrong.len() <= most && faint, far, together)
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

/// Asks again until there is an answer.
pub fn wait_for<T>(what: &str, ask: impl Fn() -> Option<T>) -> T {
    let clock = Instant::now();
    loop {
        if let Some(answer) = ask() {
            return answer;
        }
        assert!(
            clock.elapsed() < Duration::from_secs(20),
            "{what} did not come, windows: {:?}",
            titles()
        );
        sleep(Duration::from_millis(20));
    }
}

/// The visible window of a class that belongs to the same program.
pub fn window_like(program: &Program, class: PCWSTR) -> Option<HWND> {
    let mut last = None;
    unsafe {
        let ours = GetWindowThreadProcessId(program.window, None);
        while let Ok(window) = FindWindowExW(None, last, class, None) {
            if GetWindowThreadProcessId(window, None) == ours && IsWindowVisible(window).as_bool() {
                return Some(window);
            }
            last = Some(window);
        }
    }
    None
}

fn save(name: &str, picture: &[u32], (width, height): (i32, i32)) {
    let Some(folder) = std::env::var_os("NOTEPAD_RS_PICTURES") else {
        return;
    };
    let mut file = format!("P6 {width} {height} 255\n").into_bytes();
    for pixel in picture {
        file.extend(&pixel.to_be_bytes()[1..]);
    }
    fs::write(Path::new(&folder).join(format!("{name}.ppm")), file).unwrap();
}

/// Answers a question of the program, and gives its text.
pub fn answer(program: &Program, button: MESSAGEBOX_RESULT) -> String {
    let dialog = wait_for("the question", || window_like(program, w!("#32770")));
    let mut text = [0; 4000];
    unsafe {
        let label = GetDlgItem(Some(dialog), 0xFFFF).unwrap();
        let length = SendMessageW(
            label,
            WM_GETTEXT,
            Some(WPARAM(4000)),
            Some(LPARAM(text.as_mut_ptr() as isize)),
        )
        .0;
        // The only button of a message has another number, but closing it is the same.
        let message = if button == IDOK { WM_CLOSE } else { WM_COMMAND };
        PostMessageW(Some(dialog), message, WPARAM(button.0 as usize), LPARAM(0)).unwrap();
        wait_for("the end of the question", || {
            (!IsWindow(Some(dialog)).as_bool()).then_some(())
        });
        String::from_utf16_lossy(&text[..length as usize])
    }
}

pub fn title(program: &Program) -> String {
    let mut title = [0; 300];
    let length = unsafe { GetWindowTextW(program.window, &mut title) } as usize;
    String::from_utf16_lossy(&title[..length])
}

pub fn memory(program: &Program) -> f64 {
    let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&memory) as u32;
    unsafe { GetProcessMemoryInfo(program.process, (&raw mut memory).cast(), size).unwrap() };
    memory.PrivateUsage as f64 / 1048576.0
}

/// The field for the name in a dialog of Windows.
pub fn name_field(dialog: HWND) -> Option<HWND> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let mut class = [0; 32];
        unsafe {
            let length = GetClassNameW(window, &mut class) as usize;
            let id = GetDlgCtrlID(window);
            if String::from_utf16_lossy(&class[..length]) == "Edit" && [1001, 1148].contains(&id) {
                *(found.0 as *mut Option<HWND>) = Some(window);
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut found = None;
    unsafe {
        let _ = EnumChildWindows(Some(dialog), Some(each), LPARAM(&raw mut found as isize));
    }
    found
}

pub struct Random(pub u32);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) as usize % limit
    }
}

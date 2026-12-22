//! Runs the program on a desktop of its own, so that no window shows up on the screen.
//! NOTEPAD_RS_PICTURES names a folder that gets pictures of the window.
#![allow(dead_code)]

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
        System::{StationsAndDesktops::*, Threading::*},
        UI::{Controls::EM_SETSEL, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

pub const NEW: usize = 100;
pub const OPEN: usize = 101;
pub const SAVE: usize = 102;
pub const CLOSE_TAB: usize = 104;
pub const REOPEN: usize = 105;
pub const NEXT_TAB: usize = 106;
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

    pub fn kept(&self) -> Vec<String> {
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
    let mut line = format!("\"{}\"", program.display());
    for file in files {
        line += &format!(" \"{}\"", file.display());
    }
    let mut variables: Vec<(String, String)> = std::env::vars().filter(|(name, _)| name != "NOTEPAD_RS_DATA").collect();
    variables.push(("NOTEPAD_RS_DATA".into(), folder.0.join("data").display().to_string()));
    variables.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));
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
            panic!("the program stopped answering message {message:#x}, exit code {code:#x}, {error:?}");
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

    /// The panel to find, and its two fields.
    pub fn panel(&self) -> [HWND; 3] {
        unsafe {
            let panel = FindWindowExW(Some(self.window), None, w!("notepad.rs panel"), None).unwrap();
            let find = FindWindowExW(Some(panel), None, w!("EDIT"), None).unwrap();
            let other = FindWindowExW(Some(panel), Some(find), w!("EDIT"), None).unwrap();
            [panel, find, other]
        }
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

    /// Closes the window and waits for the end of the program.
    pub fn close(self) {
        self.send(WM_CLOSE, 0, 0);
        assert_eq!(unsafe { WaitForSingleObject(self.process, 10_000) }, WAIT_OBJECT_0);
        let mut code = 1;
        unsafe { GetExitCodeProcess(self.process, &mut code).unwrap() };
        assert_eq!(code, 0);
    }

    pub fn picture(&self) -> Vec<u32> {
        let (width, height) = self.size();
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

    pub fn save_picture(&self, name: &str) {
        save(name, &self.picture(), self.size());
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
        let row = self.size().0;
        let picture = || {
            let mut picture = self.picture();
            for y in panel.top..panel.bottom {
                picture[(y * row + panel.left) as usize..(y * row + panel.right) as usize].fill(0);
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
            let row = row as usize;
            save("failed-parts", &parts, self.size());
            save("failed-whole", &whole, self.size());
            let columns = wrong.iter().map(|n| n % row);
            let (left, right) = (columns.clone().min().unwrap(), columns.max().unwrap());
            panic!(
                "{when}: {} pixels differ, x {left}-{right}, y {}-{}",
                wrong.len(),
                first / row,
                last / row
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

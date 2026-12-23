//! Measures this program and others by what the screen shows, with keys sent as a keyboard sends
//! them. It opens windows on the screen, and nobody can use the computer meanwhile: moving to
//! another window stops it.
//!
//! NOTEPAD_RS_SCREEN names a file with one program per line, with these parts between tabs:
//!   name, path of the program, folder with its state or -, beginning of the paths of its processes
//! The state goes back to how it was before every start, so each such folder must have a file
//! called measured-by-notepad-rs in it, to show that it is not the one somebody uses.
//! NOTEPAD_RS_ROUNDS is how many times each start is measured, 7 if it is not there.
//!
//! cargo test --release --test screen -- --ignored --nocapture
#![cfg(windows)]

use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread::{self, sleep},
    time::{Duration, Instant, SystemTime},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Direct3D::*, Direct3D11::*, Dxgi::Common::*, Dxgi::*, Gdi::*},
        System::{
            Diagnostics::ToolHelp::*, LibraryLoader::GetModuleHandleW, Performance::*, Power::*, ProcessStatus::*,
            Threading::*,
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

const MARKER: &str = "measured-by-notepad-rs";
/// Where every window goes, in pixels.
const PLACE: RECT = RECT {
    left: 200,
    top: 150,
    right: 1500,
    bottom: 1050,
};
const COVER: u32 = 0x00A0_5A00;

fn ticks() -> i64 {
    let mut now = 0;
    unsafe { QueryPerformanceCounter(&mut now).unwrap() };
    now
}

fn ms(ticks: i64) -> f64 {
    let mut second = 0;
    unsafe { QueryPerformanceFrequency(&mut second).unwrap() };
    ticks as f64 * 1e3 / second as f64
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

// The screen

/// Gives each picture that the screen shows, with the time when it was shown.
struct Screen {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    copies: IDXGIOutputDuplication,
    /// Windows gives a picture only when something changes.
    last: RefCell<Option<ID3D11Texture2D>>,
}

/// A part of the screen, as rows of 32-bit pixels.
#[derive(Clone)]
struct Picture {
    width: usize,
    pixels: Vec<u32>,
}

impl Screen {
    fn new() -> Result<Self> {
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.unwrap();
            let adapter = device.cast::<IDXGIDevice>()?.GetAdapter()?;
            // The main screen starts at 0, 0.
            let mut n = 0;
            loop {
                let output = adapter.EnumOutputs(n)?;
                let place = output.GetDesc()?.DesktopCoordinates;
                if (place.left, place.top) == (0, 0) {
                    let copies = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
                    return Ok(Self {
                        device,
                        context: context.unwrap(),
                        copies,
                        last: RefCell::default(),
                    });
                }
                n += 1;
            }
        }
    }

    /// The next picture of an area and when it was shown. None if nothing changed for so long.
    fn next(&self, area: RECT, wait: Duration) -> Option<(i64, Picture)> {
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now()).as_millis() as u32;
            let (mut info, mut resource) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            unsafe {
                match self.copies.AcquireNextFrame(left, &mut info, &mut resource) {
                    Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return None,
                    result => result.expect("the screen was locked or changed"),
                }
                // Zero when only the pointer moved.
                let shown = info.LastPresentTime;
                let picture = (shown != 0).then(|| {
                    let whole = resource.unwrap().cast().unwrap();
                    self.remember(&whole);
                    self.read(&whole, area)
                });
                self.copies.ReleaseFrame().unwrap();
                if let Some(picture) = picture {
                    return Some((shown, picture));
                }
            }
            if left == 0 {
                return None;
            }
        }
    }

    unsafe fn remember(&self, whole: &ID3D11Texture2D) {
        let mut last = self.last.borrow_mut();
        unsafe {
            if last.is_none() {
                let mut kind = D3D11_TEXTURE2D_DESC::default();
                whole.GetDesc(&mut kind);
                kind.MiscFlags = 0;
                self.device.CreateTexture2D(&kind, None, Some(&mut *last)).unwrap();
            }
            self.context.CopyResource(last.as_ref().unwrap(), whole);
        }
    }

    unsafe fn read(&self, whole: &ID3D11Texture2D, area: RECT) -> Picture {
        unsafe {
            let mut kind = D3D11_TEXTURE2D_DESC::default();
            whole.GetDesc(&mut kind);
            let (width, height) = ((area.right - area.left) as u32, (area.bottom - area.top) as u32);
            assert!(
                area.right as u32 <= kind.Width && area.bottom as u32 <= kind.Height,
                "the screen is too small"
            );
            assert_eq!(
                kind.Format, DXGI_FORMAT_B8G8R8A8_UNORM,
                "unexpected colors of the screen"
            );
            let kind = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut part = None;
            self.device.CreateTexture2D(&kind, None, Some(&mut part)).unwrap();
            let part = part.unwrap();
            let from = D3D11_BOX {
                left: area.left as u32,
                top: area.top as u32,
                front: 0,
                right: area.right as u32,
                bottom: area.bottom as u32,
                back: 1,
            };
            self.context
                .CopySubresourceRegion(&part, 0, 0, 0, 0, whole, 0, Some(&from));
            let mut data = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&part, 0, D3D11_MAP_READ, 0, Some(&mut data)).unwrap();
            let mut pixels = Vec::with_capacity((width * height) as usize);
            for row in 0..height as usize {
                let row = data.pData.cast::<u8>().add(row * data.RowPitch as usize).cast::<u32>();
                pixels.extend_from_slice(std::slice::from_raw_parts(row, width as usize));
            }
            self.context.Unmap(&part, 0);
            Picture {
                width: width as usize,
                pixels,
            }
        }
    }

    /// Waits until nothing larger than a caret changes, and gives how it looks then.
    fn settled(&self, area: RECT, quiet: Duration) -> Picture {
        let began = Instant::now();
        let mut last = self
            .last
            .borrow()
            .as_ref()
            .map(|whole| unsafe { self.read(whole, area) });
        let mut since = Instant::now();
        while since.elapsed() < quiet || last.is_none() {
            assert!(
                began.elapsed() < Duration::from_secs(60),
                "the window never stops changing"
            );
            if let Some((_, now)) = self.next(area, Duration::from_millis(100))
                && last.as_ref().is_none_or(|last| last.different(&now) > 0.0005)
            {
                since = Instant::now();
                last = Some(now);
            }
        }
        last.unwrap()
    }
}

fn far(a: u32, b: u32) -> bool {
    [0, 8, 16]
        .iter()
        .any(|at| ((a >> at) & 255).abs_diff((b >> at) & 255) > 12)
}

impl Picture {
    /// The part of the pixels that is not the same, from 0 to 1.
    fn different(&self, other: &Self) -> f64 {
        let all = self.pixels.iter().zip(&other.pixels);
        all.filter(|(a, b)| a != b && far(**a, **b)).count() as f64 / self.pixels.len() as f64
    }

    /// True when a letter appeared: something wider than a caret changed.
    fn letter(&self, other: &Self) -> bool {
        let mut columns = vec![0; self.width];
        for (n, (a, b)) in self.pixels.iter().zip(&other.pixels).enumerate() {
            if a != b && far(*a, *b) {
                columns[n % self.width] += 1;
            }
        }
        // A caret has up to 3 columns, before and after it moves.
        columns.iter().filter(|column| **column > 0).count() >= 7
    }
}

// The cover, a window that hides the rest of the screen and starts the programs in front

fn cover() -> HWND {
    unsafe extern "system" fn receive(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(window, message, w, l) }
    }
    let (send, made) = mpsc::channel();
    thread::spawn(move || unsafe {
        let module = GetModuleHandleW(None).unwrap();
        let kind = WNDCLASSW {
            lpfnWndProc: Some(receive),
            hInstance: module.into(),
            hbrBackground: CreateSolidBrush(COLORREF(COVER)),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap(),
            lpszClassName: w!("notepad-rs-cover"),
            ..Default::default()
        };
        RegisterClassW(&kind);
        let (width, height) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            kind.lpszClassName,
            w!("Measuring"),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            width,
            height,
            None,
            None,
            Some(module.into()),
            None,
        )
        .unwrap();
        send.send(window.0 as usize).unwrap();
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    });
    HWND(made.recv().unwrap() as _)
}

fn key(code: VIRTUAL_KEY, up: bool) -> INPUT {
    let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    if code == VK_END {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                wScan: unsafe { MapVirtualKeyW(code.0.into(), MAPVK_VK_TO_VSC) } as u16,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

fn press(keys: &[INPUT]) {
    let sent = unsafe { SendInput(keys, size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, keys.len(), "Windows did not take the keys");
}

fn to_front(window: HWND) {
    for _ in 0..50 {
        unsafe {
            if GetForegroundWindow() == window {
                return;
            }
            // Windows lets a program come to the front after a key.
            press(&[key(VK_MENU, false), key(VK_MENU, true)]);
            let _ = SetForegroundWindow(window);
        }
        sleep(Duration::from_millis(20));
    }
    panic!("the window does not come to the front");
}

// The programs

struct Tested {
    name: String,
    path: PathBuf,
    state: Option<PathBuf>,
    /// Lower case.
    processes: String,
    /// The files of the state: time and content.
    kept: HashMap<PathBuf, (SystemTime, Vec<u8>)>,
    /// How it looks when it is ready: with nothing, with each file, and at the end of the largest.
    looks: Vec<Picture>,
    end: Option<Picture>,
}

fn files_in(folder: &Path, all: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap().flatten() {
        if entry.file_type().unwrap().is_dir() {
            files_in(&entry.path(), all);
        } else {
            all.push(entry.path());
        }
    }
}

impl Tested {
    fn state(&self) -> Option<&Path> {
        let state = self.state.as_deref()?;
        assert!(
            state.join(MARKER).is_file(),
            "{} may belong to somebody",
            state.display()
        );
        Some(state)
    }

    fn keep_state(&mut self) {
        let Some(state) = self.state() else { return };
        let mut all = Vec::new();
        files_in(state, &mut all);
        self.kept = all
            .into_iter()
            .map(|path| {
                let time = fs::metadata(&path).unwrap().modified().unwrap();
                let content = fs::read(&path).unwrap();
                (path, (time, content))
            })
            .collect();
    }

    fn restore_state(&self) {
        let Some(state) = self.state() else { return };
        let mut all = Vec::new();
        files_in(state, &mut all);
        for path in all.iter().filter(|path| !self.kept.contains_key(*path)) {
            fs::remove_file(path).unwrap();
        }
        for (path, (time, content)) in &self.kept {
            let now = fs::metadata(path).and_then(|data| data.modified()).ok();
            if now != Some(*time) {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, content).unwrap();
                fs::File::options()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_modified(*time)
                    .unwrap();
            }
        }
    }
}

struct Running {
    before: Vec<u32>,
    first: u32,
    processes: String,
    launched: i64,
}

fn processes() -> Vec<(u32, u32)> {
    let mut all = Vec::new();
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap();
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(list, &mut entry).is_ok();
        while more {
            all.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(list, &mut entry).is_ok();
        }
        let _ = CloseHandle(list);
    }
    all
}

fn path_of(id: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let (mut path, mut length) = ([0; 1000], 1000);
        let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length);
        let _ = CloseHandle(process);
        result.ok()?;
        Some(String::from_utf16_lossy(&path[..length as usize]).to_lowercase())
    }
}

impl Running {
    fn start(program: &Tested, file: Option<&Path>, data: &Path) -> Self {
        let before = processes().iter().map(|(id, _)| *id).collect();
        let mut line = format!("\"{}\"", program.path.display());
        if let Some(file) = file {
            line += &format!(" \"{}\"", file.display());
        }
        let mut line = wide(&line);
        // SAFETY: no other thread of this program reads the environment.
        unsafe { std::env::set_var("NOTEPAD_RS_DATA", data) };
        let info = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        let launched = ticks();
        unsafe {
            CreateProcessW(
                None,
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                NORMAL_PRIORITY_CLASS,
                None,
                None,
                &info,
                &mut process,
            )
            .unwrap();
            let _ = CloseHandle(process.hThread);
            let _ = CloseHandle(process.hProcess);
        }
        Self {
            before,
            first: process.dwProcessId,
            processes: program.processes.clone(),
            launched,
        }
    }

    /// The processes of the program that were not there before it started.
    fn ids(&self) -> Vec<u32> {
        let all = processes();
        let mut ours = vec![self.first];
        for _ in 0..4 {
            for (id, parent) in &all {
                if !self.before.contains(id) && !ours.contains(id) && ours.contains(parent) {
                    ours.push(*id);
                }
            }
        }
        for (id, _) in &all {
            if !self.before.contains(id)
                && !ours.contains(id)
                && path_of(*id).is_some_and(|path| path.starts_with(&self.processes))
            {
                ours.push(*id);
            }
        }
        ours.retain(|id| all.iter().any(|(other, _)| other == id));
        ours
    }

    fn window(&self) -> Option<HWND> {
        unsafe extern "system" fn each(window: HWND, all: LPARAM) -> BOOL {
            unsafe { &mut *(all.0 as *mut Vec<HWND>) }.push(window);
            BOOL(1)
        }
        let (mut all, ids) = (Vec::new(), self.ids());
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
            all.into_iter().find(|window| {
                let (mut owner, mut area) = (0, RECT::default());
                GetWindowThreadProcessId(*window, Some(&mut owner));
                let _ = GetWindowRect(*window, &mut area);
                let large = area.right - area.left > 300 && area.bottom - area.top > 200;
                ids.contains(&owner) && large && IsWindowVisible(*window).as_bool()
            })
        }
    }

    fn wait_window(&self) -> HWND {
        for _ in 0..1000 {
            if let Some(window) = self.window() {
                return window;
            }
            sleep(Duration::from_millis(20));
        }
        panic!("no window opened");
    }

    /// Stops everything when the keys would go to something else.
    fn check_front(&self) {
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut owner)) };
        assert!(
            self.ids().contains(&owner),
            "another window came to the front; nothing more is typed"
        );
    }

    /// Private memory of all processes, in MB.
    fn memory(&self) -> f64 {
        let mut all = 0;
        for id in self.ids() {
            unsafe {
                let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) else {
                    continue;
                };
                let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
                let size = size_of_val(&memory) as u32;
                if GetProcessMemoryInfo(process, (&raw mut memory).cast(), size).is_ok() {
                    all += memory.PrivateUsage;
                }
                let _ = CloseHandle(process);
            }
        }
        all as f64 / 1048576.0
    }
}

impl Drop for Running {
    /// Nothing is asked and nothing is saved.
    fn drop(&mut self) {
        for id in self.ids() {
            unsafe {
                if let Ok(process) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, id) {
                    let _ = TerminateProcess(process, 0);
                    WaitForSingleObject(process, 10_000);
                    let _ = CloseHandle(process);
                }
            }
        }
    }
}

// The measurements

#[derive(Default)]
struct Times(Vec<f64>);

impl Times {
    fn at(&self, part: f64) -> f64 {
        let mut all = self.0.clone();
        all.sort_by(f64::total_cmp);
        all.get(((all.len().max(1) - 1) as f64 * part).round() as usize)
            .copied()
            .unwrap_or(f64::NAN)
    }

    /// The median, and where nearly all others are.
    fn show(&self) -> String {
        if self.0.is_empty() {
            return "-".into();
        }
        format!("{:.0} ({:.0}-{:.0})", self.at(0.5), self.at(0.1), self.at(0.9))
    }
}

struct Bench {
    screen: Screen,
    cover: HWND,
    data: PathBuf,
}

impl Bench {
    fn clear(&self, program: &Tested) {
        program.restore_state();
        to_front(self.cover);
        // Until the last window is gone from the screen.
        self.screen.settled(PLACE, Duration::from_millis(400));
    }

    /// Opens a program and waits for its known look. Gives when something of it was seen, too.
    fn open(&self, program: &Tested, file: Option<&Path>, look: &Picture) -> (Running, f64, Option<f64>) {
        self.clear(program);
        let running = Running::start(program, file, &self.data);
        let mut seen = None;
        loop {
            let waited = ms(ticks() - running.launched);
            if waited > 30_000.0 {
                return (running, seen.unwrap_or(f64::NAN), None);
            }
            let Some((shown, now)) = self.screen.next(PLACE, Duration::from_millis(200)) else {
                continue;
            };
            if shown < running.launched {
                continue;
            }
            let time = ms(shown - running.launched);
            let own = now.pixels.iter().filter(|pixel| far(**pixel, 0x0000_5AA0)).count();
            if own * 2 > now.pixels.len() {
                seen.get_or_insert(time);
            }
            if now.different(look) < 0.004 {
                return (running, seen.unwrap_or(time), Some(time));
            }
        }
    }

    /// Presses a key and gives the time until a letter appears.
    fn letter(&self, running: &Running, area: RECT, before: &mut Picture) -> Option<f64> {
        while let Some((_, now)) = self.screen.next(area, Duration::ZERO) {
            *before = now;
        }
        running.check_front();
        let pressed = ticks();
        press(&[key(VK_W, false), key(VK_W, true)]);
        while ms(ticks() - pressed) < 5_000.0 {
            let Some((shown, now)) = self.screen.next(area, Duration::from_millis(100)) else {
                continue;
            };
            if shown > pressed && before.letter(&now) {
                *before = now;
                return Some(ms(shown - pressed));
            }
        }
        None
    }

    fn end(&self) {
        press(&[
            key(VK_CONTROL, false),
            key(VK_END, false),
            key(VK_END, true),
            key(VK_CONTROL, true),
        ]);
    }
}

#[test]
#[ignore = "takes the screen and the keyboard for some minutes"]
fn screen() {
    let list = std::env::var("NOTEPAD_RS_SCREEN").expect("NOTEPAD_RS_SCREEN names the list of programs");
    let rounds = std::env::var("NOTEPAD_RS_ROUNDS").map_or(7, |rounds| rounds.parse().unwrap());
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // The screen stays on.
        SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        // The pointer changes how things look below it.
        let _ = SetCursorPos(GetSystemMetrics(SM_CXSCREEN) - 1, GetSystemMetrics(SM_CYSCREEN) / 2);
    }
    let place = std::env::temp_dir().join(format!("notepad-rs-screen-{}", std::process::id()));
    fs::create_dir_all(place.join("data")).unwrap();
    let mut programs: Vec<Tested> = fs::read_to_string(&list)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            Tested {
                name: parts[0].into(),
                path: parts[1].into(),
                state: (parts[2] != "-").then(|| parts[2].into()),
                processes: parts[3].to_lowercase(),
                kept: HashMap::new(),
                looks: Vec::new(),
                end: None,
            }
        })
        .collect();
    programs.insert(
        0,
        Tested {
            name: "Notepad.rs".into(),
            path: env!("CARGO_BIN_EXE_notepad-rs").into(),
            state: Some(place.join("data")),
            processes: env!("CARGO_BIN_EXE_notepad-rs").to_lowercase(),
            kept: HashMap::new(),
            looks: Vec::new(),
            end: None,
        },
    );
    fs::write(place.join("data").join(MARKER), "").unwrap();
    for program in &programs {
        for (id, _) in processes() {
            let open = path_of(id).is_some_and(|path| path.starts_with(&program.processes));
            assert!(!open, "{} is open and would be closed", program.name);
        }
    }

    let row = "The quick brown fox jumps over the lazy dog; 0123456789 text = value;\r\n";
    let files: Vec<PathBuf> = [("1.txt", 1), ("100.txt", 100)]
        .into_iter()
        .map(|(name, size)| {
            let text = row.repeat(size * 1024 * 1024 / row.len())
                + &"THE LAST LINES OF THE FILE LOOK DIFFERENT FROM ALL THE OTHERS\r\n".repeat(80);
            let path = place.join(name);
            fs::write(&path, text).unwrap();
            path
        })
        .collect();
    let opened = [None, Some(files[0].as_path()), Some(files[1].as_path())];

    let bench = Bench {
        cover: cover(),
        screen: Screen::new().unwrap(),
        data: place.join("data"),
    };
    to_front(bench.cover);

    // First each program learns its place, and this test learns how it looks when it is ready.
    for program in &mut programs {
        eprintln!("learning {}", program.name);
        program.keep_state();
        bench.clear(program);
        {
            let running = Running::start(program, None, &bench.data);
            let window = running.wait_window();
            bench.screen.settled(PLACE, Duration::from_millis(1500));
            unsafe {
                let (width, height) = (PLACE.right - PLACE.left, PLACE.bottom - PLACE.top);
                SetWindowPos(window, None, PLACE.left, PLACE.top, width, height, SWP_NOZORDER).unwrap();
                sleep(Duration::from_millis(700));
                // Closing is what makes most of them remember it.
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            for _ in 0..150 {
                if running.window().is_none() {
                    break;
                }
                sleep(Duration::from_millis(20));
            }
            sleep(Duration::from_millis(500));
        }
        program.keep_state();
        for file in opened {
            bench.clear(program);
            let running = Running::start(program, file, &bench.data);
            let window = running.wait_window();
            let look = bench.screen.settled(PLACE, Duration::from_secs(2));
            let mut area = RECT::default();
            unsafe { GetWindowRect(window, &mut area).unwrap() };
            eprintln!("  window {} {} {} {}", area.left, area.top, area.right, area.bottom);
            program.looks.push(look);
            if file == opened[2] {
                running.check_front();
                bench.end();
                sleep(Duration::from_millis(500));
                let end = bench.screen.settled(PLACE, Duration::from_secs(2));
                program.end = (end.different(&program.looks[2]) > 0.01).then_some(end);
            }
        }
    }

    let count = programs.len();
    let mut seen: Vec<[Times; 3]> = (0..count).map(|_| Default::default()).collect();
    let mut ready: Vec<[Times; 3]> = (0..count).map(|_| Default::default()).collect();
    let mut whole: Vec<Times> = (0..count).map(|_| Default::default()).collect();
    for round in 0..rounds {
        eprintln!("round {} of {rounds}", round + 1);
        for turn in 0..count {
            // Another one goes first in each round.
            let n = (turn + round) % count;
            let program = &programs[n];
            for (kind, file) in opened.into_iter().enumerate() {
                let (running, first, done) = bench.open(program, file, &program.looks[kind]);
                seen[n][kind].0.push(first);
                let Some(done) = done else {
                    eprintln!("  {} {kind}: its look did not come", program.name);
                    continue;
                };
                ready[n][kind].0.push(done);
                // The text is all there when its end can be seen.
                if let (2, Some(end)) = (kind, &program.end) {
                    running.check_front();
                    bench.end();
                    while ms(ticks() - running.launched) < 60_000.0 {
                        let next = bench.screen.next(PLACE, Duration::from_millis(200));
                        if let Some((shown, now)) = next
                            && now.different(end) < 0.004
                        {
                            whole[n].0.push(ms(shown - running.launched));
                            break;
                        }
                    }
                }
            }
        }
    }

    // The letters, away from the title and from the status bar, which also change.
    let area = RECT {
        top: PLACE.top + 45,
        bottom: PLACE.bottom - 60,
        ..PLACE
    };
    let mut typed: Vec<[Times; 3]> = (0..count).map(|_| Default::default()).collect();
    let mut memory = vec![[0.0; 3]; count];
    for (n, program) in programs.iter().enumerate() {
        eprintln!("typing in {}", program.name);
        for (kind, file) in opened.into_iter().enumerate() {
            let (running, ..) = bench.open(program, file, &program.looks[kind]);
            sleep(Duration::from_secs(3));
            memory[n][kind] = running.memory();
            let mut before = bench.screen.settled(area, Duration::from_millis(500));
            for letter in 0..65 {
                let time = bench.letter(&running, area, &mut before);
                if letter >= 5 {
                    typed[n][kind].0.extend(time);
                }
                // Never in step with the screen, nor with the caret.
                sleep(Duration::from_micros(45_000 + letter * 7_919 % 31_000));
            }
        }
    }

    to_front(bench.cover);
    for program in &programs {
        program.restore_state();
    }
    println!("milliseconds: the median and, between parentheses, from 10% to 90%");
    for (what, table) in [
        ("something is seen", &seen),
        ("ready", &ready),
        ("a letter appears", &typed),
    ] {
        println!("\n| {what} | empty | 1 MB | 100 MB |\n|---|---:|---:|---:|");
        for (program, [a, b, c]) in programs.iter().zip(table) {
            println!("| {} | {} | {} | {} |", program.name, a.show(), b.show(), c.show());
        }
    }
    println!("\n| 100 MB | end of the text is seen |\n|---|---:|");
    for (program, times) in programs.iter().zip(&whole) {
        println!("| {} | {} |", program.name, times.show());
    }
    println!("\n| memory, MB | empty | 1 MB | 100 MB |\n|---|---:|---:|---:|");
    for (program, [a, b, c]) in programs.iter().zip(&memory) {
        println!("| {} | {a:.0} | {b:.0} | {c:.0} |", program.name);
    }
    let _ = fs::remove_dir_all(&place);
}

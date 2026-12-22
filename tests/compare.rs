//! Measures this program and others in the same way, on a desktop that is not shown.
//! NOTEPAD_RS_COMPARE has the paths of the others, with ; between them.
//! cargo test --release --test compare -- --ignored --nocapture
#![cfg(windows)]

mod common;

use common::*;
use std::{
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::UpdateWindow,
        System::{ProcessStatus::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
    core::*,
};

const SCI_GETLENGTH: u32 = 2006;

struct Other {
    process: HANDLE,
    main: HWND,
    /// The window that has the text, and how to ask for its length. None is the main one.
    text: Option<(HWND, u32)>,
}

/// The largest visible window of a process.
fn main_window(id: u32) -> Option<HWND> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let found = unsafe { &mut *(found.0 as *mut (u32, i32, Option<HWND>)) };
        let (mut owner, mut area) = (0, RECT::default());
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut owner));
            let _ = GetWindowRect(window, &mut area);
            let size = (area.right - area.left) * (area.bottom - area.top);
            if owner == found.0 && IsWindowVisible(window).as_bool() && size > found.1.max(100_000) {
                (found.1, found.2) = (size, Some(window));
            }
        }
        BOOL(1)
    }
    let mut found = (id, 0, None);
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut found as isize));
    }
    found.2
}

fn text_window(main: HWND) -> Option<(HWND, u32)> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let mut class = [0; 50];
        let length = unsafe { GetClassNameW(window, &mut class) } as usize;
        let question = match String::from_utf16_lossy(&class[..length]).as_str() {
            "Scintilla" => SCI_GETLENGTH,
            "Edit" => WM_GETTEXTLENGTH,
            _ => return BOOL(1),
        };
        if unsafe { IsWindowVisible(window) }.as_bool() {
            unsafe { *(found.0 as *mut Option<(HWND, u32)>) = Some((window, question)) };
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut found = None;
    unsafe {
        let _ = EnumChildWindows(Some(main), Some(each), LPARAM(&raw mut found as isize));
    }
    found
}

fn ask(window: HWND, message: u32, w: usize) -> usize {
    let mut answer = 0;
    unsafe {
        SendMessageTimeoutW(
            window,
            message,
            WPARAM(w),
            LPARAM(0),
            SMTO_NORMAL,
            20_000,
            Some(&mut answer),
        );
    }
    answer
}

/// Starts a program and waits until it shows the text, is idle and answers.
fn start(folder: &Folder, program: &Path, file: Option<&Path>, length: usize) -> (Other, Duration) {
    let clock = Instant::now();
    let files: Vec<&Path> = file.into_iter().collect();
    let (process, id) = launch_program(program, folder, &files, &[]);
    let ours = program == Path::new(env!("CARGO_BIN_EXE_notepad-rs"));
    loop {
        assert!(
            clock.elapsed() < Duration::from_secs(12),
            "{} did not open: {:?}",
            program.display(),
            titles()
        );
        if let Some(main) = main_window(id) {
            let text = text_window(main);
            // This program shows its window after the text is there.
            if ours || text.is_some_and(|(window, question)| ask(window, question, 0) >= length) {
                unsafe { WaitForInputIdle(process, 20_000) };
                let _ = unsafe { UpdateWindow(text.map_or(main, |text| text.0)) };
                ask(main, WM_NULL, 0);
                return (Other { process, main, text }, clock.elapsed());
            }
        }
        sleep(Duration::from_millis(1));
    }
}

impl Drop for Other {
    /// Nothing is asked and nothing is saved.
    fn drop(&mut self) {
        unsafe {
            let _ = TerminateProcess(self.process, 0);
            WaitForSingleObject(self.process, 10_000);
            let _ = CloseHandle(self.process);
        }
    }
}

fn median(mut all: Vec<f64>) -> f64 {
    all.sort_by(f64::total_cmp);
    all[all.len() / 2]
}

#[test]
#[ignore = "measures, and needs a quiet computer"]
fn compare() {
    let others = std::env::var("NOTEPAD_RS_COMPARE").unwrap_or_default();
    let mut programs = vec![env!("CARGO_BIN_EXE_notepad-rs")];
    programs.extend(others.split(';').filter(|path| !path.is_empty()));
    let line = "The quick brown fox jumps over the lazy dog; 0123456789 text = value;\r\n";
    let place = Folder::new("compare");
    let big = place.file("big.txt", line.repeat(100 * 1024 * 1024 / line.len()).as_bytes());
    let length = std::fs::metadata(&big).unwrap().len() as usize;
    println!("| program | start | start, 100 MB | type | type, 100 MB | memory | memory, 100 MB |");
    // NOTEPAD_RS_ALONE leaves this program out, when it was already measured.
    for path in programs
        .into_iter()
        .skip(std::env::var("NOTEPAD_RS_ALONE").is_ok().into())
    {
        let program = Path::new(path);
        let mut row = [[0.0; 3]; 2];
        for (n, (file, length, times)) in [(None, 0, 9), (Some(big.as_path()), length, 3)].into_iter().enumerate() {
            let mut starts = Vec::new();
            for time in 0..=times {
                // Each start is the first one: nothing comes back from a session.
                let folder = Folder::new("compare-data");
                let (open, started) = start(&folder, program, file, length);
                // The first one reads the program from the disk.
                eprintln!("{path} {n} {started:?}");
                if time > 0 {
                    starts.push(started.as_secs_f64() * 1e3);
                }
                if time < times {
                    continue;
                }
                sleep(Duration::from_millis(500));
                let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
                let size = size_of_val(&memory) as u32;
                unsafe { GetProcessMemoryInfo(open.process, (&raw mut memory).cast(), size).unwrap() };
                let text = open.text.map_or(open.main, |text| text.0);
                // At most 200 letters, or five seconds of them.
                let (began, mut typed) = (Instant::now(), Vec::new());
                while typed.len() < 200 && began.elapsed() < Duration::from_secs(5) {
                    let clock = Instant::now();
                    ask(text, WM_CHAR, 'x' as usize);
                    let _ = unsafe { UpdateWindow(text) };
                    ask(open.main, WM_NULL, 0);
                    typed.push(clock.elapsed().as_secs_f64() * 1e3);
                }
                let letters = typed.len();
                row[n][1] = median(typed);
                row[n][2] = memory.PrivateUsage as f64 / 1048576.0;
                if let Some((window, question)) = open.text {
                    assert!(
                        ask(window, question, 0) >= length + letters,
                        "{path} did not get the text"
                    );
                }
            }
            row[n][0] = median(starts);
        }
        let name = program.file_stem().unwrap().to_string_lossy();
        let [[a, b, c], [d, e, f]] = row;
        println!("| {name} | {a:.0} ms | {d:.0} ms | {b:.2} ms | {e:.2} ms | {c:.0} MB | {f:.0} MB |");
    }
}

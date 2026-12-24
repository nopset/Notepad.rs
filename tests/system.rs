//! What the program does together with Windows: keys, dialogs, menus, sizes, scales and themes.
#![cfg(windows)]

mod common;

use common::*;
use std::{fs, os::windows::ffi::OsStrExt, thread::sleep, time::Duration};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::Memory::*,
        UI::{Input::KeyboardAndMouse::*, Shell::DROPFILES, WindowsAndMessaging::*},
    },
    core::*,
};

#[cfg(debug_assertions)]
const RESCALE: u32 = WM_APP + 2;
const CTRL: &[VIRTUAL_KEY] = &[VK_CONTROL];
const SHIFT: &[VIRTUAL_KEY] = &[VK_SHIFT];
const CTRL_SHIFT: &[VIRTUAL_KEY] = &[VK_CONTROL, VK_SHIFT];

fn session(folder: &Folder) -> String {
    fs::read_to_string(folder.0.join("data/session.json")).unwrap()
}

#[test]
fn shortcuts_of_the_text() {
    let folder = Folder::new("keys");
    let program = Program::start(&folder, &[]);
    program.type_keys("one two");
    program.stroke(CTRL, VK_BACK);
    program.stroke(CTRL, VK_Z);
    program.stroke(CTRL, VK_Z);
    program.stroke(CTRL, VK_Y);
    program.stroke(&[], VK_RETURN);
    program.stroke(SHIFT, VK_A);
    program.stroke(&[], VK_TAB);
    program.stroke(SHIFT, VK_LEFT);
    program.stroke(&[], VK_B);
    program.stroke(CTRL, VK_T);
    program.type_keys("second");
    program.stroke(CTRL, VK_W);
    assert!(answer(&program, IDNO).starts_with("Do you want to save"));
    program.stroke(CTRL_SHIFT, VK_T);
    program.stroke(&[], VK_X);
    program.stroke(CTRL, VK_TAB);
    program.stroke(CTRL, VK_HOME);
    program.stroke(&[], VK_Z);
    program.stroke(CTRL, VK_OEM_PLUS);
    program.stroke(CTRL, VK_OEM_PLUS);
    program.stroke(CTRL, VK_OEM_MINUS);
    program.stroke(&[VK_MENU], VK_Z);
    program.close();
    assert_eq!(folder.kept(), ["secondx", "zone two\r\nAb"]);
    assert!(session(&folder).contains(r#""zoom":110,"no_wrap":true"#));
}

#[test]
fn shortcuts_of_the_panel() {
    let folder = Folder::new("panel-keys");
    let program = Program::start(&folder, &[]);
    program.type_keys("ab ab ab ab");
    program.stroke(CTRL, VK_HOME);
    program.stroke(CTRL, VK_F);
    program.type_keys("xx ab");
    // Ctrl+Backspace deletes a word, and the rest of the field is replaced by typing.
    program.stroke(CTRL, VK_BACK);
    program.stroke(CTRL, VK_A);
    program.type_keys("ab");
    program.stroke(&[], VK_RETURN);
    program.stroke(&[], VK_RETURN);
    program.stroke(SHIFT, VK_RETURN);
    program.stroke(&[], VK_ESCAPE);
    program.stroke(&[], VK_2);
    program.stroke(&[], VK_F3);
    program.stroke(&[], VK_3);
    // Replacing, with Tab between the fields.
    program.stroke(CTRL, VK_H);
    program.stroke(&[], VK_TAB);
    program.type_keys("q");
    program.stroke(CTRL, VK_RETURN);
    program.stroke(&[], VK_ESCAPE);
    program.close();
    assert_eq!(folder.kept(), ["q 2 3 q"]);
}

#[test]
fn opens_and_saves_with_the_dialogs() {
    let folder = Folder::new("dialogs");
    let old = folder.file("old note.txt", b"from the disk");
    let new = folder.0.join("nova ação.txt");
    let program = Program::start(&folder, &[]);
    let dialog = || {
        wait_for("the dialog", || {
            let dialog = window_like(&program, w!("#32770"))?;
            name_field(dialog).map(|field| (dialog, field))
        })
    };
    // The keyboard has to be back in the text.
    let closed = || {
        wait_for("the end of the dialog", || {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(program.window, None), &mut info).ok()? };
            let gone = window_like(&program, w!("#32770")).is_none();
            (gone && info.hwndFocus == program.window).then_some(())
        })
    };
    let answer = |path: &std::path::Path| {
        let (dialog, field) = dialog();
        sleep(Duration::from_millis(300));
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            SendMessageW(field, WM_SETTEXT, None, Some(LPARAM(name.as_ptr() as isize)));
            PostMessageW(Some(dialog), WM_COMMAND, WPARAM(IDOK.0 as usize), LPARAM(0)).unwrap();
        }
        closed();
    };
    program.text("ação");
    // Giving up changes nothing. After this, the menu commands open the dialogs.
    program.stroke(CTRL, VK_S);
    let (window, _) = dialog();
    unsafe { PostMessageW(Some(window), WM_COMMAND, WPARAM(IDCANCEL.0 as usize), LPARAM(0)).unwrap() };
    closed();
    program.post(WM_COMMAND, SAVE, 0);
    answer(&new);
    wait_for("the file", || {
        fs::read_to_string(&new).ok().filter(|text| text == "ação")
    });
    program.post(WM_COMMAND, OPEN, 0);
    answer(&old);
    wait_for("the tab", || {
        let mut title = [0; 100];
        let length = unsafe { GetWindowTextW(program.window, &mut title) } as usize;
        String::from_utf16_lossy(&title[..length])
            .starts_with("old note.txt")
            .then_some(())
    });
    program.key(VK_END);
    program.text("!");
    program.command(SAVE);
    program.close();
    assert_eq!(fs::read(&old).unwrap(), b"from the disk!");
    let session = session(&folder);
    assert!(session.contains("nova ação.txt") && session.contains("old note.txt"));
    assert!(folder.kept().is_empty());
}

#[test]
fn menus_open_and_choose() {
    let folder = Folder::new("menus");
    let program = Program::start(&folder, &[]);
    program.text("text");
    let menu = || wait_for("the menu", || window_like(&program, w!("#32768")));
    let names = |window: HWND| unsafe {
        const MN_GETHMENU: u32 = 0x1E1;
        let menu = HMENU(SendMessageW(window, MN_GETHMENU, None, None).0 as _);
        let mut names = Vec::new();
        for n in 0..GetMenuItemCount(Some(menu)) {
            let mut text = [0; 100];
            let length = GetMenuStringW(menu, n as u32, Some(&mut text), MF_BYPOSITION) as usize;
            names.push(String::from_utf16_lossy(&text[..length]));
        }
        names
    };
    let press = |key: VIRTUAL_KEY| {
        program.post(WM_KEYDOWN, key.0.into(), 0);
        sleep(Duration::from_millis(50));
    };
    let gone = || {
        wait_for("the end of the menu", || {
            window_like(&program, w!("#32768")).is_none().then_some(())
        })
    };

    program.post(WM_LBUTTONDOWN, 0, 20 << 16 | 20);
    program.post(WM_LBUTTONUP, 0, 20 << 16 | 20);
    let window = menu();
    let all = names(window);
    let place = all.iter().position(|name| name.starts_with("Word wrap")).unwrap();
    let lines = all[..place].iter().filter(|name| name.is_empty()).count();
    for _ in 0..=place - lines {
        press(VK_DOWN);
    }
    press(VK_RETURN);
    gone();

    program.post(WM_RBUTTONUP, 0, 300 << 16 | 300);
    let window = menu();
    assert!(names(window).iter().any(|name| name == "Select all\tCtrl+A"));
    press(VK_ESCAPE);
    gone();
    program.close();
    assert!(session(&folder).contains(r#""no_wrap":true"#));
    assert_eq!(folder.kept(), ["text"]);
}

#[test]
fn sizes_of_the_window() {
    let folder = Folder::new("sizes");
    let program = Program::start(&folder, &[]);
    program.text(&"some words to fill the line ".repeat(40));
    program.command(FIND);
    let before = program.size();
    let center = |side: i32| {
        let mut at = POINT {
            x: program.size().0 - side,
            y: 20,
        };
        let _ = unsafe { ClientToScreen(program.window, &mut at) };
        (at.y << 16 | at.x & 0xFFFF) as isize
    };
    // Windows shows the layouts of windows over this place.
    assert_eq!(program.send(WM_NCHITTEST, 0, center(69)), HTMAXBUTTON as isize);
    assert_eq!(program.send(WM_NCHITTEST, 0, center(23)), HTCLOSE as isize);
    assert_eq!(program.send(WM_NCHITTEST, 0, center(200)), HTCAPTION as isize);
    // The button itself.
    let at = center(69);
    program.send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, at);
    program.send(WM_NCLBUTTONUP, HTMAXBUTTON as usize, at);
    wait_for("the large window", || {
        unsafe { IsZoomed(program.window) }.as_bool().then_some(())
    });
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = unsafe {
        GetMonitorInfoW(
            MonitorFromWindow(program.window, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        )
    };
    let work = monitor.rcWork;
    let mut corner = POINT::default();
    let _ = unsafe { ClientToScreen(program.window, &mut corner) };
    let (width, height) = program.size();
    assert_eq!((corner.x, corner.y), (work.left, work.top));
    assert_eq!((width, height), (work.right - work.left, work.bottom - work.top));
    program.check_picture("maximized");
    program.save_picture("maximized");
    // Half of the monitor, as when a window is dropped at its side.
    unsafe {
        let _ = ShowWindow(program.window, SW_RESTORE);
        assert_eq!(program.size(), before);
        SetWindowPos(
            program.window,
            None,
            work.left,
            work.top,
            width / 2,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .unwrap();
    }
    program.check_picture("half");
    program.save_picture("half");
    unsafe {
        let _ = ShowWindow(program.window, SW_MINIMIZE);
        let _ = ShowWindow(program.window, SW_RESTORE);
        SetWindowPos(
            program.window,
            None,
            0,
            0,
            100,
            100,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .unwrap();
    }
    program.check_picture("smallest");
    program.save_picture("smallest");
    program.close();
}

/// The program only knows this message in a debug build.
#[test]
#[cfg(debug_assertions)]
fn a_monitor_with_another_scale() {
    let folder = Folder::new("scale");
    let program = Program::start(&folder, &[]);
    program.text("larger letters, ação 😀");
    program.command(FIND);
    program.fill(program.panel()[1], "letters");
    for dpi in [144, 192, 96] {
        program.send(RESCALE, dpi, 0);
        program.check_picture(&format!("dpi {dpi}"));
        program.save_picture(&format!("dpi-{dpi}"));
    }
    program.close();
}

#[test]
fn files_that_are_dropped_open() {
    let folder = Folder::new("drop");
    let files = [folder.file("a.txt", b"1"), folder.file("b ção.txt", b"2")];
    let program = Program::start(&folder, &[]);
    let mut names: Vec<u16> = Vec::new();
    for file in &files {
        names.extend(file.as_os_str().encode_wide().chain([0]));
    }
    names.push(0);
    unsafe {
        let head = size_of::<DROPFILES>();
        let memory = GlobalAlloc(GHND, head + names.len() * 2).unwrap();
        let place = GlobalLock(memory).cast::<u8>();
        place.cast::<DROPFILES>().write_unaligned(DROPFILES {
            pFiles: head as u32,
            fWide: true.into(),
            ..Default::default()
        });
        std::ptr::copy_nonoverlapping(names.as_ptr().cast(), place.add(head), names.len() * 2);
        let _ = GlobalUnlock(memory);
        program.post(WM_DROPFILES, memory.0 as usize, 0);
    }
    sleep(Duration::from_millis(500));
    program.text("x");
    program.command(SAVE);
    program.close();
    assert_eq!(fs::read(&files[1]).unwrap(), b"x2");
    assert!(session(&folder).contains("a.txt"));
}

#[test]
fn the_light_theme() {
    // Only this test reads it: the others start with what the user has.
    let folder = Folder::new("light");
    let program = Program::start_with(&folder, &[], &[("NOTEPAD_RS_THEME", "light")]);
    program.text("ação one\rtwo one 😀");
    program.command(NEW);
    program.command(NEXT_TAB);
    program.command(REPLACE);
    program.fill(program.panel()[1], "one");
    program.check_picture("light");
    program.save_picture("light");
    let picture = program.picture();
    assert_eq!(picture[900 * 300 + 300], 0xFFFFFF);
    assert_eq!(picture[900 * 3 + 500], 0xF3F3F3);
    program.close();
}

/// Against a server of this test. Only the last one is asked, and only by the command.
#[test]
fn updates_are_looked_for_when_asked() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::atomic::{AtomicUsize, Ordering},
    };
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/latest", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for version in ["99.0.1", env!("CARGO_PKG_VERSION"), "0.0.1", "nonsense"] {
            let (mut stream, _) = server.accept().unwrap();
            ASKED.fetch_add(1, Ordering::SeqCst);
            let _ = stream.read(&mut [0; 2000]);
            let place = format!("http://127.0.0.1/releases/tag/v{version}");
            let _ = write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {place}\r\nContent-Length: 0\r\n\r\n"
            );
        }
    });
    let folder = Folder::new("update");
    let page = folder.0.join("data/page");
    let program = Program::start_with(&folder, &[], &[("NOTEPAD_RS_LATEST", &address)]);
    // The page is a file in the folder of the program, which is there a second after the start.
    wait_for("the folder", || page.parent()?.exists().then_some(()));
    assert_eq!(ASKED.load(Ordering::SeqCst), 0);
    program.command(UPDATE);
    program.command(UPDATE);
    assert!(answer(&program, IDYES).contains("99.0.1 is available"));
    wait_for("the page", || page.exists().then_some(()));
    std::fs::remove_file(&page).unwrap();
    for text in ["This is the newest", "This is the newest", "could not"] {
        program.command(UPDATE);
        let button = if text == "could not" { IDNO } else { IDOK };
        assert!(answer(&program, button).contains(text));
    }
    assert_eq!(ASKED.load(Ordering::SeqCst), 4);
    program.close();
    assert!(!page.exists());
}

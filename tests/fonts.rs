//! Choosing the font and its weight.
#![cfg(windows)]

mod common;

use common::*;
use notepad_rs::session::{Font, Store};
use std::{
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
};
use windows::Win32::{
    Foundation::*,
    Graphics::DirectWrite::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// The panel ends when another window gets the keyboard, so these run one after the other.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(|broken| broken.into_inner())
}

const TEXT: &str = "The quick brown fox jumps over the lazy dog.\r\n\t0123456789 = ação;\r\nif a != b -> c\r\n";

fn start(folder: &Folder) -> Program {
    let file = folder.file("text.txt", TEXT.repeat(12).as_bytes());
    Program::start(folder, &[&file])
}

fn open(program: &Program) -> HWND {
    program.command(FONT);
    program.fonts().expect("the panel is open")
}

fn close(folder: &Folder, program: Program) -> Option<Font> {
    program.close();
    Store::new(folder.0.join("data")).load().font
}

fn font(name: &str, weight: u16) -> Option<Font> {
    let name = name.into();
    Some(Font { name, weight })
}

#[test]
fn a_font_is_chosen_with_the_keyboard() {
    let _alone = alone();
    let folder = Folder::new("font-keys");
    let program = start(&folder);
    let usual = program.picture();
    open(&program);
    program.save_picture("fonts");
    program.type_keys("COUR");
    program.check_picture("the letters of a name");
    program.save_picture("fonts-courier");
    program.stroke(&[], VK_RIGHT);
    program.stroke(&[], VK_END);
    program.check_picture("the last weight");
    program.stroke(&[], VK_RETURN);
    assert!(program.fonts().is_none());
    let bold = program.picture();
    assert!(bold != usual);
    program.check_picture("a font that was chosen");
    program.save_picture("fonts-bold");
    assert_eq!(close(&folder, program), font("Courier New", 700));

    // It comes back, and Esc puts it back after others were seen.
    let program = Program::start(&folder, &[]);
    assert!(program.picture() == bold);
    open(&program);
    for key in [VK_DOWN, VK_DOWN, VK_NEXT, VK_RIGHT, VK_HOME, VK_TAB, VK_END, VK_PRIOR] {
        program.stroke(&[], key);
        program.check_picture("another font");
    }
    program.stroke(&[], VK_ESCAPE);
    assert!(program.fonts().is_none());
    assert!(program.picture() == bold);
    // The usual one needs no words in the session.
    open(&program);
    program.type_keys("CONSO");
    program.stroke(&[], VK_RIGHT);
    program.stroke(&[], VK_HOME);
    program.stroke(&[], VK_RETURN);
    assert!(program.picture() == usual);
    assert_eq!(close(&folder, program), None);
}

#[test]
fn a_font_is_chosen_with_the_mouse() {
    let _alone = alone();
    let folder = Folder::new("font-mouse");
    let program = start(&folder);
    let usual = program.picture();
    let press = |panel: HWND, x: i32, y: i32| {
        let at = (y << 16 | x) as isize;
        program.send_to(panel, WM_MOUSEMOVE, 0, at);
        program.send_to(panel, WM_LBUTTONDOWN, 0, at);
        program.send_to(panel, WM_LBUTTONUP, 0, at);
    };
    let panel = open(&program);
    program.stroke(&[], VK_HOME);
    // Titles are not fonts.
    press(panel, 60, 15);
    program.save_picture("fonts-first");
    let first = program.picture();
    // The fourth row, and the last weight of that font, below which there is nothing.
    press(panel, 60, 6 + 4 * 28 + 14);
    assert!(program.picture() != first);
    program.check_picture("a font");
    press(panel, 400, 350);
    program.check_picture("nothing");
    // What was chosen with the mouse stays, also when Esc puts back what came after.
    let chosen = program.picture();
    program.stroke(&[], VK_LEFT);
    program.stroke(&[], VK_DOWN);
    program.stroke(&[], VK_ESCAPE);
    let panel = open(&program);
    assert_eq!(difference(&program, &chosen), 0);
    // The scrollbar, and the wheel over the list.
    program.send_to(panel, WM_LBUTTONDOWN, 0, (300 << 16 | 315) as isize);
    program.send_to(panel, WM_MOUSEMOVE, 0, (3000 << 16 | 315) as isize);
    program.check_picture("the end of the list");
    program.save_picture("fonts-last");
    program.send_to(panel, WM_LBUTTONUP, 0, (3000 << 16 | 315) as isize);
    // Only the rows where the mark comes and goes are drawn again.
    program.stroke(&[], VK_HOME);
    for _ in 0..12 {
        for row in 0..13 {
            program.send_to(panel, WM_MOUSEMOVE, 0, ((6 + row * 28 + 14) << 16 | 60) as isize);
        }
        program.check_picture("the mouse over the list");
        program.send_to(panel, WM_MOUSEWHEEL, (-480i32 << 16) as u32 as usize, 0);
        program.check_picture("further down in the list");
    }
    // A click on the text is the end of the panel.
    program.click(300, 300);
    program.send(WM_NULL, 0, 0);
    wait_for("the end of the panel", || program.fonts().is_none().then_some(()));
    assert!(program.picture() != usual);
    let chosen = close(&folder, program).expect("a font");
    assert_ne!(chosen, Font::default());
}

/// The pixels that are different outside of the panel.
fn difference(program: &Program, before: &[u32]) -> usize {
    let (width, now) = (program.size().0, program.picture());
    let inside = |n: usize| (n as i32 % width) > 400 && (40..460).contains(&(n as i32 / width));
    (0..now.len()).filter(|n| !inside(*n) && now[*n] != before[*n]).count()
}

/// The panel leaves its place to the other one, and to what gets the keyboard.
#[test]
fn one_panel_at_a_time() {
    let _alone = alone();
    let folder = Folder::new("font-panels");
    let program = start(&folder);
    open(&program);
    program.stroke(&[], VK_DOWN);
    program.stroke(&[VK_CONTROL], VK_F);
    wait_for("the end of the panel", || program.fonts().is_none().then_some(()));
    program.check_picture("to find");
    let find = program.panel()[0];
    assert!(unsafe { IsWindowVisible(find) }.as_bool());
    open(&program);
    assert!(!unsafe { IsWindowVisible(find) }.as_bool());
    // What the text shows stays, and commands work as always.
    program.stroke(&[VK_CONTROL], VK_OEM_PLUS);
    program.stroke(&[VK_CONTROL], VK_N);
    assert!(title(&program).starts_with("Untitled"));
    program.check_picture("a new note");
    program.command(FONT);
    // The window ends with the panel open.
    assert!(program.fonts().is_some());
    let chosen = close(&folder, program).expect("a font");
    assert_ne!(chosen.name, "Consolas");
}

/// A font may not be there any more, or never was.
#[test]
fn a_font_that_is_not_installed() {
    let _alone = alone();
    let folder = Folder::new("font-missing");
    let program = start(&folder);
    let usual = program.picture();
    program.close();
    let session = folder.0.join("data/session.json");
    for (name, weight) in [("No Such Font", 700), ("", 0), ("Consolas", 60_000), ("consolas ", 1)] {
        let mut text: serde_json::Value = serde_json::from_slice(&fs::read(&session).unwrap()).unwrap();
        text["font"] = serde_json::json!({ "name": name, "weight": weight });
        fs::write(&session, text.to_string()).unwrap();
        let program = Program::start(&folder, &[]);
        assert!(program.picture() == usual, "{name:?} {weight}");
        // Looking at the others is no choice.
        open(&program);
        program.stroke(&[], VK_DOWN);
        program.stroke(&[], VK_ESCAPE);
        assert!(program.picture() == usual, "{name:?} {weight}");
        assert_eq!(close(&folder, program), font(name, weight));
    }
    let program = Program::start(&folder, &[]);
    open(&program);
    program.stroke(&[], VK_RETURN);
    program.close();
}

/// Every family that is installed.
fn families() -> Vec<String> {
    unsafe {
        let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap();
        let mut all = None;
        write.GetSystemFontCollection(&mut all, false).unwrap();
        let all = all.unwrap();
        let name = |n| {
            let names = all.GetFontFamily(n).unwrap().GetFamilyNames().unwrap();
            let mut name = vec![0; names.GetStringLength(0).unwrap() as usize + 1];
            names.GetString(0, &mut name).unwrap();
            String::from_utf16(&name[..name.len() - 1]).unwrap()
        };
        (0..all.GetFontFamilyCount()).map(name).collect()
    }
}

/// Random steps with each font of the computer. NOTEPAD_RS_FONTS has the names of some, with ;
/// between them, and NOTEPAD_RS_SEED tries other steps.
#[test]
#[ignore = "takes a minute with a hundred fonts"]
fn every_font() {
    let families = match std::env::var("NOTEPAD_RS_FONTS") {
        Ok(some) => some.split(';').map(String::from).collect(),
        Err(_) => families(),
    };
    let more = std::env::var("NOTEPAD_RS_SEED").map_or(0, |more| more.parse().unwrap());
    let (next, failed) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    let check = |n: usize, name: &str| {
        let seed = n as u32 + 1 + more * 1000;
        let folder = Folder::new(&format!("font-{seed}"));
        let weight = [400, 300, 700][n % 3];
        fs::create_dir_all(folder.0.join("data")).unwrap();
        let session = serde_json::json!({ "font": { "name": name, "weight": weight } });
        folder.file("data/session.json", session.to_string().as_bytes());
        let program = Program::start(&folder, &[&folder.long_file()]);
        program.random_steps(seed, 60);
        program.close();
    };
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let Some(name) = families.get(n) else { break };
                    if catch_unwind(AssertUnwindSafe(|| check(n, name))).is_err() {
                        failed.lock().unwrap().push(name);
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    println!("{} fonts", families.len());
    assert!(failed.is_empty(), "{failed:?}");
}

//! Sorting the tabs, with the mouse and with the keyboard.
#![cfg(windows)]

mod common;

use common::*;
use notepad_rs::session::Store;
use std::{path::Path, thread::sleep, time::Duration};
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::ClientToScreen,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// The inside of the window gets 924 pixels, which leaves 648 for the tabs.
fn wide(program: Program) -> Program {
    let mut area = RECT::default();
    unsafe {
        GetWindowRect(program.window, &mut area).unwrap();
        let (width, height) = (area.right - area.left + 24, area.bottom - area.top);
        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(program.window, None, 0, 0, width, height, flags).unwrap();
    }
    program
}

/// A program with files named a, b, c… in as many tabs.
fn start(folder: &Folder, count: usize) -> Program {
    let names = ('a'..='z').take(count);
    let files: Vec<_> = names
        .map(|name| folder.file(&name.to_string(), name.to_string().as_bytes()))
        .collect();
    let files: Vec<&Path> = files.iter().map(|file| file.as_path()).collect();
    wide(Program::start(folder, &files))
}

/// The names of the tabs, with the active one as a capital letter.
fn close(folder: &Folder, program: Program) -> String {
    program.close();
    let session = Store::new(folder.0.join("data")).load();
    let names = session.tabs.iter().enumerate().map(|(n, tab)| {
        if n == session.active {
            tab.name.to_uppercase()
        } else {
            tab.name.clone()
        }
    });
    names.collect()
}

fn active(program: &Program) -> String {
    title(program).replace(" - notepad.rs", "")
}

/// Tabs take a moment to get to their places.
fn still(program: &Program, when: &str) {
    sleep(Duration::from_millis(200));
    program.check_picture(when);
}

/// Four tabs are 162 pixels wide, and the first one starts at 72.
fn tab(n: i32) -> (i32, i32) {
    (72 + n * 162 + 50, 25)
}

#[test]
fn the_mouse_sorts_tabs() {
    let folder = Folder::new("sort");
    let program = start(&folder, 4);
    // A press that moves a little is still a click.
    program.drag(tab(0), (tab(0).0 + 3, 25));
    assert_eq!(active(&program), "a");
    // To the third place, as it covers more than half of it.
    program.hold(tab(0), (tab(2).0 - 70, 300));
    still(&program, "holding a tab");
    program.save_picture("tab-held");
    program.mouse(WM_LBUTTONUP, tab(2).0 - 70, 300);
    still(&program, "after letting it go");
    // Far past both sides.
    program.drag(tab(3), (-3000, 25));
    assert_eq!(active(&program), "d");
    program.drag(tab(1), (3000, -200));
    assert_eq!(active(&program), "b");
    still(&program, "after the sides");
    assert_eq!(close(&folder, program), "dcaB");

    // The order comes back, and less than half of a tab changes nothing.
    let program = wide(Program::start(&folder, &[]));
    program.drag(tab(0), (tab(0).0 + 78, 25));
    program.drag(tab(3), (tab(3).0 - 78, 25));
    program.drag(tab(1), (tab(1).0 + 84, 25));
    assert_eq!(close(&folder, program), "daCb");
}

#[test]
fn the_keyboard_sorts_tabs() {
    let folder = Folder::new("sort-keys");
    let program = start(&folder, 4);
    let (left, right) = ([VK_CONTROL, VK_SHIFT], VK_NEXT);
    program.stroke(&left, right);
    program.stroke(&left, VK_PRIOR);
    still(&program, "one place to the left");
    program.stroke(&left, VK_PRIOR);
    program.command(FIND);
    // Also with the keyboard in the panel.
    program.stroke(&left, VK_PRIOR);
    program.stroke(&left, VK_PRIOR);
    program.stroke(&left, VK_PRIOR);
    still(&program, "at the start");
    program.command(MOVE_TAB_RIGHT);
    program.text("x");
    assert_eq!(close(&folder, program), "aDbc");
}

#[test]
fn moving_a_tab_may_end_early() {
    let folder = Folder::new("sort-ends");
    let program = start(&folder, 4);
    let after = |when: &str| {
        // The mouse goes on, but holds nothing.
        program.mouse(WM_MOUSEMOVE, 3000, 25);
        program.mouse(WM_LBUTTONUP, 3000, 25);
        still(&program, when);
    };
    // Esc puts it back where it was.
    program.hold(tab(0), tab(3));
    program.key(VK_ESCAPE);
    after("Esc");
    // Another window takes the mouse: it stays where it is.
    program.hold(tab(0), tab(1));
    program.send(WM_CAPTURECHANGED, 0, 0);
    after("losing the mouse");
    // b, a, c, d. Now the tab that is held is closed.
    program.hold(tab(3), tab(1));
    program.command(CLOSE_TAB);
    after("closing it");
    // b, a, c, in tabs of 170 pixels.
    program.hold((84, 25), (274, 25));
    program.mouse(WM_MBUTTONUP, 84, 25);
    after("closing another one");
    // b, c
    program.hold((84, 25), (274, 25));
    let more = folder.file("e", b"e");
    give(&folder, &[&more]);
    wait_for("the file", || (active(&program) == "e").then_some(()));
    after("a file that comes");
    program.hold((84, 25), (274, 25));
    program.command(NEXT_TAB);
    after("going to another tab");
    let _ = unsafe { ShowWindow(program.window, SW_MINIMIZE) };
    program.mouse(WM_MOUSEMOVE, 100, 25);
    let _ = unsafe { ShowWindow(program.window, SW_RESTORE) };
    after("minimized");
    // c was held over b, which was held over c before.
    let _ = active(&program);
    while active(&program) != "Untitled" {
        program.command(CLOSE_TAB);
    }
    // A single one has nowhere to go.
    program.drag((84, 25), (424, 25));
    program.command(MOVE_TAB_LEFT);
    program.command(MOVE_TAB_RIGHT);
    after("a single tab");
    program.text("alone");
    program.close();
    assert_eq!(folder.kept(), ["alone"]);
}

/// Twenty tabs of 120 pixels, in a bar with room for five, from 96 to 696, between two arrows.
#[test]
fn tabs_that_do_not_fit() {
    const EARLIER: (i32, i32) = (84, 25);
    const FIRST: (i32, i32) = (114, 25);
    let folder = Folder::new("sort-many");
    let program = start(&folder, 20);
    let wheel = |pixels: i32| {
        let mut at = POINT { x: 300, y: 25 };
        unsafe {
            let _ = ClientToScreen(program.window, &mut at);
        }
        let place = (at.y << 16 | at.x & 0xFFFF) as isize;
        program.send(WM_MOUSEWHEEL, (pixels << 16) as u32 as usize, place);
    };
    // The last one is active, and five are in view: p to t.
    program.save_picture("many-tabs");
    program.click(EARLIER.0, EARLIER.1);
    still(&program, "an arrow");
    program.click(FIRST.0, FIRST.1);
    assert_eq!(active(&program), "o");
    // Half of m comes in. A press on what is seen of it brings the rest, also where the cross is.
    wheel(180);
    program.check_picture("the wheel over the tabs");
    program.save_picture("many-tabs-cut");
    program.click(139, 25);
    assert_eq!(active(&program), "m");
    program.click(139, 25);
    assert_eq!(active(&program), "m");
    still(&program, "a tab that was cut");
    // The other arrow, and then the first one for as long as it takes.
    program.click(704, 25);
    program.click(FIRST.0, FIRST.1);
    assert_eq!(active(&program), "n");
    program.mouse(WM_LBUTTONDOWN, EARLIER.0, EARLIER.1);
    sleep(Duration::from_millis(2500));
    program.mouse(WM_LBUTTONUP, EARLIER.0, EARLIER.1);
    still(&program, "an arrow that was held");
    program.save_picture("many-tabs-start");
    assert_eq!(active(&program), "n");
    // Five are closed with the mouse in one place, while another one stays active.
    for _ in 0..5 {
        program.click(199, 23);
    }
    assert_eq!(active(&program), "n");
    still(&program, "after closing five");
    program.click(FIRST.0, FIRST.1);
    assert_eq!(active(&program), "f");
    // At the side, the ones that are out of view come in.
    program.hold(FIRST, (684, 25));
    for _ in 0..30 {
        program.mouse(WM_MOUSEMOVE, 694, 25);
    }
    still(&program, "past the side");
    program.save_picture("many-tabs-held");
    program.mouse(WM_LBUTTONUP, 694, 25);
    still(&program, "let go past the side");
    let names = close(&folder, program);
    assert_eq!(names.replace('F', ""), "ghijklmnopqrst");
    // 31 times 12 pixels are three tabs more than the five in view.
    assert_eq!(names.find('F'), Some(7), "{names}");
}

/// The smallest window that Windows allows has room for one tab, and it can still be closed.
#[test]
fn tabs_in_the_smallest_window() {
    let folder = Folder::new("sort-small");
    let program = start(&folder, 3);
    let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
    unsafe { SetWindowPos(program.window, None, 0, 0, 10, 10, flags).unwrap() };
    let (width, _) = program.size();
    program.check_picture("the smallest window");
    program.save_picture("tabs-smallest");
    // Between the arrows, which end at the add button, 66 pixels before the three of the window.
    let end = width - 3 * 46 - 66 - 24;
    program.click(end - 17, 23);
    assert_eq!(active(&program), "b");
    program.click(84, 25);
    still(&program, "the arrow");
    program.click(end - 40, 25);
    assert_eq!(active(&program), "a");
    program.click(end - 17, 23);
    assert_eq!(close(&folder, program), "B");
}

/// What a list of names would do, against what the program does.
fn sorted_as_a_list(seed: u32) {
    let folder = Folder::new(&format!("sort-random-{seed}"));
    let program = wide(Program::start(&folder, &[]));
    program.text("0");
    let (mut names, mut active, mut next) = (vec!["0".to_owned()], 0, 1);
    let mut random = Random(seed);
    for step in 0..120 {
        let count = names.len();
        let width = (648 / count as i32).min(170);
        let place = |n: usize| (72 + n as i32 * width + width / 3, 25);
        match random.below(8) {
            // The ones that fit, as the place of the others depends on what was in view before.
            0 | 1 if count < 5 => {
                program.command(NEW);
                program.text(&next.to_string());
                names.push(next.to_string());
                (active, next) = (count, next + 1);
            }
            2 if count > 2 => {
                let tab = random.below(count);
                program.mouse(WM_MBUTTONUP, place(tab).0, 25);
                names.remove(tab);
                active -= usize::from(tab < active);
                active = active.min(names.len() - 1);
            }
            3 => {
                program.command(MOVE_TAB_LEFT);
                let to = active.saturating_sub(1);
                names.swap(active, to);
                active = to;
            }
            4 => {
                program.command(MOVE_TAB_RIGHT);
                let to = (active + 1).min(count - 1);
                names.swap(active, to);
                active = to;
            }
            5 => {
                program.command(NEXT_TAB);
                active = (active + 1) % count;
            }
            _ => {
                let (from, by) = (random.below(count), random.below(1200) as i32 - 600);
                program.hold(place(from), (place(from).0 + by, 25));
                if random.below(5) == 0 {
                    program.key(VK_ESCAPE);
                    program.mouse(WM_LBUTTONUP, 300, 300);
                    active = from;
                } else {
                    program.mouse(WM_LBUTTONUP, place(from).0 + by, 25);
                    let left = (from as i32 * width + by).clamp(0, (count as i32 - 1) * width);
                    let to = if by.abs() < 4 {
                        from as i32
                    } else {
                        (left + width / 2) / width
                    };
                    let name = names.remove(from);
                    names.insert(to as usize, name);
                    active = to as usize;
                }
            }
        }
        if step % 10 == 0 {
            still(&program, &format!("seed {seed}, step {step}"));
        }
    }
    program.close();
    let store = Store::new(folder.0.join("data"));
    let session = store.load();
    let texts = session.tabs.iter().map(|tab| store.text(tab.id).unwrap().to_string());
    assert_eq!(texts.collect::<Vec<_>>(), names, "seed {seed}");
    assert_eq!(session.active, active, "seed {seed}");
}

#[test]
fn sorted_as_a_list_1() {
    sorted_as_a_list(1);
}

#[test]
fn sorted_as_a_list_2() {
    sorted_as_a_list(222);
}

#[test]
fn sorted_as_a_list_3() {
    sorted_as_a_list(3333);
}

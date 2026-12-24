//! The notes of the Windows Notepad, with invented ones in its format.

#[cfg(windows)]
mod common;

use notepad_rs::{
    format::{Encoding, LineEnding},
    notepad::{notes, read},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn checksum(bytes: &[u8]) -> [u8; 4] {
    let mut sum = !0u32;
    for byte in bytes {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = if sum & 1 == 1 {
                (sum >> 1) ^ 0xEDB8_8320
            } else {
                sum >> 1
            };
        }
    }
    (!sum).to_be_bytes()
}

fn number(mut value: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    while value > 127 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}

fn units(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut bytes = number(units.len());
    bytes.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    bytes
}

/// A note without a file, or with its path, encoding and line ending.
fn note(file: Option<(&str, u8, u8)>, text: &str, unsaved: bool, changes: &[(usize, usize, &str)]) -> Vec<u8> {
    let mut body = Vec::new();
    match file {
        None => body.extend([0, 1]),
        Some((path, encoding, ending)) => {
            body.push(1);
            body.extend(units(path));
            body.extend(number(300));
            body.extend([encoding, ending]);
            // 2026-01-01 in the numbers of Windows.
            body.extend(number(134_116_992_000_000_000));
            body.extend([7; 32]);
            body.extend([0, 1]);
        }
    }
    body.extend(number(200));
    body.extend(number(200));
    body.extend([1, 0, 0, 3, 1, 1, 1]);
    body.extend(units(text));
    body.push(unsaved.into());
    let mut bytes = b"NP\0".to_vec();
    bytes.extend(&body);
    bytes.extend(checksum(&body));
    for (at, gone, new) in changes {
        let mut change = [number(*at), number(*gone)].concat();
        change.extend(units(new));
        bytes.extend(&change);
        bytes.extend(checksum(&change));
    }
    bytes
}

fn id(n: u8) -> String {
    format!("{n:02x}000000-0000-0000-0000-0000000000{n:02x}")
}

/// The folder of Notepad, with a window that has the tabs in this order.
fn state(folder: &Path, notes: &[(u8, Vec<u8>)], order: &[u8]) -> PathBuf {
    let state = folder.join("notepad");
    fs::create_dir_all(state.join("TabState")).unwrap();
    fs::create_dir_all(state.join("WindowState")).unwrap();
    for (n, bytes) in notes {
        fs::write(state.join(format!("TabState/{}.bin", id(*n))), bytes).unwrap();
        fs::write(state.join(format!("TabState/{}.0.bin", id(*n))), b"NP\x01\x0a").unwrap();
    }
    for (sequence, tabs) in [(5, &[] as &[u8]), (300, order)] {
        let mut bytes = [b"NP".to_vec(), number(sequence), vec![40, 0], number(tabs.len())].concat();
        for n in tabs {
            bytes.extend([[0, 0, 0, *n], [0; 4], [0; 4], [0, 0, 0, *n]].concat());
        }
        bytes.extend([0; 40]);
        let name = format!("WindowState/w.{}.bin", u8::from(sequence > 5));
        fs::write(state.join(name), bytes).unwrap();
    }
    state
}

fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("notepad-rs-import-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    folder
}

#[test]
fn notes_are_read() {
    let folder = folder("read");
    let all = [
        (
            1,
            note(None, "", true, &[(0, 0, "ação"), (4, 0, " 😀\rtwo"), (0, 4, "A")]),
        ),
        (2, note(Some(("C:\\a.txt", 1, 3)), "one\rtwo", true, &[])),
        (3, note(Some(("C:\\saved.txt", 4, 1)), "", false, &[])),
        (4, note(None, " \r ", true, &[])),
        // Not in the window any more: one that has its text in a file, and one that has not.
        (5, note(Some(("C:\\closed.txt", 5, 1)), "", false, &[])),
        (6, note(None, "lost: a/b", true, &[])),
    ];
    let state = state(&folder, &all, &[3, 1, 4, 2]);
    let found = notes(&state);
    let texts: Vec<_> = found
        .iter()
        .map(|note| (note.path.as_str(), note.text.as_deref()))
        .collect();
    assert_eq!(
        texts,
        [
            ("C:\\saved.txt", None),
            ("", Some("A 😀\r\ntwo")),
            ("C:\\a.txt", Some("one\ntwo")),
            ("", Some("lost: a/b")),
        ]
    );
    assert_eq!(
        (found[2].encoding, found[2].line_ending),
        (Encoding::Ansi, LineEnding::Lf)
    );
    assert_eq!(
        (found[0].encoding, found[2].since),
        (Encoding::Utf8Bom, 1_767_225_600_000)
    );
    assert_eq!(found[3].title().unwrap(), "lost ab");
    assert!(notes(&folder.join("nothing")).is_empty());
    fs::remove_dir_all(folder).unwrap();
}

/// Every cut and every changed byte gives nothing, or a note that was whole at some time.
#[test]
fn damaged_notes_are_left_out() {
    let folder = folder("damaged");
    let whole = note(None, "text", true, &[(4, 0, " more"), (0, 1, "T")]);
    let good = ["text", "text more", "Text more"];
    let check = |bytes: Vec<u8>| {
        let state = state(&folder, &[(1, bytes)], &[1]);
        let (found, unread) = read(&state);
        // A cut between two changes cannot be seen, and any other counts as unread.
        assert!(unread > 0 || found.len() == 1);
        for note in found {
            assert!(good.contains(&note.text.as_deref().unwrap()), "{note:?}");
        }
    };
    for n in 0..whole.len() {
        check(whole[..n].to_vec());
        for bit in [1, 0x80] {
            let mut bytes = whole.clone();
            bytes[n] ^= bit;
            check(bytes);
        }
    }
    // Sizes that no memory has.
    check([b"NP\0\0\x01\0\0\0\0\0\0".as_slice(), &[0xFF; 8], &[0x7F]].concat());
    fs::remove_dir_all(folder).unwrap();
}

#[cfg(windows)]
mod window {
    use super::*;
    use common::*;
    use notepad_rs::session::Store;
    use windows::Win32::UI::WindowsAndMessaging::*;

    fn start(folder: &Folder, state: &Path, files: &[&Path]) -> Program {
        Program::start_with(folder, files, &[("NOTEPAD_RS_NOTES", state.to_str().unwrap())])
    }

    fn invented(folder: &Folder) -> (PathBuf, PathBuf) {
        let saved = folder.file("saved.txt", b"saved");
        let changed = folder.file("changed.txt", b"before");
        let all = [
            (1, note(None, "first note\rmore", true, &[])),
            (2, note(Some((saved.to_str().unwrap(), 5, 1)), "", false, &[])),
            (3, note(Some((changed.to_str().unwrap(), 5, 1)), "after", true, &[])),
            (
                4,
                note(
                    Some((folder.0.join("gone.txt").to_str().unwrap(), 5, 1)),
                    "",
                    false,
                    &[],
                ),
            ),
        ];
        (state(&folder.0, &all, &[2, 1, 3, 4]), changed)
    }

    #[test]
    fn notes_come_when_they_are_wanted() {
        let folder = Folder::new("import");
        let (state, changed) = invented(&folder);
        let before = fs::read(state.join(format!("TabState/{}.bin", id(1)))).unwrap();
        let program = start(&folder, &state, &[]);
        let question = answer(&program, IDYES);
        assert!(question.starts_with("There are 4 notes"), "{question}");
        wait_for("the notes", || title(&program).starts_with("saved.txt").then_some(()));
        program.save_picture("imported");
        // The file changed after the note did, so saving asks before it writes over it.
        program.command(NEXT_TAB);
        assert_eq!(title(&program), "first note - Notepad.rs");
        program.command(NEXT_TAB);
        program.post(WM_COMMAND, SAVE, 0);
        assert!(answer(&program, IDNO).contains("changed by another program"));
        program.close();
        assert_eq!(fs::read(&changed).unwrap(), b"before");
        assert_eq!(folder.kept(), ["after", "first note\r\nmore"]);
        assert_eq!(fs::read(state.join(format!("TabState/{}.bin", id(1)))).unwrap(), before);
        let session = Store::new(folder.0.join("data")).load();
        assert!(session.offered);
        assert_eq!(session.tabs.len(), 3);

        // Only once.
        let program = start(&folder, &state, &[]);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(window_like(&program, windows::core::w!("#32770")).is_none());
        program.close();
    }

    #[test]
    fn notes_stay_away_when_they_are_not_wanted() {
        let folder = Folder::new("import-no");
        let (state, _) = invented(&folder);
        let mine = folder.file("mine.txt", b"mine");
        let program = start(&folder, &state, &[&mine]);
        answer(&program, IDNO);
        program.close();
        let session = Store::new(folder.0.join("data")).load();
        assert!(session.offered);
        assert_eq!(session.tabs.len(), 1);
    }

    /// The tabs that are there stay, and a file that is open does not come twice.
    #[test]
    fn notes_come_after_other_tabs() {
        let folder = Folder::new("import-more");
        let (state, changed) = invented(&folder);
        let program = start(&folder, &state, &[&changed]);
        answer(&program, IDYES);
        program.close();
        let names: Vec<_> = Store::new(folder.0.join("data"))
            .load()
            .tabs
            .into_iter()
            .map(|tab| tab.name)
            .collect();
        // Its other text is a note of its own.
        assert_eq!(names, ["changed.txt", "saved.txt", "first note", "changed.txt"]);
        assert_eq!(folder.kept(), ["after", "first note\r\nmore"]);
    }

    /// The Windows Notepad only goes when all of its notes are on the disk here.
    #[test]
    fn notes_are_safe_before_notepad_goes() {
        let folder = Folder::new("remove");
        let (state, _) = invented(&folder);
        let removed = folder.0.join("data/removed");
        let variables = [("NOTEPAD_RS_NOTES", state.to_str().unwrap())];
        let bad = state.join(format!("TabState/{}.bin", id(9)));
        fs::write(&bad, b"NP\0\x07").unwrap();
        let remove = Path::new("--remove-notepad");
        let program = Program::start_with(&folder, &[remove], &variables);
        assert!(answer(&program, IDYES).contains("notes (4)"));
        assert!(answer(&program, IDOK).contains("1 of its notes"));
        fs::remove_file(&bad).unwrap();
        // The program is open now, and gets the wish from a second one. Twice, which changes nothing.
        for _ in 0..2 {
            let _ = fs::remove_file(&removed);
            launch_with(&folder, &[remove], &variables);
            answer(&program, IDYES);
            wait_for("the removal", || removed.exists().then_some(()));
            assert_eq!(folder.kept(), ["after", "first note\r\nmore"]);
        }
        launch_with(&folder, &[remove], &variables);
        fs::remove_file(&removed).unwrap();
        answer(&program, IDNO);
        program.close();
        assert!(!removed.exists());
        assert_eq!(Store::new(folder.0.join("data")).load().tabs.len(), 3);
    }

    /// Git and others start Notepad with a file, and wait until it ends.
    #[test]
    fn who_starts_notepad_waits_for_the_tab() {
        use windows::Win32::{Foundation::*, System::Threading::WaitForSingleObject};
        let folder = Folder::new("wait");
        let files = [folder.file("message one.txt", b"1"), folder.file("two.txt", b"2")];
        let program = Program::start(&folder, &[]);
        let start = |file: &Path| {
            let arguments = [Path::new("--notepad"), Path::new("C:\\Windows\\notepad.exe"), file];
            launch_with(&folder, &arguments, &[]).0
        };
        let ended = |process: HANDLE, wait: u32| unsafe { WaitForSingleObject(process, wait) } == WAIT_OBJECT_0;
        let one = start(&files[0]);
        wait_for("the first", || title(&program).starts_with("message one").then_some(()));
        let two = start(&files[1]);
        wait_for("the second", || title(&program).starts_with("two").then_some(()));
        // What cannot be opened keeps nobody waiting.
        let folder_itself = start(&folder.0);
        assert!(answer(&program, IDOK).contains("It is a folder"));
        assert!(ended(folder_itself, 5000));
        assert!(!ended(one, 300) && !ended(two, 0));
        // Nobody goes on before the question has its answer, and the text is in the file.
        program.text("new ");
        program.close_unsaved(IDCANCEL);
        assert!(!ended(two, 300));
        program.close_unsaved(IDYES);
        assert!(ended(two, 5000) && !ended(one, 300));
        assert_eq!(fs::read(&files[1]).unwrap(), b"new 2");
        // The end of the window is also the end of its tabs.
        program.close();
        assert!(ended(one, 5000));
    }
}

//! Opening and saving with dialogs. The state is only held between dialogs.

use super::{app, system, with};
use notepad_rs::{
    format::{self, Encoding},
    load::patient,
    session::SHORT,
};
use ropey::Rope;
use std::{
    fs::{self, OpenOptions},
    io::{self, BufWriter},
    path::Path,
};
use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

pub fn open(window: HWND) {
    let paths = system::ask_open(window);
    with(|app| app.open(&paths));
}

/// Closes a tab, and asks first when it has text that is not saved. False when there was a question.
pub fn close(window: HWND, tab: usize) -> bool {
    let Some(asked) = with(|app| app.close_or_ask(tab)).flatten() else {
        return true;
    };
    match system::ask_to_save(window, &asked.name) {
        Some(true) => {
            save_tab(window, asked.id, false);
            // The user may have given up, or the disk may be full.
            let is_unsaved = with(|app| app.tab(asked.id).is_none_or(|tab| tab.is_unsaved()));
            if is_unsaved != Some(false) {
                return false;
            }
        }
        Some(false) => {}
        None => return false,
    }
    with(|app| app.close_asked(asked));
    false
}

/// Saves the active tab.
pub fn save(window: HWND, ask: bool) {
    if let Some(id) = with(|app| app.tabs[app.active].id) {
        save_tab(window, id, ask);
    }
}

fn save_tab(window: HWND, id: u64, ask: bool) {
    let now = with(|app| {
        let tab = app.tab(id)?;
        Some((tab.path.clone(), tab.name.clone(), tab.stamp))
    });
    let Some(Some((path, name, stamp))) = now else { return };
    let path = match path {
        Some(path) if !ask => {
            // Also when there was no file and now there is one.
            let changed = app::stamp(&path).is_some_and(|now| Some(now) != stamp);
            let question = format!("{name} was changed by another program.\n\nReplace it with the text of this tab?");
            if changed && !system::message(window, &question, MB_YESNO | MB_DEFBUTTON2) {
                return;
            }
            path
        }
        _ => match system::ask_save(window, &name) {
            Some(path) => path,
            None => return,
        },
    };
    let text = with(|app| {
        let doc = app.tab(id)?.doc.as_ref()?;
        Some((doc.text().clone(), doc.revision(), doc.encoding))
    });
    let Some(Some((text, revision, mut encoding))) = text else {
        return;
    };
    if format::size(&text, encoding).is_err() {
        let question = "This file is ANSI, which cannot store some of the characters.\n\nSave it as UTF-8?";
        if !system::message(window, question, MB_YESNO) {
            return;
        }
        encoding = Encoding::Utf8;
    }
    // The text is kept first: if writing stops half way, it is still in the session.
    with(|app| app.keep_now());
    match write(&path, &text, encoding) {
        Ok(stamp) => {
            with(|app| app.saved(id, revision, path, encoding, stamp));
        }
        Err(error) => {
            let text = format!("{} could not be saved.\n\n{error}", path.display());
            system::message(window, &text, MB_OK);
        }
    }
}

/// Writes over the file instead of replacing it, which keeps its permissions, links and attributes.
/// Gives when it was changed.
fn write(path: &Path, text: &Rope, encoding: Encoding) -> io::Result<Option<u64>> {
    let size = format::size(text, encoding).map_err(io::Error::other)?;
    let is_new = !path.exists();
    let mut open = OpenOptions::new();
    open.write(true).create(true).truncate(false);
    let file = patient(&SHORT, || open.open(path))?;
    // The size comes first. When there is no room for it, the file stays as it was.
    if let Err(error) = patient(&SHORT, || file.set_len(size)) {
        drop(file);
        if is_new {
            let _ = fs::remove_file(path);
        }
        return Err(error);
    }
    let mut file = BufWriter::with_capacity(256 * 1024, file);
    format::write(text, encoding, &mut file)?;
    file.into_inner()?.sync_all()?;
    // Some disks only decide the time when the file is closed.
    Ok(app::stamp(path))
}

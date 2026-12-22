//! Opening and saving with dialogs. The state is only held between dialogs.

use super::{app, system, with};
use notepad_rs::format::Encoding;
use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
};
use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

pub fn open(window: HWND) {
    for path in system::ask_open(window) {
        with(|app| app.open(&path));
    }
}

pub fn save(window: HWND, ask: bool) {
    let now = with(|app| {
        let tab = &app.tabs[app.active];
        (tab.id, tab.path.clone(), tab.name.clone(), tab.stamp)
    });
    let Some((id, path, name, stamp)) = now else { return };
    let path = match path {
        Some(path) if !ask => {
            let changed = stamp.is_some() && app::stamp(&path).is_some_and(|now| Some(now) != stamp);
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
    let encode = |encoding: Option<Encoding>| {
        with(|app| {
            let doc = app.tabs.iter_mut().find(|tab| tab.id == id)?.doc.as_mut()?;
            doc.encoding = encoding.unwrap_or(doc.encoding);
            Some(doc.encode(doc.encoding))
        })
        .flatten()
    };
    let bytes = match encode(None) {
        Some(Ok(bytes)) => bytes,
        Some(Err(_)) => {
            let question = "This file is ANSI, which cannot store some of the characters.\n\nSave it as UTF-8?";
            if !system::message(window, question, MB_YESNO) {
                return;
            }
            let Some(Ok(bytes)) = encode(Some(Encoding::Utf8)) else {
                return;
            };
            bytes
        }
        None => return,
    };
    // The text is kept first: if writing stops half way, it is still in the session.
    with(|app| app.keep_now());
    match write(&path, &bytes) {
        Ok(()) => {
            with(|app| app.saved(id, path));
        }
        Err(error) => {
            let text = format!("{} could not be saved.\n\n{error}", path.display());
            system::message(window, &text, MB_OK);
        }
    }
}

/// Writes over the file instead of replacing it, which keeps its permissions, links and attributes.
fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

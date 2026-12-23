//! What is kept between two runs: the open tabs, and all text that was not saved to a file.
//!
//! Files are written by one thread of its own, so typing never waits for the disk.

use crate::{
    format::{Encoding, LineEnding},
    load::{load_kept, patient},
};
use ropey::Rope;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

const FILE: &str = "session.json";
/// The extension of files that are not whole yet.
const NEW: &str = "new";
/// Larger ones only come from a damaged list.
const LAST_ID: u64 = u64::MAX / 2;
/// For files that another program has for a moment, in milliseconds.
pub const SHORT: [u64; 4] = [10, 40, 150, 400];
const LONG: [u64; 6] = [10, 40, 150, 400, 1000, 1500];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tab {
    /// Names the copy of the unsaved text.
    pub id: u64,
    pub name: String,
    pub path: Option<String>,
    pub unsaved: bool,
    pub encoding: Encoding,
    pub line_ending: LineEnding,
    pub anchor: usize,
    pub caret: usize,
    /// The line at the top of the window.
    pub top: usize,
    /// When the file was last changed, in milliseconds, the last time it was read or written.
    pub stamp: Option<u64>,
}

/// How the text is written. The size comes from the zoom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Font {
    /// Of the family, in English.
    pub name: String,
    /// From 1 to 999. 400 is the regular one.
    pub weight: u16,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            name: "Consolas".into(),
            weight: 400,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// Closed tabs that can be opened again, the last one at the end.
    pub closed: Vec<Tab>,
    /// Left, top, right and bottom of the window.
    pub window: Option<[i32; 4]>,
    pub maximized: bool,
    /// In percent. Nothing is the normal size.
    pub zoom: Option<u32>,
    /// Long lines go on past the side of the window.
    pub no_wrap: bool,
    /// Nothing is the usual one.
    pub font: Option<Font>,
    /// The offer to import the notes of the Windows Notepad had its answer.
    pub offered: bool,
}

pub struct Store {
    folder: PathBuf,
}

impl Store {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    pub fn load(&self) -> Session {
        // Going on without the list would replace it.
        match patient(&LONG, || fs::read(self.folder.join(FILE))) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(session) => self.complete(session),
                Err(_) => self.recover(),
            },
            // Text without a list of tabs is still someone's text.
            Err(_) => self.recover(),
        }
    }

    /// A text that the list does not name was kept just before the program was stopped, or the list
    /// is damaged. It gets a tab, as the next save would delete it.
    fn complete(&self, mut session: Session) -> Session {
        let mut texts = HashSet::new();
        let mut names = HashSet::new();
        let kept: Vec<u64> = self.kept().map(|(id, _)| id).collect();
        let mut last = kept.iter().copied().max().unwrap_or(0);
        let mut only_once = |tab: &Tab| !tab.unsaved || (tab.id <= LAST_ID && texts.insert(tab.id));
        session.tabs.retain(&mut only_once);
        session.closed.retain(&mut only_once);
        let all = || session.tabs.iter().chain(&session.closed);
        last = all().map(|tab| tab.id).filter(|id| *id <= LAST_ID).fold(last, u64::max);
        names.extend(&texts);
        for tab in session
            .tabs
            .iter_mut()
            .chain(&mut session.closed)
            .filter(|tab| !tab.unsaved)
        {
            if tab.id > LAST_ID || !names.insert(tab.id) || self.text_path(tab.id).exists() {
                last += 1;
                tab.id = last;
                names.insert(last);
            }
        }
        let mut lost: Vec<u64> = kept.into_iter().filter(|id| !texts.contains(id)).collect();
        lost.sort_unstable();
        session.tabs.extend(lost.into_iter().map(recovered));
        session
    }

    /// Without a readable list of tabs, every kept text becomes one.
    fn recover(&self) -> Session {
        let _ = fs::rename(self.folder.join(FILE), self.folder.join("session.bad.json"));
        let mut ids: Vec<u64> = self.kept().map(|(id, _)| id).collect();
        ids.sort_unstable();
        Session {
            tabs: ids.into_iter().map(recovered).collect(),
            ..Session::default()
        }
    }

    fn kept(&self) -> impl Iterator<Item = (u64, PathBuf)> + use<> {
        let entries = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        entries.filter_map(|entry| {
            let path = entry.path();
            Some((text_id(&path)?, path))
        })
    }

    pub fn text(&self, id: u64) -> io::Result<Rope> {
        patient(&SHORT, || load_kept(&self.text_path(id)))
    }

    fn text_path(&self, id: u64) -> PathBuf {
        self.folder.join(format!("{id}.txt"))
    }

    /// Texts first, then the list that names them, then the removal of what it no longer names.
    /// Stopping at any point loses nothing. Gives the texts that the list names and that are not
    /// there, which happens when someone cleans the folder.
    pub fn save(&self, session: &Session, texts: &[(u64, Rope)]) -> io::Result<Vec<u64>> {
        fs::create_dir_all(&self.folder)?;
        for (id, text) in texts {
            replace(&self.text_path(*id), |file| text.write_to(file))?;
        }
        let list = serde_json::to_vec(session)?;
        replace(&self.folder.join(FILE), |file| io::Write::write_all(file, &list))?;
        let tabs = session.tabs.iter().chain(&session.closed);
        let mut named: HashSet<u64> = tabs.filter(|tab| tab.unsaved).map(|tab| tab.id).collect();
        for entry in fs::read_dir(&self.folder)?.flatten() {
            let path = entry.path();
            let is_kept = text_id(&path).map(|id| named.remove(&id));
            // A file that was not whole when the program was stopped.
            let half = path.extension().is_some_and(|kind| kind == NEW);
            if is_kept == Some(false) || half {
                let _ = fs::remove_file(path);
            }
        }
        Ok(named.into_iter().collect())
    }
}

fn text_id(path: &Path) -> Option<u64> {
    let id = path.file_name()?.to_str()?.strip_suffix(".txt")?;
    id.parse().ok().filter(|id| *id <= LAST_ID)
}

fn recovered(id: u64) -> Tab {
    Tab {
        id,
        name: format!("Recovered {id}"),
        unsaved: true,
        ..Tab::default()
    }
}

/// Writes a file whole or not at all.
fn replace(path: &Path, write: impl FnOnce(&mut io::BufWriter<fs::File>) -> io::Result<()>) -> io::Result<()> {
    let new = path.with_extension(NEW);
    let file = patient(&SHORT, || fs::File::create(&new))?;
    let mut file = io::BufWriter::with_capacity(64 * 1024, file);
    write(&mut file)?;
    file.into_inner()?.sync_all()?;
    patient(&SHORT, || fs::rename(&new, path))
}

/// Comes when everything is on the disk, with what `Store::save` gives.
pub type Saved = mpsc::Receiver<io::Result<Vec<u64>>>;

struct Job {
    session: Session,
    texts: Vec<(u64, Rope)>,
    answer: mpsc::Sender<io::Result<Vec<u64>>>,
}

/// Saves sessions in order, on its own thread.
pub struct Saver {
    jobs: mpsc::Sender<Job>,
}

impl Saver {
    /// `wake` runs on the other thread after each answer.
    pub fn new(store: Store, wake: impl Fn() + Send + 'static) -> Self {
        let (jobs, received) = mpsc::channel::<Job>();
        thread::spawn(move || {
            for Job { session, texts, answer } in received {
                let saved = store.save(&session, &texts);
                // The memory of texts that were closed meanwhile is free before the answer is there.
                drop(texts);
                let _ = answer.send(saved);
                wake();
            }
        });
        Self { jobs }
    }

    pub fn save(&self, session: Session, texts: Vec<(u64, Rope)>) -> Saved {
        let (answer, result) = mpsc::channel();
        let _ = self.jobs.send(Job { session, texts, answer });
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: [u64; 0] = [];

    fn store(name: &str) -> Store {
        let folder = std::env::temp_dir().join(format!("notepad-rs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        Store::new(folder)
    }

    fn tab(id: u64, unsaved: bool) -> Tab {
        Tab {
            id,
            unsaved,
            ..Tab::default()
        }
    }

    #[test]
    fn a_session_comes_back() {
        let store = store("back");
        assert_eq!(store.load(), Session::default());
        let mut session = Session {
            tabs: vec![tab(1, true), tab(2, false)],
            closed: vec![tab(3, true)],
            active: 1,
            window: Some([1, 2, 3, 4]),
            maximized: true,
            zoom: Some(120),
            no_wrap: true,
            font: Some(Font {
                name: "Yu Gothic".into(),
                weight: 300,
            }),
            offered: true,
        };
        let texts = [(1, "ação\r\n😀".into()), (3, "closed".into())];
        assert_eq!(store.save(&session, &texts).unwrap(), NONE);
        assert_eq!(store.load(), session);
        assert_eq!(store.text(1).unwrap(), "ação\r\n😀");

        // Only texts that are still named stay, also without being sent again, and files that were
        // not finished go.
        session.closed.clear();
        fs::write(store.folder.join("9.new"), "half").unwrap();
        assert_eq!(store.save(&session, &[]).unwrap(), NONE);
        assert!(store.text(1).is_ok());
        assert!(store.text(3).is_err());
        assert_eq!(fs::read_dir(&store.folder).unwrap().count(), 2);

        // Someone cleans the folder while the program is open.
        fs::remove_dir_all(&store.folder).unwrap();
        assert_eq!(store.save(&session, &[]).unwrap(), [1]);
        assert_eq!(store.save(&session, &texts[..1]).unwrap(), NONE);
        assert_eq!(store.load(), session);
        fs::remove_dir_all(store.folder).unwrap();
    }

    #[test]
    fn a_broken_list_does_not_lose_text() {
        let store = store("broken");
        let session = Session {
            tabs: vec![tab(7, true)],
            ..Session::default()
        };
        store.save(&session, &[(7, "text".into())]).unwrap();
        fs::write(store.folder.join(FILE), "{").unwrap();
        let tabs = store.load().tabs;
        assert_eq!((tabs.len(), tabs[0].id, tabs[0].unsaved), (1, 7, true));
        assert_eq!(store.text(7).unwrap(), "text");
        fs::remove_dir_all(store.folder).unwrap();
    }

    #[test]
    fn the_last_save_wins() {
        let place = store("order");
        let folder = place.folder.clone();
        let (wake, woken) = mpsc::channel();
        let saver = Saver::new(place, move || wake.send(()).unwrap());
        let session = Session {
            tabs: vec![tab(1, true)],
            ..Session::default()
        };
        for n in 0..20 {
            saver.save(session.clone(), vec![(1, n.to_string().into())]);
        }
        let last = saver.save(session, vec![(1, "last".into())]);
        last.recv().unwrap().unwrap();
        assert_eq!(woken.iter().take(21).count(), 21);
        assert_eq!(Store::new(folder.clone()).text(1).unwrap(), "last");
        fs::remove_dir_all(folder).unwrap();
    }
}

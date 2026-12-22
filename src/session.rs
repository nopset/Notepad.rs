//! What is kept between two runs: the open tabs, and all text that was not saved to a file.
//!
//! Files are written by one thread of its own, so typing never waits for the disk.

use crate::{
    format::{Encoding, LineEnding},
    load::load_kept,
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
/// Larger ones only come from a damaged list.
const LAST_ID: u64 = u64::MAX / 2;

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
}

pub struct Store {
    folder: PathBuf,
}

impl Store {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    pub fn load(&self) -> Session {
        match fs::read(self.folder.join(FILE)) {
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
        let mut last = self.kept().map(|(id, _)| id).max().unwrap_or(0);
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
        let mut lost: Vec<u64> = self.kept().map(|(id, _)| id).filter(|id| !texts.contains(id)).collect();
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
            let id = path.file_name()?.to_str()?.strip_suffix(".txt")?;
            Some((id.parse().ok().filter(|id| *id <= LAST_ID)?, path))
        })
    }

    pub fn text(&self, id: u64) -> io::Result<Rope> {
        load_kept(&self.text_path(id))
    }

    fn text_path(&self, id: u64) -> PathBuf {
        self.folder.join(format!("{id}.txt"))
    }

    /// Texts first, then the list that names them, then the removal of what it no longer names.
    /// Stopping at any point loses nothing.
    pub fn save(&self, session: &Session, texts: &[(u64, Rope)]) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        for (id, text) in texts {
            replace(&self.text_path(*id), |file| text.write_to(file))?;
        }
        let list = serde_json::to_vec(session)?;
        replace(&self.folder.join(FILE), |file| io::Write::write_all(file, &list))?;
        let tabs = session.tabs.iter().chain(&session.closed);
        let named: HashSet<u64> = tabs.filter(|tab| tab.unsaved).map(|tab| tab.id).collect();
        for (id, path) in self.kept() {
            if !named.contains(&id) {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }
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
    let new = path.with_extension("new");
    let mut file = io::BufWriter::new(fs::File::create(&new)?);
    write(&mut file)?;
    file.into_inner()?.sync_all()?;
    fs::rename(new, path)
}

struct Job {
    session: Session,
    texts: Vec<(u64, Rope)>,
    answer: mpsc::Sender<io::Result<()>>,
}

/// Saves sessions in order, on its own thread.
pub struct Saver {
    jobs: mpsc::Sender<Job>,
}

impl Saver {
    pub fn new(store: Store) -> Self {
        let (jobs, received) = mpsc::channel::<Job>();
        thread::spawn(move || {
            for job in received {
                let _ = job.answer.send(store.save(&job.session, &job.texts));
            }
        });
        Self { jobs }
    }

    /// The answer arrives when everything is on the disk.
    pub fn save(&self, session: Session, texts: Vec<(u64, Rope)>) -> mpsc::Receiver<io::Result<()>> {
        let (answer, result) = mpsc::channel();
        let _ = self.jobs.send(Job { session, texts, answer });
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        };
        let texts = [(1, "ação\r\n😀".into()), (3, "closed".into())];
        store.save(&session, &texts).unwrap();
        assert_eq!(store.load(), session);
        assert_eq!(store.text(1).unwrap(), "ação\r\n😀");

        // Only texts that are still named stay, also without being sent again.
        session.closed.clear();
        store.save(&session, &[]).unwrap();
        assert!(store.text(1).is_ok());
        assert!(store.text(3).is_err());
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
        let saver = Saver::new(place);
        let session = Session {
            tabs: vec![tab(1, true)],
            ..Session::default()
        };
        for n in 0..20 {
            saver.save(session.clone(), vec![(1, n.to_string().into())]);
        }
        let last = saver.save(session, vec![(1, "last".into())]);
        last.recv().unwrap().unwrap();
        assert_eq!(Store::new(folder.clone()).text(1).unwrap(), "last");
        fs::remove_dir_all(folder).unwrap();
    }
}

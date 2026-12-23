//! Reads the notes that are open in the Notepad of Windows 11, and never changes them.
//!
//! Microsoft does not document the format. This follows the research in
//! <https://github.com/ogmini/Notepad-State-Library>. Whatever does not match its checksum is
//! left out, so another format gives no notes instead of wrong ones.

use crate::format::{Encoding, LineEnding};
use std::{fs, path::Path, time::SystemTime};

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// Empty for a note without a file.
    pub path: String,
    /// None when the file has all of the text.
    pub text: Option<String>,
    pub encoding: Encoding,
    pub line_ending: LineEnding,
    /// When the changes that are not in the file began, in milliseconds since 1970.
    pub since: u64,
}

impl Note {
    /// The first words, as a name for a note without a file.
    pub fn title(&self) -> Option<String> {
        let text = self.text.as_ref()?;
        let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
        let fits = |c: &char| !c.is_control() && !r#"\/:*?"<>|"#.contains(*c);
        let name: String = line.chars().filter(fits).take(40).collect();
        let name = name.trim().trim_end_matches('.');
        (!name.is_empty()).then(|| name.to_owned())
    }
}

/// The notes in the folder where Notepad keeps its state, in the order of its tabs.
pub fn notes(state: &Path) -> Vec<Note> {
    read(state).0
}

/// The notes, and how many files there are that could not be read, or not all of them.
pub fn read(state: &Path) -> (Vec<Note>, usize) {
    let mut unread = 0;
    let order = order(&state.join("WindowState"));
    let mut found = Vec::new();
    for entry in fs::read_dir(state.join("TabState")).into_iter().flatten().flatten() {
        let path = entry.path();
        // Names with one more dot are about the selection.
        let id = path.file_stem().and_then(|name| name.to_str()).unwrap_or_default();
        if path.extension().is_none_or(|kind| kind != "bin") || id.contains('.') {
            continue;
        }
        let place = order.iter().position(|tab| tab.eq_ignore_ascii_case(id));
        let changed = entry.metadata().and_then(|data| data.modified());
        let bytes = fs::read(&path).ok();
        let Some((note, whole)) = bytes.as_ref().and_then(|bytes| note(bytes)) else {
            unread += 1;
            continue;
        };
        unread += usize::from(!whole);
        // Without a tab, only text that is nowhere else counts.
        if let Some(note) = note.filter(|note| place.is_some() || note.text.is_some()) {
            let place = place.unwrap_or(usize::MAX);
            found.push((place, changed.unwrap_or(SystemTime::UNIX_EPOCH), note));
        }
    }
    found.sort_by_key(|(place, changed, _)| (*place, *changed));
    (found.into_iter().map(|(.., note)| note).collect(), unread)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        bytes.starts_with(b"NP").then_some(Self { bytes, at: 2 })
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let part = self.bytes.get(self.at..self.at.checked_add(count)?)?;
        self.at += count;
        Some(part)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    /// Seven bits in each byte, the lowest first. The last byte has no eighth bit.
    fn number(&mut self) -> Option<u64> {
        let mut number = 0;
        for shift in (0..63).step_by(7) {
            let byte = self.byte()?;
            number |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Some(number);
            }
        }
        None
    }

    fn units(&mut self) -> Option<Vec<u16>> {
        let count = usize::try_from(self.number()?).ok()?;
        let bytes = self.take(count.checked_mul(2)?)?;
        let units = bytes.as_chunks().0.iter().map(|two| u16::from_le_bytes(*two));
        Some(units.collect())
    }

    /// Whether the checksum that comes now is the one of the bytes from `start` to here.
    fn is_whole(&mut self, start: usize) -> bool {
        let sum = checksum(&self.bytes[start..self.at]);
        self.take(4) == Some(&sum.to_be_bytes())
    }
}

/// CRC-32, as in ZIP files.
fn checksum(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut n = 0;
        while n < 256 {
            let (mut value, mut bit) = (n as u32, 0);
            while bit < 8 {
                value = (value >> 1) ^ ((value & 1) * 0xEDB8_8320);
                bit += 1;
            }
            table[n] = value;
            n += 1;
        }
        table
    };
    let next = |sum: u32, byte: &u8| (sum >> 8) ^ TABLE[(sum as u8 ^ byte) as usize];
    !bytes.iter().fold(!0, next)
}

/// The note, unless it is empty, and whether nothing is left after it that cannot be read. None for
/// what is not a note.
fn note(bytes: &[u8]) -> Option<(Option<Note>, bool)> {
    let mut from = Reader::new(bytes)?;
    from.number()?;
    let start = from.at;
    let mut note = Note {
        path: String::new(),
        text: None,
        encoding: Encoding::default(),
        line_ending: LineEnding::default(),
        since: 0,
    };
    match from.number()? {
        0 => {
            from.byte()?;
        }
        1 => {
            note.path = String::from_utf16(&from.units()?).ok()?;
            // The size of the file.
            from.number()?;
            note.encoding = match from.byte()? {
                1 => Encoding::Ansi,
                2 => Encoding::Utf16Le,
                3 => Encoding::Utf16Be,
                4 => Encoding::Utf8Bom,
                _ => Encoding::Utf8,
            };
            note.line_ending = match from.byte()? {
                2 => LineEnding::Cr,
                3 => LineEnding::Lf,
                _ => LineEnding::CrLf,
            };
            // Windows counts in 100 nanoseconds since 1601.
            note.since = (from.number()? / 10_000).saturating_sub(11_644_473_600_000);
            // The hash of the file, and two bytes that nobody explained.
            from.take(32 + 2)?;
        }
        _ => return None,
    }
    // The selection, word wrap, direction and signs for control characters.
    from.number()?;
    from.number()?;
    from.take(3)?;
    let more = from.number()?;
    from.take(usize::try_from(more).ok()?)?;
    let mut units = from.units()?;
    let mut unsaved = from.byte()? != 0;
    if !from.is_whole(start) {
        return None;
    }
    // What was typed since then. The last change may be half written.
    let mut read = from.at;
    while let Some((at, gone, new)) = change(&mut from) {
        let Some(end) = at.checked_add(gone).filter(|end| *end <= units.len()) else {
            break;
        };
        units.splice(at..end, new);
        unsaved = true;
        read = from.at;
    }
    let whole = read == bytes.len();
    let text = String::from_utf16_lossy(&units);
    if note.path.is_empty() {
        if text.trim().is_empty() {
            return Some((None, whole));
        }
    } else if !unsaved {
        return Some((Some(note), whole));
    }
    // In the window of Notepad lines end in \r.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    note.text = Some(match note.line_ending {
        LineEnding::Lf => text,
        other => text.replace('\n', other.as_str()),
    });
    Some((Some(note), whole))
}

fn change(from: &mut Reader) -> Option<(usize, usize, Vec<u16>)> {
    let start = from.at;
    let at = usize::try_from(from.number()?).ok()?;
    let gone = usize::try_from(from.number()?).ok()?;
    let new = from.units()?;
    from.is_whole(start).then_some((at, gone, new))
}

/// The names of the tabs of all windows. Each window has two files, and the one with the higher
/// number is the last.
fn order(folder: &Path) -> Vec<String> {
    let mut windows: Vec<(String, u64, Vec<String>)> = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let window = name.split('.').next().unwrap_or_default().to_owned();
        let Some((number, tabs)) = fs::read(entry.path()).ok().and_then(|bytes| tabs(&bytes)) else {
            continue;
        };
        match windows.iter_mut().find(|(other, ..)| *other == window) {
            Some(known) if known.1 < number => *known = (window, number, tabs),
            Some(_) => {}
            None => windows.push((window, number, tabs)),
        }
    }
    windows.into_iter().flat_map(|(.., tabs)| tabs).collect()
}

fn tabs(bytes: &[u8]) -> Option<(u64, Vec<String>)> {
    let mut from = Reader::new(bytes)?;
    let number = from.number()?;
    from.number()?;
    from.byte()?;
    let count = from.number()?;
    let mut tabs = Vec::new();
    for _ in 0..count {
        let id = from.take(16)?;
        // The first three parts of a GUID have their lowest byte first.
        let order = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
        let mut name = String::new();
        for (n, byte) in order.into_iter().enumerate() {
            if [4, 6, 8, 10].contains(&n) {
                name.push('-');
            }
            name += &format!("{:02x}", id[byte]);
        }
        tabs.push(name);
    }
    Some((number, tabs))
}

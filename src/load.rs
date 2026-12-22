//! Reads files into the rope. A large file is read in small blocks, by a few threads at once, so
//! that it is never in memory twice.

use crate::format::{self, Encoding, LineEnding};
use memchr::memchr_iter;
use ropey::{Rope, RopeBuilder};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
    thread,
};

/// Smaller files are read at once.
const LARGE: u64 = if cfg!(test) { 500 } else { 1 << 20 };
/// Small in the tests, so that blocks end at every kind of place.
const BLOCK: usize = if cfg!(test) { 61 } else { 256 * 1024 };
/// More threads gain little, and leave nothing for the rest of the computer.
const THREADS: u64 = 4;

pub struct Loaded {
    pub text: Rope,
    pub encoding: Encoding,
    pub line_ending: LineEnding,
}

pub fn load(path: &Path) -> io::Result<Loaded> {
    let length = fs::metadata(path)?.len();
    if length >= LARGE
        && let Some(loaded) = load_utf8(path, length, true)?
    {
        return Ok(loaded);
    }
    let file = format::decode(&fs::read(path)?);
    Ok(Loaded {
        text: Rope::from_str(&file.text),
        encoding: file.encoding,
        line_ending: file.line_ending,
    })
}

/// Reads text that this program kept, which is UTF-8 without a mark at the start.
pub fn load_kept(path: &Path) -> io::Result<Rope> {
    let length = fs::metadata(path)?.len();
    if length >= LARGE
        && let Some(loaded) = load_utf8(path, length, false)?
    {
        return Ok(loaded.text);
    }
    let text = String::from_utf8(fs::read(path)?);
    let text = text.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(Rope::from_str(&text))
}

/// None when the file has another encoding, or changes while it is read.
fn load_utf8(path: &Path, length: u64, look_for_mark: bool) -> io::Result<Option<Loaded>> {
    let mut file = File::open(path)?;
    let mut head = [0; 3];
    file.read_exact(&mut head)?;
    let marked = look_for_mark && head == *b"\xEF\xBB\xBF";
    if look_for_mark && (head.starts_with(b"\xFF\xFE") || head.starts_with(b"\xFE\xFF")) {
        return Ok(None);
    }
    let start = if marked { 3 } else { 0 };
    let cores = thread::available_parallelism().map_or(1, |cores| cores.get() as u64);
    let parts = cores.min(THREADS).min(length / LARGE).max(1);
    let mut edges = vec![start];
    for part in 1..parts {
        edges.push(edge(&mut file, length / parts * part)?);
    }
    edges.push(length);
    drop(file);

    let read: Vec<io::Result<Option<Part>>> = thread::scope(|threads| {
        let ranges = edges.windows(2).map(|two| two[0]..two[1]);
        let running: Vec<_> = ranges.map(|range| threads.spawn(|| read_part(path, range))).collect();
        running
            .into_iter()
            .map(|part| part.join().expect("reading does not panic"))
            .collect()
    });
    let mut text = Rope::new();
    let (mut pairs, mut feeds, mut returns) = (0, 0, 0);
    for part in read {
        let Some(part) = part? else { return Ok(None) };
        if text.len_bytes() == 0 {
            text = part.text;
        } else {
            text.append(part.text);
        }
        pairs += part.pairs;
        feeds += part.feeds;
        returns += part.returns;
    }
    if fs::metadata(path)?.len() != length {
        return Ok(None);
    }
    Ok(Some(Loaded {
        text,
        encoding: if marked { Encoding::Utf8Bom } else { Encoding::Utf8 },
        line_ending: LineEnding::most(pairs, feeds, returns),
    }))
}

/// A place near `at` that is not inside a character nor between \r and \n.
fn edge(file: &mut File, at: u64) -> io::Result<u64> {
    let mut near = [0; 5];
    file.seek(SeekFrom::Start(at - 1))?;
    file.read_exact(&mut near)?;
    let inside = |n: &usize| near[*n] & 0xC0 == 0x80 || (near[*n] == b'\n' && near[*n - 1] == b'\r');
    let first = (1..5).find(|n| !inside(n));
    // Without one, the text is not UTF-8, and reading it will say so.
    Ok(at - 1 + first.unwrap_or(1) as u64)
}

struct Part {
    text: Rope,
    pairs: usize,
    feeds: usize,
    returns: usize,
}

fn read_part(path: &Path, range: Range<u64>) -> io::Result<Option<Part>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(range.start))?;
    let mut left = (range.end - range.start) as usize;
    let mut builder = RopeBuilder::new();
    let (mut pairs, mut feeds, mut returns) = (0, 0, 0);
    #[allow(clippy::useless_vec, reason = "it is too large for the stack outside of the tests")]
    let mut block = vec![0; BLOCK];
    // The start of a character, or a \r, that waits for what comes after it.
    let mut waiting = 0;
    while left > 0 {
        let size = left.min(BLOCK - waiting);
        match file.read_exact(&mut block[waiting..waiting + size]) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            result => result?,
        }
        left -= size;
        let filled = &block[..waiting + size];
        let mut whole = match std::str::from_utf8(filled) {
            Ok(_) => filled.len(),
            Err(error) if error.error_len().is_none() && left > 0 => error.valid_up_to(),
            Err(_) => return Ok(None),
        };
        if left > 0 && whole > 1 && filled[whole - 1] == b'\r' {
            whole -= 1;
        }
        // Checked just above, up to here.
        let text = std::str::from_utf8(&filled[..whole]).expect("it was valid");
        let bytes = text.as_bytes();
        // Files have one kind of line ending, nearly always, so one of these finds nothing.
        let mut with_return = 0;
        for at in memchr_iter(b'\r', bytes) {
            if bytes.get(at + 1) == Some(&b'\n') {
                pairs += 1;
                with_return += 1;
            } else {
                returns += 1;
            }
        }
        feeds += memchr_iter(b'\n', bytes).count() - with_return;
        builder.append(text);
        waiting = filled.len() - whole;
        block.copy_within(whole..whole + waiting, 0);
    }
    Ok(Some(Part {
        text: builder.finish(),
        pairs,
        feeds,
        returns,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same as reading everything at once, wherever blocks and parts end.
    #[test]
    fn large_files_are_read_as_small_ones() {
        let folder = std::env::temp_dir().join(format!("notepad-rs-load-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("large.txt");
        let kinds: [&[u8]; 9] = [
            "ação 😀\r\n".as_bytes(),
            "€\n".as_bytes(),
            b"\r\n",
            b"a\r",
            "😀".as_bytes(),
            b"\r\r\n\n",
            b"a\xE7\r\n",
            b"plain text without any end ",
            b"\xEF\xBB\xBF",
        ];
        for kind in kinds {
            for head in [&b""[..], b"a", b"ab", b"abc", b"\xEF\xBB\xBF", b"\xFF\xFE", b"\xE2\x82"] {
                for tail in [&b""[..], b"\r", b"\xE2\x82"] {
                    let mut bytes = head.to_vec();
                    while bytes.len() < 2_200 {
                        bytes.extend(kind);
                    }
                    bytes.extend(tail);
                    fs::write(&path, &bytes).unwrap();
                    let expected = format::decode(&bytes);
                    let loaded = load(&path).unwrap();
                    assert!(loaded.text == expected.text.as_str(), "{kind:?} after {head:?}");
                    assert_eq!(loaded.encoding, expected.encoding, "{kind:?} after {head:?}");
                    assert_eq!(loaded.line_ending, expected.line_ending, "{kind:?} after {head:?}");
                    assert_eq!(loaded.text.len_lines(), Rope::from_str(&expected.text).len_lines());
                    match std::str::from_utf8(&bytes) {
                        Ok(text) => assert!(load_kept(&path).unwrap() == text),
                        Err(_) => assert!(load_kept(&path).is_err()),
                    }
                }
            }
        }
        fs::remove_dir_all(folder).unwrap();
    }
}

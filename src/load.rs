//! Reads files into the rope. A large file is read in small blocks, and the most common kind by a
//! few threads at once, so that it is never in memory twice.

use crate::format::{self, Encoding, LineEnding, LineEndings};
use encoding_rs::{DecoderResult, UTF_16BE, UTF_16LE, WINDOWS_1252};
use ropey::{Rope, RopeBuilder};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
    thread,
    time::Duration,
};

/// Smaller files are read at once.
const LARGE: u64 = if cfg!(test) { 500 } else { 1 << 20 };
/// Small in the tests, so that blocks end at every kind of place.
const BLOCK: usize = if cfg!(test) { 61 } else { 256 * 1024 };
/// The most that is read from a file that says it is smaller. Some of Linux say that they are
/// empty, and a few of these never end.
const UNSAID: u64 = 64 << 20;
/// More threads gain little, and leave nothing for the rest of the computer.
const THREADS: u64 = 4;

pub struct Loaded {
    pub text: Rope,
    pub encoding: Encoding,
    pub line_ending: LineEnding,
}

/// Tries again when another program has the file, as the ones that look for viruses or make copies
/// do for a moment. `waits` are in milliseconds.
pub fn patient<T>(waits: &[u64], mut run: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    // Of Windows: no access, two for parts that are in use, and a file that is mapped in memory.
    let in_use = |error: &io::Error| matches!(error.raw_os_error(), Some(5 | 32 | 33 | 1224));
    for wait in waits {
        match run() {
            Err(error) if in_use(&error) => thread::sleep(Duration::from_millis(*wait)),
            result => return result,
        }
    }
    run()
}

pub fn load(path: &Path) -> io::Result<Loaded> {
    let mut file = File::open(path)?;
    #[cfg(windows)]
    if !is_on_disk(&file) {
        return Err(io::Error::other("It is not a file."));
    }
    let mut length = file.metadata()?.len();
    if length < LARGE {
        let mut bytes = Vec::with_capacity(length as usize);
        if file.take(UNSAID).read_to_end(&mut bytes)? as u64 == UNSAID {
            return Err(io::Error::other("It is not a file."));
        }
        let file = format::decode(&bytes);
        return Ok(Loaded {
            text: Rope::from_str(&file.text),
            encoding: file.encoding,
            line_ending: file.line_ending,
        });
    }
    check_memory(length)?;
    let mut mark = [0; 2];
    file.read_exact(&mut mark)?;
    let wide = match &mark {
        b"\xFF\xFE" => load_in_order(&mut file, Encoding::Utf16Le)?,
        b"\xFE\xFF" => load_in_order(&mut file, Encoding::Utf16Be)?,
        _ => loop {
            let loaded = load_utf8(&file, path, length, true);
            let now = file.metadata()?.len();
            // A program may be writing the file, and the end be half of a character or not be
            // there any more.
            if matches!(loaded, Ok(Some(_))) || now == length || now < LARGE {
                break loaded?;
            }
            length = now;
        },
    };
    match wide {
        Some(loaded) => Ok(loaded),
        None => load_in_order(&mut file, Encoding::Ansi).map(|loaded| loaded.expect("every byte is valid")),
    }
}

/// Reads text that this program kept, which is UTF-8 without a mark at the start.
pub fn load_kept(path: &Path) -> io::Result<Rope> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length < LARGE {
        let mut text = String::with_capacity(length as usize);
        file.read_to_string(&mut text)?;
        return Ok(Rope::from_str(&text));
    }
    check_memory(length)?;
    match load_utf8(&file, path, length, false)? {
        Some(loaded) => Ok(loaded.text),
        None => Err(io::Error::new(io::ErrorKind::InvalidData, "the text is damaged")),
    }
}

/// Another handle of the same file, which is not a new file that took its name.
fn again(file: &File, path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows::Win32::{Foundation::*, Storage::FileSystem::*};
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let flags = FILE_FLAGS_AND_ATTRIBUTES(0);
        let handle = unsafe { ReOpenFile(HANDLE(file.as_raw_handle()), GENERIC_READ.0, share, flags) };
        if let Ok(handle) = handle {
            // SAFETY: the handle is new and has no other owner.
            return Ok(unsafe { File::from_raw_handle(handle.0) });
        }
    }
    // Some servers cannot do it.
    let _ = file;
    File::open(path)
}

/// Reading from the keyboard or from another program could wait for ever.
#[cfg(windows)]
fn is_on_disk(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};
    unsafe { GetFileType(HANDLE(file.as_raw_handle())) == FILE_TYPE_DISK }
}

/// Without memory, the program would end in the middle of something, and all that is open close.
pub fn has_memory_for(bytes: u64) -> bool {
    free_memory() / 5 * 4 > bytes.saturating_add(32 << 20)
}

fn check_memory(length: u64) -> io::Result<()> {
    if has_memory_for(length) {
        Ok(())
    } else {
        let text = "There is not enough free memory for a file of this size.";
        Err(io::Error::new(io::ErrorKind::OutOfMemory, text))
    }
}

/// How much this program can still get, in bytes.
pub fn free_memory() -> u64 {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::*;
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
            #[cfg(debug_assertions)]
            return memory.ullAvailPageFile.min(left_in_a_test());
            #[cfg(not(debug_assertions))]
            return memory.ullAvailPageFile;
        }
    }
    u64::MAX
}

/// Tests may give a limit in MB, which Windows does not count in what it says above.
#[cfg(all(windows, debug_assertions))]
fn left_in_a_test() -> u64 {
    use windows::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess};
    let limit = std::env::var("NOTEPAD_RS_MEMORY").ok();
    let Some(limit) = limit.and_then(|limit| limit.parse::<u64>().ok()) else {
        return u64::MAX;
    };
    let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&memory) as u32;
    let _ = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut memory).cast(), size) };
    (limit << 20).saturating_sub(memory.PrivateUsage as u64)
}

/// None when the text is not UTF-8.
fn load_utf8(file: &File, path: &Path, length: u64, look_for_mark: bool) -> io::Result<Option<Loaded>> {
    let mut first = again(file, path)?;
    let mut head = [0; 3];
    first.read_exact(&mut head)?;
    let marked = look_for_mark && head == *b"\xEF\xBB\xBF";
    let start = if marked { 3 } else { 0 };
    let cores = thread::available_parallelism().map_or(1, |cores| cores.get() as u64);
    let parts = cores.min(THREADS).min(length / LARGE).max(1);
    let mut edges = vec![start];
    for part in 1..parts {
        edges.push(edge(&mut first, length / parts * part)?);
    }
    edges.push(length);
    drop(first);

    let read: Vec<io::Result<Option<Part>>> = thread::scope(|threads| {
        let ranges = edges.windows(2).map(|two| two[0]..two[1]);
        let running: Vec<_> = ranges
            .map(|range| threads.spawn(|| read_part(again(file, path)?, range)))
            .collect();
        running
            .into_iter()
            .map(|part| part.join().expect("reading does not panic"))
            .collect()
    });
    let mut text = Rope::new();
    let mut line_endings = LineEndings::default();
    for part in read {
        let Some(part) = part? else { return Ok(None) };
        text.append(part.text);
        line_endings = line_endings.and(part.line_endings);
    }
    Ok(Some(Loaded {
        text,
        encoding: if marked { Encoding::Utf8Bom } else { Encoding::Utf8 },
        line_ending: line_endings.most(),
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
    line_endings: LineEndings,
}

fn read_part(mut file: File, range: Range<u64>) -> io::Result<Option<Part>> {
    file.seek(SeekFrom::Start(range.start))?;
    let mut left = (range.end - range.start) as usize;
    let mut builder = RopeBuilder::new();
    let mut line_endings = LineEndings::default();
    #[allow(clippy::useless_vec, reason = "it is too large for the stack outside of the tests")]
    let mut block = vec![0; BLOCK];
    // The start of a character that waits for the rest of it.
    let mut waiting = 0;
    while left > 0 {
        check_memory(0)?;
        let size = left.min(BLOCK - waiting);
        file.read_exact(&mut block[waiting..waiting + size])?;
        left -= size;
        let filled = &block[..waiting + size];
        let whole = match std::str::from_utf8(filled) {
            Ok(_) => filled.len(),
            Err(error) if error.error_len().is_none() && left > 0 => error.valid_up_to(),
            Err(_) => return Ok(None),
        };
        // Checked just above, up to here.
        let text = std::str::from_utf8(&filled[..whole]).expect("it was valid");
        line_endings.see(text);
        builder.append(text);
        waiting = filled.len() - whole;
        block.copy_within(whole..whole + waiting, 0);
    }
    Ok(Some(Part {
        text: builder.finish(),
        line_endings,
    }))
}

/// Reads the whole file from its start. None when it is not in this encoding.
fn load_in_order(file: &mut File, encoding: Encoding) -> io::Result<Option<Loaded>> {
    let (mark, kind) = match encoding {
        Encoding::Utf16Le => (2, UTF_16LE),
        Encoding::Utf16Be => (2, UTF_16BE),
        _ => (0, WINDOWS_1252),
    };
    file.seek(SeekFrom::Start(mark))?;
    let mut decoder = kind.new_decoder_without_bom_handling();
    let mut builder = RopeBuilder::new();
    let mut line_endings = LineEndings::default();
    #[allow(clippy::useless_vec, reason = "it is too large for the stack outside of the tests")]
    let mut block = vec![0; BLOCK];
    let mut text = String::with_capacity(BLOCK);
    loop {
        // Text may take more memory than it does in the file.
        check_memory(0)?;
        let size = match file.read(&mut block) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            size => size?,
        };
        let mut rest = &block[..size];
        loop {
            let (result, used) = decoder.decode_to_string_without_replacement(rest, &mut text, size == 0);
            rest = &rest[used..];
            line_endings.see(&text);
            builder.append(&text);
            text.clear();
            match result {
                DecoderResult::InputEmpty => break,
                DecoderResult::OutputFull => {}
                DecoderResult::Malformed(..) => return Ok(None),
            }
        }
        if size == 0 {
            break;
        }
    }
    Ok(Some(Loaded {
        text: builder.finish(),
        encoding,
        line_ending: line_endings.most(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// The same as reading everything at once, wherever blocks and parts end.
    #[test]
    fn large_files_are_read_as_small_ones() {
        let folder = std::env::temp_dir().join(format!("notepad-rs-load-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("large.txt");
        let kinds: [&[u8]; 14] = [
            "ação 😀\r\n".as_bytes(),
            "€\n".as_bytes(),
            b"\r\n",
            b"a\r",
            "😀".as_bytes(),
            b"\r\r\n\n",
            b"a\xE7\r\n",
            b"plain text without any end ",
            b"\xEF\xBB\xBF",
            b"a\0\xE7\0\r\0\n\0",
            b"\0a\0\xE7\0\r\0\n",
            b"\x3D\xD8\0\xDE\r\0", // an emoji, and the same with its halves the other way round
            b"\xD8\x3D\xDE\0",
            b"\0\xDE\x3D\xD8",
        ];
        for kind in kinds {
            for head in [
                &b""[..],
                b"a",
                b"ab",
                b"abc",
                b"\xEF\xBB\xBF",
                b"\xFF\xFE",
                b"\xFE\xFF",
                b"\xE2\x82",
            ] {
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
        assert!(load(&folder.join("none.txt")).is_err() && load(&folder).is_err());
        assert!(load(Path::new("/dev/zero")).is_err(), "it has no end");
        assert!(cfg!(not(windows)) || check_memory(1 << 60).is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}

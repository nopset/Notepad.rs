//! Tries to break the parts without a window: random edits against a simple model, broken files,
//! broken sessions and hostile searches.

use notepad_rs::{
    document::{Document, Kind, Selection},
    format,
    search::{Options, Query, Step},
    session::{Session, Store},
};
use ropey::Rope;
use std::fs;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 8
    }

    fn below(&mut self, limit: usize) -> usize {
        self.next() as usize % limit.max(1)
    }

    fn pick<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

/// Everything that tends to be counted wrong.
const PIECES: [&str; 22] = [
    "a",
    "B",
    " ",
    "\t",
    "\n",
    "\r",
    "\r\n",
    "\n\r",
    "é",
    "e\u{301}",
    "ß",
    "İ",
    "ſ",
    "K",
    "😀",
    "👨‍👩‍👧‍👦",
    "🇧🇷",
    "\u{0}",
    "\u{2028}",
    "\u{85}\u{b}\u{c}",
    "\u{feff}",
    "عربي",
];

fn text(random: &mut Random, pieces: usize) -> String {
    (0..random.below(pieces)).map(|_| random.pick(&PIECES)).collect()
}

fn slice(text: &str, from: usize, to: usize) -> String {
    text.chars().skip(from).take(to - from).collect()
}

#[test]
fn edits_are_the_same_as_in_a_simple_model() {
    for seed in 1..=100 {
        let mut random = Random(seed * 7919);
        // Some are longer than what the rope keeps together, with long pieces that go in and out.
        let (size, piece) = if seed % 20 == 0 { (3000, 900) } else { (40, 5) };
        let start = text(&mut random, size);
        let mut doc = Document::new(format::decode(start.as_bytes()));
        // Every state that undo must be able to come back to.
        let mut now = doc.text().to_string();
        let mut states = vec![now.clone()];
        for step in 0..150 {
            let len = doc.len();
            let selection = doc.selection();
            match random.below(12) {
                0..=3 => {
                    let new = text(&mut random, piece);
                    let kind = [Kind::Typing, Kind::Other][random.below(2)];
                    let range = selection.range();
                    doc.insert(&new, kind);
                    let ending = doc.line_ending.as_str();
                    let new = new.replace("\r\n", "\n").replace('\r', "\n").replace('\n', ending);
                    now = slice(&now, 0, range.start) + &new + &slice(&now, range.end, len);
                    states.push(now.clone());
                }
                4 | 5 => {
                    let at = selection.head;
                    let to = match random.below(4) {
                        0 => doc.previous(at),
                        1 => doc.next(at),
                        2 => doc.previous_word(at),
                        _ => doc.next_word(at),
                    };
                    let range = if selection.is_empty() {
                        at.min(to)..at.max(to)
                    } else {
                        selection.range()
                    };
                    doc.delete_to(to);
                    now = slice(&now, 0, range.start) + &slice(&now, range.end, len);
                    states.push(now.clone());
                }
                6 => {
                    doc.undo();
                    now = doc.text().to_string();
                    assert!(states.contains(&now), "seed {seed}, step {step}: undo made a new text");
                }
                7 => {
                    doc.redo();
                    now = doc.text().to_string();
                    assert!(states.contains(&now), "seed {seed}, step {step}: redo made a new text");
                }
                8 => {
                    let query = random.pick(&["a", "é", "\u{0}", "e", "k", "s", "😀"]);
                    let query = Query::new(query, Options::default()).unwrap();
                    let with = query.with("xy", "\n");
                    let head = doc.selection().head;
                    if let Some(replaced) = query.replace_all(doc.text(), &with, head, &|| false).unwrap() {
                        doc.replace_all(replaced);
                    }
                    now = doc.text().to_string();
                    states.push(now.clone());
                }
                9 => doc.mark_saved(),
                _ => {
                    let (anchor, head) = (random.below(len + 3), random.below(len + 3));
                    doc.select(Selection { anchor, head });
                }
            }
            assert!(doc.text() == now.as_str(), "seed {seed}, step {step}");
            doc.text().assert_integrity();
            let end = doc.len();
            assert!(doc.selection().range().end <= end);
            // Every movement goes the right way, stays inside and, at last, gets to the end.
            let at = random.below(end + 1);
            assert!(doc.next(at) > at || at == end);
            assert!(doc.previous(at) < at || at == 0);
            assert!(doc.next_word(at) > at || at == end);
            assert!(doc.previous_word(at) < at || at == 0);
            assert!(doc.next(at).max(doc.next_word(at)).max(doc.word_at(at).end) <= end);
            for line in (0..doc.lines()).step_by(1 + doc.lines() / 40) {
                let ended = doc.text().slice(doc.line_start(line)..doc.line_end(line)).to_string();
                assert!(!ended.contains(['\r', '\n']), "seed {seed}, step {step}: {ended:?}");
            }
        }
        while doc.undo().is_some() {}
        assert_eq!(doc.text().to_string(), states[0], "seed {seed}");
        while doc.redo().is_some() {}
        doc.mark_saved();
        assert!(!doc.is_modified());
    }
}

#[test]
fn any_bytes_are_saved_as_they_were() {
    let mut random = Random(99);
    let heads: [&[u8]; 6] = [b"", b"\xEF\xBB\xBF", b"\xFF\xFE", b"\xFE\xFF", b"\xEF\xBB", b"\xFF"];
    for n in 0..60_000 {
        let mut bytes = heads[random.below(heads.len())].to_vec();
        for _ in 0..random.below(12) {
            match random.below(4) {
                0 => bytes.push(random.next() as u8),
                1 => bytes.extend([0, 0xD8, 0, 0xDC]),
                2 => bytes.extend(b"\r\n"),
                _ => bytes.extend(random.pick(&PIECES).as_bytes()),
            }
        }
        let doc = Document::new(format::decode(&bytes));
        let mut again = Vec::new();
        format::write(doc.text(), doc.encoding, &mut again).unwrap_or_else(|_| panic!("{n}: {bytes:x?} is refused"));
        assert_eq!(again, bytes, "{n}: {:?}", doc.encoding);
        assert_eq!(format::size(doc.text(), doc.encoding), Ok(bytes.len() as u64));
    }
}

#[test]
fn broken_sessions_do_not_stop_the_program() {
    let folder = std::env::temp_dir().join(format!("notepad-rs-stress-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    let store = Store::new(folder.clone());
    let good = r#"{"tabs":[{"id":3,"name":"a","path":null,"unsaved":true,"encoding":"Utf8","line_ending":"Lf","anchor":0,"caret":0,"top":0,"stamp":null}],"active":0,"closed":[],"window":[0,0,10,10],"maximized":false,"zoom":null,"no_wrap":false}"#;
    fs::create_dir_all(&folder).unwrap();
    let mut random = Random(5);
    for _ in 0..3000 {
        let mut bytes = good.as_bytes().to_vec();
        for _ in 0..=random.below(4) {
            let at = random.below(bytes.len());
            match random.below(3) {
                0 => bytes[at] = random.next() as u8,
                1 => bytes.truncate(at.max(1)),
                _ => bytes.insert(at, b"0,\"{}[]-"[random.below(8)]),
            }
        }
        fs::write(folder.join("session.json"), &bytes).unwrap();
        fs::write(folder.join("3.txt"), "precious").unwrap();
        let session: Session = store.load();
        // Whatever the list says, the text is not deleted by the next save without being in a tab.
        store.save(&session, &[]).unwrap();
        let named = session
            .tabs
            .iter()
            .chain(&session.closed)
            .any(|tab| tab.id == 3 && tab.unsaved);
        let kept = fs::read_to_string(folder.join("3.txt")).is_ok_and(|text| text == "precious");
        assert!(named && kept, "lost with {}", String::from_utf8_lossy(&bytes));
        let _ = fs::remove_file(folder.join("session.bad.json"));
    }
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn searches_of_any_text_and_expression() {
    let mut random = Random(77);
    let parts = [
        "a", "é", "k", "s", ".", "\\w", "\\s", "\\b", "\\B", "^", "$", "[^a]", "[a-z]", "(", ")", "|", "*", "+", "?",
        "{2}", "\\n", "\\r", "\\d", "(?i)", "(?s)", "\\A", "\\z", "[", "\\", "😀", "\\x00", "{0,3}", "(?-u)", "\\pL",
    ];
    let mut valid = 0;
    for n in 0..8_000 {
        let body: String = (0..random.below(20)).map(|_| random.pick(&PIECES)).collect();
        let expression: String = (0..=random.below(5)).map(|_| random.pick(&parts)).collect();
        let options = Options {
            match_case: random.below(2) == 0,
            regex: random.below(5) != 0,
        };
        let Some(query) = Query::new(&expression, options) else {
            continue;
        };
        valid += 1;
        let rope = Rope::from_str(&body);
        let len = rope.len_chars();
        let mut all = Vec::new();
        query.each(&rope, &query.with("$1$0\\n$", "\n"), |range, _| all.push(range));
        let why = format!("{n}: {expression:?} in {body:?}");
        assert!(all.windows(2).all(|two| two[0].end <= two[1].start), "{why}: {all:?}");
        assert!(
            all.iter()
                .all(|r| body.is_char_boundary(r.start) && body.is_char_boundary(r.end)),
            "{why}"
        );
        let (a, b) = (random.below(len + 1), random.below(len + 1));
        for step in [Step::Near, Step::Next, Step::Previous] {
            let found = query.find(&rope, step, a.min(b)..a.max(b), &|| false).unwrap();
            assert!(
                found.is_some() || all.is_empty() || !all.is_empty() && step != Step::Near,
                "{why}: {step:?}"
            );
        }
        // Going on from match to match sees all of them and comes back to the first.
        let mut at = 0..0;
        for _ in 0..all.len() + 1 {
            if let Some(found) = query.find(&rope, Step::Next, at.clone(), &|| false).unwrap() {
                assert!(found.wrapped || found.range.start >= at.end, "{why}");
                at = found.range;
            }
        }
        assert_eq!(query.count(&rope, at, &|| false).unwrap().1, all.len(), "{why}");
    }
    assert!(valid > 2_000);
}

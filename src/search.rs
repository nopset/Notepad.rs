//! Finding text. The search runs on its own thread, over a copy of the rope that shares its memory,
//! so the window goes on working while a very long file is searched.

use crate::{
    load::{free_memory, has_memory_for},
    text::Builder,
};
use regex_automata::{Anchored, Input, PatternID, meta::Regex};
use regex_syntax::{
    ParserBuilder,
    hir::{Class, ClassBytes, ClassBytesRange, ClassUnicode, ClassUnicodeRange, Hir, HirKind, Look},
};
use ropey::Rope;
use std::{
    ops::{ControlFlow, Range},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Bytes that are put together and searched at a time. They fit in the cache of the processor.
const BLOCK: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub match_case: bool,
    pub regex: bool,
}

/// How much text has to be together to find a match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    /// No match has more bytes than this, and none depends on the text around it.
    Bytes(usize),
    /// Matches stay inside a line.
    Line,
    /// The expression names line endings, and a match may have any number of them.
    All,
}

pub struct Query {
    regex: Regex,
    /// The same without its `\b`, which is slow to check next to letters with accents. Only the
    /// lines where this one finds something are searched with the other.
    relaxed: Option<Regex>,
    reach: Reach,
    options: Options,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The first match from the start of the selection, which may be the selection itself.
    Near,
    Next,
    Previous,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// In characters, as the document counts.
    pub range: Range<usize>,
    /// The search went past the end of the text and on from the other side.
    pub wrapped: bool,
}

/// Why there is no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    /// There is a newer question.
    Old,
    /// There is no memory for a copy of the text.
    TooLarge,
}

/// A match and the text around it.
struct Match<'a> {
    around: &'a str,
    inside: Range<usize>,
    /// Bytes of the document before `around`.
    base: usize,
}

impl Match<'_> {
    fn range(&self) -> Range<usize> {
        self.base + self.inside.start..self.base + self.inside.end
    }
}

type Stop<'a> = &'a dyn Fn() -> bool;

impl Query {
    /// None when the text is empty or is not a valid expression.
    pub fn new(text: &str, options: Options) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        let escaped = regex_syntax::escape(text);
        let expression = if options.regex { text } else { &escaped };
        let mut hir = ParserBuilder::new()
            .case_insensitive(!options.match_case)
            .multi_line(true)
            .crlf(true)
            .build()
            .parse(expression)
            .ok()?;
        let any_place = names_line_ending(&hir);
        if !any_place {
            hir = without_line_endings(hir);
        }
        let properties = hir.properties();
        let reach = match (properties.minimum_len(), properties.maximum_len()) {
            (Some(1..), Some(longest @ ..=8192)) if properties.look_set().is_empty() => Reach::Bytes(longest),
            _ if any_place => Reach::All,
            _ => Reach::Line,
        };
        let config = Regex::config().nfa_size_limit(Some(2 << 20));
        let build = |hir: &Hir| Regex::builder().configure(config.clone()).build_from_hir(hir).ok();
        let regex = build(&hir)?;
        let relaxed = if reach == Reach::Line && hir.properties().look_set().contains_word_unicode() {
            let relaxed = map(hir, &|part| match part {
                HirKind::Look(look) if look != Look::StartCRLF && look != Look::EndCRLF => HirKind::Empty,
                other => other,
            });
            build(&relaxed).filter(|_| relaxed.properties().minimum_len() > Some(0))
        } else {
            None
        };
        Some(Self {
            regex,
            relaxed,
            reach,
            options,
        })
    }

    /// Shows the matches that start in a range of bytes, in order, until `see` breaks.
    fn scan(
        &self,
        text: &Rope,
        range: Range<usize>,
        stop: Stop,
        mut see: impl FnMut(Match) -> ControlFlow<()>,
    ) -> Result<(), Stopped> {
        let mut base = match self.reach {
            Reach::Bytes(_) => range.start,
            Reach::Line => text.line_to_byte(text.byte_to_line(range.start)),
            Reach::All => 0,
        };
        let mut chunks = text.byte_slice(base..).chunks();
        let mut block = String::new();
        if self.reach == Reach::All {
            if !has_memory_for(text.len_bytes() as u64) {
                return Err(Stopped::TooLarge);
            }
            block.reserve_exact(text.len_bytes());
        }
        // Where the next search starts, in the block, and the end of the last match.
        let (mut from, mut end) = (range.start - base, None);
        loop {
            if stop() {
                return Err(Stopped::Old);
            }
            // Matches that start before `limit` are whole and have all they need around them.
            let mut limit = None;
            let mut last = false;
            let size = match self.reach {
                Reach::Bytes(longest) => BLOCK + longest,
                Reach::Line => BLOCK,
                Reach::All => usize::MAX,
            };
            while block.len() < size || limit.is_none() {
                let Some(chunk) = chunks.next() else {
                    (limit, last) = (Some(block.len()), true);
                    break;
                };
                let before = block.len();
                // A line may have any size, and the block gets twice as large when it is full.
                let twice = 2 * block.capacity();
                if before + chunk.len() > block.capacity() && twice > 1 << 20 && !has_memory_for(twice as u64) {
                    return Err(Stopped::TooLarge);
                }
                block.push_str(chunk);
                match self.reach {
                    Reach::Bytes(longest) => limit = block.len().checked_sub(longest),
                    // The pair of \r\n is never in two chunks.
                    Reach::Line => limit = chunk.rfind(['\r', '\n']).map(|at| before + at + 1).or(limit),
                    Reach::All => {}
                }
            }
            let limit = limit.expect("the loop ends with a limit");
            let around = match self.reach {
                Reach::Line => &block[..limit],
                _ => &block,
            };
            while from <= around.len() {
                let mut to = around.len();
                if let Some(relaxed) = &self.relaxed {
                    let Some(near) = relaxed.search(&Input::new(around).range(from..)) else {
                        break;
                    };
                    from = near.start();
                    let line = around[from..].find(['\r', '\n']);
                    to = line.map_or(to, |length| from + length);
                }
                let Some(found) = self.regex.search(&Input::new(around).range(from..to)) else {
                    if to == around.len() {
                        break;
                    }
                    from = to + 1;
                    continue;
                };
                let inside = found.range();
                if inside.start >= limit && !last {
                    break;
                }
                // As everywhere, nothing is not a match right after another one.
                let empty = inside.is_empty();
                if !empty || end != Some(inside.start) {
                    if base + inside.start >= range.end && !(empty && base + inside.start == text.len_bytes()) {
                        return Ok(());
                    }
                    end = Some(inside.end);
                    let inside = inside.clone();
                    if see(Match { around, inside, base }).is_break() {
                        return Ok(());
                    }
                }
                from = match inside.end {
                    at if empty => at + around[at..].chars().next().map_or(1, char::len_utf8),
                    at => at,
                };
            }
            if last || base + limit >= range.end {
                return Ok(());
            }
            let mut keep = match self.reach {
                Reach::Bytes(_) => limit.max(end.unwrap_or(0)),
                _ => limit,
            };
            while !block.is_char_boundary(keep) {
                keep -= 1;
            }
            block.drain(..keep);
            base += keep;
            from = 0;
            end = end.and_then(|end| end.checked_sub(keep));
        }
    }

    /// Shows all matches, with what they are replaced by.
    pub fn each(&self, text: &Rope, with: &Replacement, mut see: impl FnMut(Range<usize>, &str)) {
        let mut new = String::new();
        let _ = self.scan(text, 0..text.len_bytes(), &|| false, |found| {
            self.expand(&found, with, &mut new);
            see(found.range(), &new);
            ControlFlow::Continue(())
        });
    }

    fn expand(&self, found: &Match, with: &Replacement, new: &mut String) {
        new.clear();
        if !with.has_groups {
            return new.push_str(&with.text);
        }
        let mut groups = self.regex.create_captures();
        let from = Input::new(found.around)
            .range(found.inside.start..)
            .anchored(Anchored::Yes);
        self.regex.search_captures(&from, &mut groups);
        groups.interpolate_string_into(found.around, &with.text, new);
    }

    /// What takes the place of a range of characters, or None when that is not a match.
    pub fn replacement(&self, text: &Rope, range: Range<usize>, with: &Replacement) -> Option<String> {
        let (start, end) = (text.char_to_byte(range.start), text.char_to_byte(range.end));
        let whole = match self.reach {
            Reach::Bytes(longest) if end - start > longest => return None,
            Reach::Bytes(longest) => {
                let end = (start + longest).min(text.len_bytes());
                start..text.char_to_byte(text.byte_to_char(end)).max(start)
            }
            Reach::Line => {
                let line = text.byte_to_line(start);
                text.line_to_byte(line)..text.line_to_byte(line + 1)
            }
            Reach::All => 0..text.len_bytes(),
        };
        if end > whole.end || (whole.len() > 1 << 20 && !has_memory_for(whole.len() as u64)) {
            return None;
        }
        let around = text.byte_slice(whole.clone()).to_string();
        let inside = start - whole.start..end - whole.start;
        let from = Input::new(&around).range(inside.start..).anchored(Anchored::Yes);
        if self.regex.search(&from)?.range() != inside {
            return None;
        }
        let mut new = String::new();
        let base = whole.start;
        let around = around.as_str();
        self.expand(&Match { around, inside, base }, with, &mut new);
        Some(new)
    }

    fn first(&self, text: &Rope, from: usize, not: Option<usize>, stop: Stop) -> Result<Option<Range<usize>>, Stopped> {
        let mut first = None;
        self.scan(text, from..text.len_bytes(), stop, |found| {
            let found = found.range();
            if found.is_empty() && not == Some(found.start) {
                return ControlFlow::Continue(());
            }
            first = Some(found);
            ControlFlow::Break(())
        })?;
        Ok(first)
    }

    /// The last match before `limit`. Looks in blocks from there, as it is usually near.
    fn last(&self, text: &Rope, limit: usize, stop: Stop) -> Result<Option<Range<usize>>, Stopped> {
        let mut high = limit;
        while high > 0 {
            let low = high.saturating_sub(BLOCK);
            let low = match self.reach {
                Reach::Bytes(_) => text.char_to_byte(text.byte_to_char(low)),
                Reach::Line => text.line_to_byte(text.byte_to_line(low)),
                Reach::All => 0,
            };
            let mut last = None;
            self.scan(text, low..high, stop, |found| {
                let found = found.range();
                if found.start < high && found.end <= limit {
                    last = Some(found);
                }
                ControlFlow::Continue(())
            })?;
            if last.is_some() {
                return Ok(last);
            }
            high = low;
        }
        Ok(None)
    }

    /// The match that comes after or before a selection.
    pub fn find(&self, text: &Rope, step: Step, selection: Range<usize>, stop: Stop) -> Result<Option<Found>, Stopped> {
        let (start, end) = (text.char_to_byte(selection.start), text.char_to_byte(selection.end));
        let ahead = match step {
            Step::Near => self.first(text, start, None, stop)?,
            // A caret may already be on a match without text, as the start of a line.
            Step::Next => self.first(text, end, Some(end), stop)?,
            Step::Previous => self.last(text, start, stop)?,
        };
        let wrapped = ahead.is_none();
        let found = match step {
            _ if !wrapped => ahead,
            Step::Previous => {
                // Only a match without text can be at the very end.
                let end = text.len_bytes();
                match self.first(text, end, None, stop)? {
                    None => self.last(text, end, stop)?,
                    found => found,
                }
            }
            _ => self.first(text, 0, None, stop)?,
        };
        Ok(found.map(|found| Found {
            range: text.byte_to_char(found.start)..text.byte_to_char(found.end),
            wrapped,
        }))
    }

    /// Which match the selection is, from 1, or 0 when it is not one, and how many there are.
    pub fn count(&self, text: &Rope, selection: Range<usize>, stop: Stop) -> Result<(usize, usize), Stopped> {
        let start = text.char_to_byte(selection.start);
        let selected = self.replacement(text, selection, &Replacement::default()).is_some();
        let (mut before, mut total) = (0, 0);
        self.scan(text, 0..text.len_bytes(), stop, |found| {
            total += 1;
            before += usize::from(found.range().start < start);
            ControlFlow::Continue(())
        })?;
        Ok((if selected { (before + 1).min(total) } else { 0 }, total))
    }

    /// Works out the text with all matches replaced. None when there are none.
    pub fn replace_all(
        &self,
        text: &Rope,
        with: &Replacement,
        caret: usize,
        stop: Stop,
    ) -> Result<Option<Replaced>, Stopped> {
        let mut caret = text.char_to_byte(caret);
        let (mut count, mut first, mut last) = (0, 0, 0);
        let (mut added, mut taken) = (0, 0);
        let (mut all, mut new) = (Builder::default(), String::new());
        let room = free_memory() / 2;
        let is_too_large = |all: &Builder| all.len() > LARGEST || all.copied() as u64 > room;
        self.scan(text, 0..text.len_bytes(), stop, |found| {
            self.expand(&found, with, &mut new);
            let found = found.range();
            if count == 0 {
                first = found.start;
            } else {
                all.share(text, last..found.start);
            }
            all.push(&new);
            if found.end <= caret {
                added += new.len();
                taken += found.len();
            } else if found.start < caret {
                caret = found.start;
            }
            last = found.end;
            count += 1;
            // Each match may be replaced by many times its size.
            if is_too_large(&all) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })?;
        if count == 0 {
            return Ok(None);
        }
        let (too_large, copied) = (is_too_large(&all), all.copied());
        let all = all.finish();
        // The caret is after `first` whenever something before it was replaced.
        let caret = caret + added - taken;
        let caret = if caret <= first {
            text.byte_to_char(caret)
        } else if caret - first <= all.len_bytes() {
            text.byte_to_char(first) + all.byte_to_char(caret - first)
        } else {
            text.byte_to_char(first)
                + all.len_chars()
                + text
                    .byte_slice(last..caret - all.len_bytes() - first + last)
                    .len_chars()
        };
        Ok(Some(Replaced {
            count,
            range: text.byte_to_char(first)..text.byte_to_char(last),
            text: if too_large { None } else { Some(all) },
            copied,
            caret,
        }))
    }

    /// Prepares the text that takes the place of the matches. In an expression, `$1` is what the
    /// first group found, `$0` the whole match, and `\\n` and `\\t` are a new line and a tab. Any
    /// other `$` is itself, as in a price, and so is each `$$`.
    pub fn with(&self, text: &str, line_ending: &str) -> Replacement {
        let mut new = Replacement::default();
        if !self.options.regex {
            new.text = text.to_owned();
            return new;
        }
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match (c, chars.peek().copied()) {
                ('\\', Some(next @ ('n' | 't' | '\\'))) => {
                    chars.next();
                    new.text.push_str(match next {
                        'n' => line_ending,
                        't' => "\t",
                        _ => "\\",
                    });
                }
                ('$', next) => {
                    // With one group, `$10` is that group and a zero.
                    let groups = self.regex.group_info().group_len(PatternID::ZERO);
                    let mut group = None;
                    while let Some(digit) = chars.peek().and_then(|c| c.to_digit(10)) {
                        let number = group.unwrap_or(0) * 10 + digit as usize;
                        if number >= groups {
                            break;
                        }
                        group = Some(number);
                        chars.next();
                    }
                    match group {
                        // Without the braces, letters that follow would be part of the name.
                        Some(group) => new.text.push_str(&format!("${{{group}}}")),
                        None => new.text.push_str("$$"),
                    }
                    if next == Some('$') {
                        chars.next();
                    }
                }
                _ => new.text.push(c),
            }
        }
        new.has_groups = new.text.contains('$');
        new
    }
}

/// What takes the place of a match. See `Query::with`.
#[derive(Clone, Default)]
pub struct Replacement {
    text: String,
    has_groups: bool,
}

/// Whether an expression has a line ending by its name, or an end of the whole text. Classes as
/// `[^a]` have it too, but nobody means it there.
fn names_line_ending(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Empty => false,
        HirKind::Literal(text) => text.0.iter().any(|byte| b"\r\n".contains(byte)),
        HirKind::Class(Class::Unicode(class)) => class.ranges().iter().all(|r| ['\r', '\n'].contains(&r.end())),
        HirKind::Class(Class::Bytes(_)) => false,
        HirKind::Look(look) => matches!(look, Look::Start | Look::End),
        HirKind::Repetition(repetition) => names_line_ending(&repetition.sub),
        HirKind::Capture(capture) => names_line_ending(&capture.sub),
        HirKind::Concat(parts) | HirKind::Alternation(parts) => parts.iter().any(names_line_ending),
    }
}

/// Takes the line endings out of classes, so that no match goes on to the next line.
fn without_line_endings(hir: Hir) -> Hir {
    map(hir, &|part| match part {
        HirKind::Class(Class::Unicode(mut class)) => {
            let ends = ['\n', '\r'].map(|c| ClassUnicodeRange::new(c, c));
            class.difference(&ClassUnicode::new(ends));
            HirKind::Class(Class::Unicode(class))
        }
        HirKind::Class(Class::Bytes(mut class)) => {
            let ends = b"\r\n".map(|c| ClassBytesRange::new(c, c));
            class.difference(&ClassBytes::new(ends));
            HirKind::Class(Class::Bytes(class))
        }
        other => other,
    })
}

/// Builds an expression again with some of its smallest parts changed.
fn map(hir: Hir, change: &dyn Fn(HirKind) -> HirKind) -> Hir {
    match change(hir.into_kind()) {
        HirKind::Empty => Hir::empty(),
        HirKind::Literal(text) => Hir::literal(text.0),
        HirKind::Class(class) => Hir::class(class),
        HirKind::Look(look) => Hir::look(look),
        HirKind::Repetition(mut repetition) => {
            repetition.sub = Box::new(map(*repetition.sub, change));
            Hir::repetition(repetition)
        }
        HirKind::Capture(mut capture) => {
            capture.sub = Box::new(map(*capture.sub, change));
            Hir::capture(capture)
        }
        HirKind::Concat(parts) => Hir::concat(parts.into_iter().map(|part| map(part, change)).collect()),
        HirKind::Alternation(parts) => Hir::alternation(parts.into_iter().map(|part| map(part, change)).collect()),
    }
}

/// No replacement makes a text with more bytes.
const LARGEST: usize = 512 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replaced {
    pub count: usize,
    /// From the first match to the last, in characters.
    pub range: Range<usize>,
    /// What goes there, or None when it would be too large.
    pub text: Option<Rope>,
    /// Bytes of it that are new. The others share the memory of the text that was there.
    pub copied: usize,
    /// Where the caret is afterwards, at the same text as before.
    pub caret: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Found(Option<Found>),
    /// As `Query::count` gives them, for the match that was just found.
    Count(usize, usize),
    Replaced(Option<Replaced>),
    TooLarge,
}

struct Job {
    number: u64,
    text: Rope,
    query: Arc<Query>,
    step: Option<Step>,
    selection: Range<usize>,
    count: bool,
    /// Replaces everything instead, with the caret at the end of the selection.
    replace: Option<Replacement>,
}

impl Job {
    fn run(&self, stop: Stop, answer: &dyn Fn(Answer)) -> Result<(), Stopped> {
        if stop() {
            return Err(Stopped::Old);
        }
        if let Some(with) = &self.replace {
            let caret = self.selection.end;
            answer(Answer::Replaced(self.query.replace_all(&self.text, with, caret, stop)?));
            return Ok(());
        }
        let mut selection = self.selection.clone();
        if let Some(step) = self.step {
            let found = self.query.find(&self.text, step, selection.clone(), stop)?;
            let range = found.as_ref().map(|found| found.range.clone());
            answer(Answer::Found(found));
            match range {
                Some(range) => selection = range,
                None => return Ok(()),
            }
        }
        if self.count {
            let (index, total) = self.query.count(&self.text, selection, stop)?;
            answer(Answer::Count(index, total));
        }
        Ok(())
    }
}

/// The thread that searches. Only the answers to the last question arrive.
pub struct Finder {
    worker: Worker,
    /// Gives each new thread what it needs to answer.
    start: Box<dyn Fn() -> Worker>,
    answers: mpsc::Receiver<(u64, Answer)>,
    current: Arc<AtomicU64>,
}

struct Worker {
    jobs: mpsc::Sender<Job>,
    /// Jobs that did not end.
    busy: Arc<AtomicUsize>,
}

impl Finder {
    /// `wake` runs on the other thread after each answer.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (send, answers) = mpsc::channel();
        let current = Arc::new(AtomicU64::new(0));
        let (newest, wake) = (current.clone(), Arc::new(wake));
        let start = move || {
            let (jobs, received) = mpsc::channel::<Job>();
            let busy = Arc::new(AtomicUsize::new(0));
            let worker = Worker {
                jobs,
                busy: busy.clone(),
            };
            let (send, newest, wake) = (send.clone(), newest.clone(), wake.clone());
            thread::spawn(move || {
                for job in received {
                    let answer = |answer| {
                        let _ = send.send((job.number, answer));
                        wake();
                    };
                    let stop = || newest.load(Ordering::Relaxed) != job.number;
                    if job.run(&stop, &answer) == Err(Stopped::TooLarge) {
                        answer(Answer::TooLarge);
                    }
                    busy.fetch_sub(1, Ordering::Release);
                }
            });
            worker
        };
        Self {
            worker: start(),
            start: Box::new(start),
            answers,
            current,
        }
    }

    pub fn ask(&mut self, text: Rope, query: Arc<Query>, step: Option<Step>, selection: Range<usize>, count: bool) {
        self.send(Job {
            number: 0,
            text,
            query,
            step,
            selection,
            count,
            replace: None,
        });
    }

    pub fn replace_all(&mut self, text: Rope, query: Arc<Query>, with: Replacement, caret: usize) {
        self.send(Job {
            number: 0,
            text,
            query,
            step: None,
            selection: caret..caret,
            count: false,
            replace: Some(with),
        });
    }

    fn send(&mut self, job: Job) {
        self.cancel();
        let number = self.current.load(Ordering::Relaxed);
        // Some expressions take seconds inside one block, where nothing can stop them. The thread
        // is left alone, ends with that block, and does not keep the next search waiting.
        if self.worker.busy.load(Ordering::Acquire) > 0 {
            self.worker = (self.start)();
        }
        self.worker.busy.fetch_add(1, Ordering::Relaxed);
        let _ = self.worker.jobs.send(Job { number, ..job });
    }

    /// Stops the search, and drops the answers that were not read.
    pub fn cancel(&self) {
        self.current.fetch_add(1, Ordering::Relaxed);
    }

    pub fn answer(&self, wait: Duration) -> Option<Answer> {
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let (number, answer) = self.answers.recv_timeout(left).ok()?;
            if number == self.current.load(Ordering::Relaxed) {
                return Some(answer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANY: Options = Options {
        match_case: false,
        regex: false,
    };
    const REGEX: Options = Options {
        match_case: true,
        regex: true,
    };

    fn find(text: &Rope, query: &str, options: Options, step: Step, at: Range<usize>) -> Option<(Range<usize>, bool)> {
        let query = Query::new(query, options).unwrap();
        let found = query.find(text, step, at, &|| false).unwrap();
        found.map(|found| (found.range, found.wrapped))
    }

    fn all(text: &Rope, query: &Query) -> Vec<Range<usize>> {
        let mut all = Vec::new();
        query.each(text, &Replacement::default(), |range, _| all.push(range));
        all
    }

    fn replaced(text: &str, query: &str, with: &str) -> String {
        let query = Query::new(query, REGEX).unwrap();
        let with = query.with(with, "\r\n");
        let (mut new, mut end) = (String::new(), 0);
        query.each(&Rope::from_str(text), &with, |range, with| {
            new += &text[end..range.start];
            new += with;
            end = range.end;
        });
        new + &text[end..]
    }

    #[test]
    fn steps_go_around() {
        let text = Rope::from_str("São ção\r\nSÃO x são");
        let find = |step, at| find(&text, "são", ANY, step, at);
        assert_eq!(find(Step::Near, 0..0), Some((0..3, false)));
        assert_eq!(find(Step::Near, 0..3), Some((0..3, false)));
        assert_eq!(find(Step::Next, 0..3), Some((9..12, false)));
        assert_eq!(find(Step::Next, 15..18), Some((0..3, true)));
        assert_eq!(find(Step::Previous, 15..18), Some((9..12, false)));
        assert_eq!(find(Step::Previous, 0..3), Some((15..18, true)));
        assert_eq!(super::tests::find(&text, "sao", ANY, Step::Next, 0..0), None);
        assert_eq!(super::tests::find(&Rope::new(), "a", ANY, Step::Previous, 0..0), None);
    }

    #[test]
    fn signs_and_case_are_taken_as_they_are() {
        let text = Rope::from_str("a.b axb A.B (");
        let count = |match_case, at| {
            let query = Query::new("a.b", Options { match_case, ..ANY }).unwrap();
            query.count(&text, at, &|| false).unwrap()
        };
        assert_eq!(count(true, 0..3), (1, 1));
        assert_eq!(count(false, 8..11), (2, 2));
        assert_eq!(count(false, 1..1), (0, 2));
        assert_eq!(find(&text, "(", ANY, Step::Next, 0..0), Some((12..13, false)));
        assert!(Query::new("", ANY).is_none());
        assert!(Query::new("(", REGEX).is_none());
    }

    #[test]
    fn expressions_stay_in_their_line() {
        let text = Rope::from_str("one, two\r\nthree,\r\n\r\nfour");
        let ranges = |query: &str| -> Vec<_> {
            let all = all(&text, &Query::new(query, REGEX).unwrap());
            all.into_iter().map(|range| (range.start, range.end)).collect()
        };
        assert_eq!(ranges("[^,]+"), [(0, 3), (4, 8), (10, 15), (20, 24)]);
        assert_eq!(ranges("^"), [(0, 0), (10, 10), (18, 18), (20, 20)]);
        assert_eq!(ranges("$"), [(8, 8), (16, 16), (18, 18), (24, 24)]);
        assert_eq!(ranges(r"^\w+$"), [(20, 24)]);
        assert_eq!(ranges(r"\s+"), [(4, 5)]);
        // Line endings that are asked for are found.
        assert_eq!(ranges(r"\r\n\r\n"), [(16, 20)]);
        assert_eq!(ranges(r",\r?\nf?"), [(15, 18)]);
        assert_eq!(ranges(r"\Aone|four\z"), [(0, 3), (20, 24)]);
    }

    #[test]
    fn steps_over_matches_without_text() {
        let text = Rope::from_str("a\nb\nc");
        let find = |step, at: usize| find(&text, "^", REGEX, step, at..at).unwrap();
        assert_eq!(find(Step::Near, 0), (0..0, false));
        assert_eq!(find(Step::Next, 0), (2..2, false));
        assert_eq!(find(Step::Next, 4), (0..0, true));
        assert_eq!(find(Step::Previous, 4), (2..2, false));
        assert_eq!(find(Step::Previous, 0), (4..4, true));
        let end = |step, at: usize| super::tests::find(&text, "$", REGEX, step, at..at).unwrap();
        assert_eq!(end(Step::Previous, 1), (5..5, true));
        assert_eq!(end(Step::Next, 3), (5..5, false));
    }

    #[test]
    fn groups_go_to_the_replacement() {
        assert_eq!(
            replaced("ana silva\nrui costa", r"(\w+) (\w+)", "$2x, $1"),
            "silvax, ana\ncostax, rui"
        );
        assert_eq!(replaced("a;b", ";", r"\n\t\\$$"), "a\r\n\t\\$b");
        // Only what names a group is one.
        assert_eq!(replaced("10", r"\d+", "US$ $0,00 R$ $00$x$"), "US$ 10,00 R$ 10$x$");
        assert_eq!(replaced("ab", "(a)", "$10$2$01${1}$$1"), "a0$2a${1}$1b");
        assert_eq!(replaced("a\r\nb", "^", "- "), "- a\r\n- b");
        assert_eq!(replaced("a\n\n\nb", r"\n+", " "), "a b");
        let query = Query::new(r"\bfoo\b", REGEX).unwrap();
        let text = Rope::from_str("foo food");
        let with = query.with("[$0]", "\n");
        assert_eq!(query.replacement(&text, 0..3, &with).as_deref(), Some("[foo]"));
        assert_eq!(query.replacement(&text, 4..7, &with), None);
    }

    /// Searching in blocks must give the same as searching the whole text at once.
    #[test]
    fn matches_between_blocks_are_found_once() {
        let expressions = [
            "ção€",
            r"[çã]{1,3}",
            r"\d+",
            r"\b\w+$",
            r"\bação\b",
            r"\Bé+x*\b",
            "^",
            "x*",
            r"\n1",
            r"\r\n\d",
            r"\r\n\d+ ",
            "aaa",
        ];
        let mut body = String::new();
        for n in 0..14_000 {
            body += &format!("{n} ação€ {}xx{}\r\n", "a".repeat(n % 7), "é".repeat(n % 5));
        }
        let text = Rope::from_str(&body);
        thread::scope(|threads| {
            for expression in expressions {
                let (text, body) = (&text, &body);
                threads.spawn(move || {
                    let query = Query::new(expression, REGEX).unwrap();
                    let found = all(text, &query);
                    let whole = Query {
                        reach: Reach::All,
                        relaxed: None,
                        ..Query::new(expression, REGEX).unwrap()
                    };
                    assert_eq!(query.reach == Reach::All, expression == r"\r\n\d+ ");
                    assert_eq!(found, all(text, &whole), "{expression}");
                    assert!(found.len() > 100 && found.iter().all(|r| body.is_char_boundary(r.start)));
                    // Backwards from many places. Their distances to the edges are all different.
                    if query.reach != Reach::All && expression != "aaa" {
                        for n in (1..found.len()).step_by(found.len() / 40) {
                            let last = query.last(text, found[n].start, &|| false).unwrap();
                            assert_eq!(last, Some(found[n - 1].clone()), "{expression}");
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn the_far_match_is_found_backwards() {
        let text = Rope::from_str(&("x€".to_owned() + &"é".repeat(300_000)));
        let at = 300_000..300_000;
        assert_eq!(find(&text, "X€", ANY, Step::Previous, at), Some((0..2, false)));
    }

    #[test]
    fn a_search_that_does_not_end_is_left_behind() {
        let mut finder = Finder::new(|| {});
        let text = Rope::from_str(&"a".repeat(BLOCK));
        let slow = Arc::new(Query::new("a{0,8000}b", REGEX).unwrap());
        finder.ask(text.clone(), slow, Some(Step::Next), 0..0, true);
        assert_eq!(finder.answer(Duration::from_millis(50)), None);
        let quick = Arc::new(Query::new("aa", ANY).unwrap());
        finder.ask(text, quick, Some(Step::Next), 0..0, false);
        let answer = finder.answer(Duration::from_secs(1));
        assert!(matches!(answer, Some(Answer::Found(Some(_)))), "{answer:?}");
    }

    #[test]
    fn only_the_last_question_is_answered() {
        let mut finder = Finder::new(|| {});
        let text = Rope::from_str(&"abc ".repeat(200_000));
        let wait = Duration::from_secs(10);
        for query in ["a", "b", "c"] {
            let query = Arc::new(Query::new(query, ANY).unwrap());
            finder.ask(text.clone(), query, Some(Step::Next), 0..0, true);
        }
        let found = Found {
            range: 2..3,
            wrapped: false,
        };
        assert_eq!(finder.answer(wait), Some(Answer::Found(Some(found))));
        assert_eq!(finder.answer(wait), Some(Answer::Count(1, 200_000)));
        finder.cancel();
        assert_eq!(finder.answer(Duration::ZERO), None);
    }
}

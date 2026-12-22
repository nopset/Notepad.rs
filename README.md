# notepad.rs

Plain text editor for Windows, written in Rust with Win32, DirectWrite and Direct2D.

**Status:** in development, no release yet.

## What it does

- Tabs, find and replace with regular expressions, zoom, word wrap, light and dark theme.
- Keeps unsaved text when it closes and brings it back, without asking.
- Keeps the encoding and the line endings of each file.
- Has no syntax highlighting, formatting, accounts, AI, telemetry or network access.

## Speed

| | Start | Open 100 MB | Type | Type in 100 MB | Memory | Memory, 100 MB |
|---|---:|---:|---:|---:|---:|---:|
| **notepad.rs** | **55 ms** | **108 ms** | 1.7 ms | **2.0 ms** | 10 MB | 131 MB |
| Classic Windows Notepad 10.0.26100 | 74 ms | 687 ms | 1.4 ms | 17.7 ms | **6 MB** | 214 MB |
| Notepad4 26.12 | 101 ms | 278 ms | 9.2 ms | 44.5 ms | **6 MB** | **118 MB** |
| Notepad3 7.26 | 488 ms | 2176 ms | **0.9 ms** | 2.4 ms | 67 MB | 342 MB |
| Notepad++ 8.9.9 | 808 ms | 1005 ms | 6.1 ms | 6.1 ms | 227 MB | 442 MB |

With a single processor core, notepad.rs starts in 93 ms and opens 100 MB in 250 ms; the classic Notepad takes 91
and 879 ms, and Notepad4 131 and 365 ms.

How it was measured:

- Windows 11, Ryzen 7 5700X, programs and files already in the disk cache. Medians of 9 starts, of 3 starts with the
  file, and of up to 200 letters typed at the start of the text.
- Start ends when the window is drawn and answers. Type goes from the letter reaching the window to it being drawn. Memory is private memory.
- The windows were on a desktop that is not shown, where drawing by the graphics card is not representative, so
  Notepad4, Notepad3 and Notepad++ were set to draw with GDI. Auto-completion was off in Notepad4 and Notepad++, and
  so was word wrap in Notepad4, which makes them faster. notepad.rs had its default settings, with word wrap on.
- The Notepad of the Microsoft Store was not measured.

[tests/compare.rs](tests/compare.rs) makes these measurements.

The other programs do more: Notepad4, Notepad3 and Notepad++ are code editors. Notepad4 needs less memory. notepad.rs
is for plain notes, and has no screen reader support for the text yet.

## How it works

- **Rope.** The text is a tree of small blocks, so an edit changes a few of them, wherever it is and whatever the size
  of the file.
- **Reading in parts.** UTF-8 files over 1 MB are read in 256 KB blocks by up to four threads. Each one checks the encoding,
  counts line endings and builds its part of the tree, and the parts are then joined. The file is never in memory twice.
- **Only what is seen.** Only the visible lines are laid out, and only the area that changed is drawn. Scrolling moves
  the pixels that are already there.
- **No graphics card.** Direct2D draws by software. It loads in another thread while the window is created.
- **Search in another thread.** The expression runs over the blocks of the tree, without joining the text. The engine
  has no backtracking, so no expression takes exponential time. Lookahead and backreferences are not supported for
  that reason.
- **Native window.** Win32 directly, with no interface framework or browser, in one 2.4 MB executable.

## Build

Requires Windows and the stable Rust toolchain (MSVC).

```
cargo build --release
```

## Default app

**Set as default…** in the menu registers the program for text files and opens the Windows settings, where the
choice is made. To undo the registration:

```
notepad-rs --unregister
```

## Test

```
cargo test
```

Besides the expected use, the tests compare random edits with a simple model, and send random input, damaged files and
sessions, and messages from other programs to the window. The windows open on a desktop that is not shown.

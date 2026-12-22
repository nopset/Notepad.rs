# notepad.rs

Plain text editor for Windows, written in Rust with Win32, DirectWrite and Direct2D.

**Status:** in development, no release yet.

## What it does

- Tabs, find and replace with regular expressions, zoom, word wrap, light and dark theme.
- Keeps unsaved text when it closes and brings it back, without asking.
- Keeps the encoding and the line endings of each file.
- Has no syntax highlighting, formatting, accounts, AI, telemetry or network access.

## Speed

Measured by what the screen shows, in milliseconds. Medians; the best of each column is in bold.

| | Window seen | Ready | Ready, 100 MB | End of 100 MB seen | Letter | Letter, 1 MB | Letter, 100 MB |
|---|---:|---:|---:|---:|---:|---:|---:|
| **notepad.rs** | **30** | **257** | **284** | **309** | 11 | 11 | 10 |
| Windows 11 Notepad 11.2609 | 179 | 391 | 376 | 3675 | 11 | 12 | 18 |
| Classic Notepad 10.0.26100 | 44 | 269 | 405 | 425 | 9 | 10 | 24 |
| Notepad4 26.12 | 49 | 276 | 356 | 1102 | 10 | 10 | 46 |
| Notepad3 7.26 | 103 | 330 | 1210 | 3806 | **7** | **7** | **7** |
| Notepad++ 8.9.9 | 282 | 505 | 599 | 624 | 9 | 22 | 1329 |

| Private memory, MB | Empty | 1 MB | 100 MB |
|---|---:|---:|---:|
| **notepad.rs** | 10 | 15 | **132** |
| Windows 11 Notepad | 101 | 110 | 683 |
| Classic Notepad | **3** | **6** | 210 |
| Notepad4 | 60 | 70 | 180 |
| Notepad3 | 62 | 87 | 339 |
| Notepad++ | 65 | 69 | 280 |

- **Window seen** is the first picture of the window. **Ready** is when it has its final look, and includes the opening
  animation of Windows, which is the same for all. **End seen** counts from the start, with Ctrl+End pressed as soon
  as the program is ready, so it shows when the whole file is there. **Letter** goes from the key to the letter.
- Windows 11, Ryzen 7 5700X, GeForce RTX 4060, 239 Hz: the screen changes every 4 ms, and smaller differences mean
  nothing. 7 starts of each kind, with the programs taking turns, and 60 letters.
- Every program had its default settings, except for the warning of Notepad3 about large files, which was off. All had
  the same window size but the Windows 11 Notepad, which opens in its own, larger one.
- Programs and files were already in the disk cache.
- Notepad++ takes this long to show a letter in large files because it completes words, which notepad.rs does not do.
  Without that it takes a few milliseconds.

[tests/screen.rs](tests/screen.rs) makes these measurements. [tests/compare.rs](tests/compare.rs) measures without
showing windows. There, with a single processor core, notepad.rs starts in 93 ms and opens 100 MB in 250 ms; the
classic Notepad takes 91 and 879 ms, and Notepad4 131 and 365 ms.

Notepad4, Notepad3 and Notepad++ are code editors and do much more. notepad.rs is for plain notes, and has no screen
reader support for the text yet.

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

# notepad.rs

Plain text editor for Windows, written in Rust with Win32 and DirectWrite.

**Status:** in development, no release yet.

## What it does

- Tabs that can be sorted, with the mouse or with Ctrl+Shift+Page Up and Page Down. They scroll when they do not fit.
- Find and replace with regular expressions, zoom, word wrap, light and dark theme.
- Any installed font and weight, except symbol fonts, with the text itself as the preview.
- Keeps unsaved text when it closes and brings it back, without asking.
- Offers once, on the first start, to open the notes of the Windows 11 Notepad. It only reads them.
- Keeps the encoding and the line endings of each file.
- Has no syntax highlighting, formatting, accounts, AI, telemetry or network access.

## Speed and memory

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/comparison-dark.svg">
  <img src="assets/comparison-light.svg" width="880" alt="Bars that compare six programs. Time to open, in ms: notepad.rs 31, Windows 11 Notepad 184, Classic Notepad 47, Notepad4 54, Notepad3 106, Notepad++ 308. Time to open 100 MB, in ms: 305, 3540, 437, 1145, 3829, 646. Memory with an empty window, in MB: 3, 101, 3, 59, 62, 67. Memory with 100 MB open, in MB: 118, 682, 211, 180, 339, 280.">
</picture>

- **Time** is what the screen shows, counted from the start of the program. With the 100 MB file, Ctrl+End is pressed as
  soon as the program is ready, so it ends when the whole file is there. Medians of 7 starts, with the programs taking
  turns and the files in the disk cache.
- **Memory** is what belongs to the program alone, 3 seconds after it opened.
- **Typing** is immediate in all of them: a letter shows 5 to 9 ms after the key. With 100 MB open it takes 8 ms in
  notepad.rs, 6 in Notepad3, 18 in the Windows 11 Notepad, 23 in the classic one, 46 in Notepad4 and 1352 in Notepad++,
  which completes words.
- **On a single processor core**, measured without showing windows, it starts in 24 ms and opens 100 MB in 105 ms. The
  classic Notepad takes 91 and 879 ms, and Notepad4 131 and 365 ms.

Windows 11 Notepad 11.2609, classic Notepad 10.0.26100, Notepad4 26.12, Notepad3 7.26 and Notepad++ 8.9.9, with default
settings, except for the warning of Notepad3 about large files, which was off. The last three are code editors and do much
more. notepad.rs is for plain notes, and has no screen reader support for the text yet.

[tests/screen.rs](tests/screen.rs) measures by the screen, [tests/compare.rs](tests/compare.rs) without showing windows and
[tests/memory.rs](tests/memory.rs) the memory. [examples/comparison.rs](examples/comparison.rs) draws the picture.

## How it works

- **Rope.** The text is a tree of small blocks, so an edit changes a few of them, wherever it is and whatever the size
  of the file.
- **Reading in parts.** UTF-8 files over 1 MB are read in 256 KB blocks by up to four threads. Each one checks the encoding,
  counts line endings and builds its part of the tree, and the parts are then joined. The file is never in memory twice.
- **Only what is seen.** Only the visible lines are laid out, and only the area that changed is drawn. Scrolling moves
  the pixels that are already there.
- **No graphics card.** DirectWrite draws the letters and the program the few shapes, in a strip of 96 rows that is copied
  to the window and used again. There is no picture of the window in memory, and no Direct2D, which took more than half of
  the start.
- **One copy of the text.** Undo, the search and the thread that keeps unsaved text share the blocks of the tree. A tab
  is read when it is shown, and the text of a closed one stays on the disk.
- **Search in another thread.** The expression runs over the blocks of the tree, without joining the text. The engine
  has no backtracking, so no expression takes exponential time. Lookahead and backreferences are not supported for
  that reason.
- **Native window.** Win32 directly, with no interface framework or browser, in one 2.4 MB executable.

## Build

Requires Windows and the stable Rust toolchain (MSVC).

```
cargo build --release
```

The [release workflow](.github/workflows/release.yml) also builds the installer, with Inno Setup and
[installer/notepad-rs.iss](installer/notepad-rs.iss). It installs for one user, without administrator rights.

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
sessions, and messages from other programs to the window, also with little memory left. The windows open on a desktop
that is not shown.

## License

[GPL-3.0](LICENSE). Copyright (C) 2026 nopset.

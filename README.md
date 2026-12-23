# Notepad.rs

Replacement for the Windows Notepad, written in Rust with Win32 and DirectWrite.

**[Download](https://github.com/nopset/Notepad.rs/releases/latest)** for Windows 10 and 11, 64-bit. The installer is not
signed yet, so Windows shows a warning: **More info**, then **Run anyway**. There is also a loose executable.

## What it does

- Tabs that can be sorted, by dragging or with Ctrl+Shift+Page Up and Page Down.
- Unsaved text is kept when the window closes, without asking, and comes back.
- Find and replace with regular expressions, zoom, word wrap, any installed font and weight, light and dark theme.
- Keeps the encoding and the line endings of each file.
- On the first start, offers to open the notes of the Windows 11 Notepad. It only reads them.
- Goes online only for **Check for updates…** in the menu, which asks GitHub for the newest version. Never on its own.
- Has no syntax highlighting, formatting, accounts, AI or telemetry, and no screen reader support for the text yet.

## In place of Notepad

- **`notepad.exe`.** The installer sets Windows to start Notepad.rs instead, without changing the file of Windows.
  Programs that wait for Notepad to end, as Git does, wait for the tab.
- **Default app.** Windows only lets the user choose it: the installer and **Set as default…** in the menu open that page.
- **The Notepad of the Microsoft Store** is only removed if asked to, after its open notes are saved in Notepad.rs.

Uninstalling brings the Windows Notepad back, unless it was removed, and asks before deleting any notes. The setup with
`/CURRENTUSER` installs for one user, without administrator rights and without replacing Notepad.

## Speed and memory

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/comparison-dark.svg">
  <img src="assets/comparison-light.svg" width="880" alt="Bars that compare six programs. Time to open, in ms: Notepad.rs 31, Windows 11 Notepad 184, Classic Notepad 47, Notepad4 54, Notepad3 106, Notepad++ 308. Time to open 100 MB, in ms: 305, 3540, 437, 1145, 3829, 646. Memory with an empty window, in MB: 3, 101, 3, 59, 62, 67. Memory with 100 MB open, in MB: 118, 682, 211, 180, 339, 280.">
</picture>

Medians of 7 starts, by what the screen shows, with the files in the disk cache. With 100 MB, until the end of the file
is there. Memory is what belongs to the program alone. Typing takes 5 to 9 ms in all of them; with 100 MB open, 8 ms in
Notepad.rs, 6 in Notepad3, 18 in the Windows 11 Notepad, 23 in the classic one, 46 in Notepad4 and 1352 in Notepad++.

Measured with Windows 11 Notepad 11.2609, classic Notepad 10.0.26100, Notepad4 26.12, Notepad3 7.26 and Notepad++ 8.9.9,
with default settings, except for the warning of Notepad3 about large files, which was off. The last three are code
editors and do much more. The measurements are in [tests/screen.rs](tests/screen.rs),
[tests/compare.rs](tests/compare.rs) and [tests/memory.rs](tests/memory.rs).

## How it works

- **Rope.** The text is a tree of small blocks. An edit changes a few of them, whatever the size of the file, and undo,
  search and saving share the rest.
- **Reading in parts.** Up to four threads read, check and build large files, which are never in memory twice.
- **Only what is seen** is laid out, and only what changed is drawn.
- **No graphics card.** DirectWrite draws the letters in a strip of 96 rows, used again and again. Direct2D took more than
  half of the start.
- **Search in another thread**, over the blocks and without backtracking, so no expression takes exponential time.
  Lookahead and backreferences are not supported for that reason.
- **Native window.** Win32 directly, in one 2.6 MB executable.

## Build

With the stable Rust toolchain (MSVC), on Windows:

```
cargo build --release
cargo test
```

The tests also send random input, damaged files and messages from other programs, on a desktop that is not shown. The
[release workflow](.github/workflows/release.yml) builds the installer with Inno Setup and tries it on a clean Windows.

`notepad-rs --register` and `--unregister` add and remove the program in the list of default apps. `--replace` and
`--restore` do that with `notepad.exe`, as an administrator.

## License

[GPL-3.0](LICENSE). Copyright (C) 2026 nopset.

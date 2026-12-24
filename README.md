# Notepad.rs

A fast, simple notepad that replaces the one in Windows.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/window-dark.png">
  <img src="assets/window-light.png" width="812" alt="Notepad.rs with three tabs and a list for a trip">
</picture>

**[Download](https://github.com/nopset/Notepad.rs/releases/latest)** for Windows 10 and 11. The installer isn't signed
yet: if Windows warns you, click **More info**, then **Run anyway**.

## Features

- Tabs
- Closing the window keeps unsaved text for next time. Closing a tab asks if you want to save it
- Find and replace, with regular expressions
- Word wrap, zoom and any installed font
- Light and dark theme, following Windows
- No ads, accounts, AI or telemetry. It only goes online if you click **Check for updates…**

Plain text only: no formatting or code highlighting. Screen readers can't read the text yet.

## Replacing Notepad

After installing, anything that opens Notepad opens Notepad.rs. To open your text files with it too, choose
**Set as default…** in the menu.

The installer can also remove the Microsoft Notepad, keeping its open notes in Notepad.rs. You can get it back from the
Microsoft Store.

Uninstalling Notepad.rs undoes the replacement. Unsaved notes are in `%LOCALAPPDATA%\notepad.rs`, and are only deleted if
you say so.

## Speed

Opening a 500 MB text file, in real time:

<img src="assets/open-500mb.gif" width="880" alt="Side by side: the text appears after 8.5 seconds in the Windows 11 Notepad, and after 0.2 seconds in Notepad.rs">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/comparison-dark.svg">
  <img src="assets/comparison-light.svg" width="880" alt="Bars that compare six programs. Time to open, in ms: Notepad.rs 31, Windows 11 Notepad 184, Classic Notepad 47, Notepad4 54, Notepad3 106, Notepad++ 308. Time to open 100 MB, in ms: 305, 3540, 437, 1145, 3829, 646. Memory with an empty window, in MB: 3, 101, 3, 59, 62, 67. Memory with 100 MB open, in MB: 118, 682, 211, 180, 339, 280.">
</picture>

The bars are the median of 7 starts on Windows 11 with a Ryzen 7 5700X, timed by what appears on the screen. Notepad4, Notepad3 and
Notepad++ are code editors and do more. Measured with [tests/screen.rs](tests/screen.rs) and
[tests/memory.rs](tests/memory.rs).

## Technical details

- Rust, Win32 and DirectWrite, in one 2.6 MB executable.
- The text is a rope, a tree of small blocks, so an edit costs the same in a small or a huge file.
- Large files are read by up to four threads.
- Only the visible lines are laid out, and only what changed is drawn, without the graphics card.
- Search runs in its own thread, without backtracking, so lookahead and backreferences are not supported.
- Files keep their encoding (UTF-8, UTF-16 or Windows-1252) and line endings.
- `notepad.exe` is redirected in the registry (Image File Execution Options). No Windows file is changed.

## Build

With the stable Rust toolchain (MSVC), on Windows:

```
cargo build --release
cargo test
```

The [release workflow](.github/workflows/release.yml) makes the installer. With `/CURRENTUSER` it needs no administrator
and doesn't replace Notepad.

## License

[GPL-3.0](LICENSE)

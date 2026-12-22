# notepad.rs

Plain text editor for Windows, written in Rust with Win32, DirectWrite and Direct2D.

**Status:** in development, no release yet.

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

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod window;

fn main() {
    #[cfg(windows)]
    window::run();
    #[cfg(not(windows))]
    eprintln!("Notepad.rs runs on Windows only");
}

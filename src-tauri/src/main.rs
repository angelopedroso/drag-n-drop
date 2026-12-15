#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod platform;

#[cfg(windows)]
fn main() {
    platform::windows::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Drag n drop requer Windows.");
}

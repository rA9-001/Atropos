//! Atropos: ends programs that stopped responding, and opens even when the PC
//! is at its limit.

// On Windows there is no standard library and no C runtime, only system DLLs.
#![cfg_attr(all(windows, not(test)), no_std, no_main)]
#![cfg_attr(windows, windows_subsystem = "windows")]

mod ending;
mod tasks;
mod text;
mod view;

#[cfg(windows)]
#[path = "windows/mod.rs"]
mod platform;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod platform;

#[cfg(any(test, not(windows)))]
fn main() {
    platform::run();
}

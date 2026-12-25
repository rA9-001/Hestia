//! Hestia: live CPU, GPU and RAM load and temperatures in one tiny native window.

// On Windows there is no standard library and no C runtime, only system DLLs.
#![cfg_attr(all(windows, not(test)), no_std, no_main)]
#![cfg_attr(windows, windows_subsystem = "windows")]

mod reading;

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

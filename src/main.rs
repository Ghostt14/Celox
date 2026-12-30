//! Celox: a fast, light launcher for Windows.
//!
//! The binary is a native Win32 + GDI+ app (no web view, no GPU layer). On
//! non-Windows hosts only the pure logic modules are built and tested.

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
// On non-Windows hosts only the pure modules are built; some of their helpers
// are used only by the Windows UI code.
#![cfg_attr(not(windows), allow(dead_code))]

mod bangs;
mod browser;
mod color;
mod format;
mod graph;
mod history;
mod mathexpr;
mod mathview;
mod priority;
mod search;
mod settings;
mod svg;
mod wiki;

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod fsize;
#[cfg(windows)]
mod gfx;
#[cfg(windows)]
mod icons;
#[cfg(windows)]
mod ipc;
#[cfg(windows)]
mod net;
#[cfg(windows)]
mod picker;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod thumbs;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod util;

#[cfg(windows)]
fn main() {
    use crate::util::wide;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

    const WM_APP_RELAUNCH: u32 = 0x8000 + 14;

    // Windows starts the app with `--startup` (Run key): stay in the tray.
    // A launch from the exe (no switch) shows the welcome screen.
    let startup = std::env::args().skip(1).any(|a| a.eq_ignore_ascii_case(crate::shell::STARTUP_ARG));
    unsafe {
        // One instance per user session: a second launch shows the welcome
        // screen of the first window instead of a second tray icon.
        let class = wide(crate::app::APP_CLASS);
        let hwnd = FindWindowW(class.as_ptr(), std::ptr::null());
        if !hwnd.is_null() {
            if !startup {
                PostMessageW(hwnd, WM_APP_RELAUNCH, 0, 0);
            }
            return;
        }
        crate::app::run(!startup);
    }
}

#[cfg(not(windows))]
fn main() {
    println!("Celox is a Windows app. Build it on Windows or with the x86_64-pc-windows-msvc target.");
}

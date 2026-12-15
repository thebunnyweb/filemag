//! filemag: see which app touches which file.
//!
//! Read file and process events (`eslogger` JSON on macOS, fanotify on Linux), attribute each file event to the app that caused
//! it, hide system noise, and show it as plain lines or a live terminal UI.

pub mod cli;
#[cfg(target_os = "linux")]
pub mod collect_linux;
pub mod daemon;
pub mod engine;
pub mod event;
pub mod export;
pub mod history;
#[cfg(target_os = "macos")]
pub mod install;
#[cfg(target_os = "linux")]
#[path = "install_linux.rs"]
pub mod install;
pub mod live;
pub mod output;
pub mod pipeline;
pub mod procs;
pub mod rules;
pub mod sys;
pub mod tui;
pub mod usage;

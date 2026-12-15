//! filemag: see which app touches which file.
//!
//! Read `eslogger` JSON, attribute each file event to the app that caused
//! it, hide system noise, and show it as plain lines or a live terminal UI.

pub mod cli;
pub mod daemon;
pub mod engine;
pub mod event;
pub mod export;
pub mod history;
pub mod install;
pub mod live;
pub mod output;
pub mod pipeline;
pub mod procs;
pub mod rules;
pub mod sys;
pub mod tui;
pub mod usage;

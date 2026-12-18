//! Minimal console logging.
//!
//! The specification requires plain stdout/stderr output only (no log files,
//! no logging framework). Informational lines go to stdout, warnings and
//! errors to stderr.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

static VERBOSE: AtomicBool = AtomicBool::new(false);

/// Enables or disables `[DEBUG]` output (`-v` / `--verbose`).
pub fn set_verbose(on: bool) {
    VERBOSE.store(on, Ordering::Relaxed);
}

/// Returns whether `--verbose` is active.
pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

pub fn info(args: fmt::Arguments<'_>) {
    println!("[INFO] {args}");
}

pub fn ready(args: fmt::Arguments<'_>) {
    println!("[READY] {args}");
}

pub fn debug(args: fmt::Arguments<'_>) {
    if verbose() {
        println!("[DEBUG] {args}");
    }
}

pub fn warn(args: fmt::Arguments<'_>) {
    eprintln!("[WARN] {args}");
}

pub fn error(args: fmt::Arguments<'_>) {
    eprintln!("[ERROR] {args}");
}

macro_rules! info {
    ($($arg:tt)*) => { $crate::log::info(format_args!($($arg)*)) };
}

macro_rules! ready {
    ($($arg:tt)*) => { $crate::log::ready(format_args!($($arg)*)) };
}

macro_rules! debug {
    ($($arg:tt)*) => {
        if $crate::log::verbose() {
            $crate::log::debug(format_args!($($arg)*))
        }
    };
}

macro_rules! warn {
    ($($arg:tt)*) => { $crate::log::warn(format_args!($($arg)*)) };
}

macro_rules! error {
    ($($arg:tt)*) => { $crate::log::error(format_args!($($arg)*)) };
}

//! Minimal console logging.
//!
//! The specification requires plain stdout/stderr output only (no log files,
//! no logging framework). Informational lines go to stdout, warnings and
//! errors to stderr.
//!
//! A server with several workers runs one tunnel per worker; each tunnel
//! runs inside [`tagged`] so that its lines carry the worker, e.g.
//! `[INFO] [10.34.47.55] P2P connected ...`. Untagged lines look exactly
//! like those of llampipe 0.1.0.

use std::fmt;
use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

static VERBOSE: AtomicBool = AtomicBool::new(false);

tokio::task_local! {
    static TAG: Option<Rc<str>>;
}

/// Enables or disables `[DEBUG]` output (`-v` / `--verbose`).
pub fn set_verbose(on: bool) {
    VERBOSE.store(on, Ordering::Relaxed);
}

/// Returns whether `--verbose` is active.
pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

/// Runs `fut` with every log line it prints prefixed by `[tag]`.
pub async fn tagged<F: Future>(tag: &str, fut: F) -> F::Output {
    TAG.scope(Some(Rc::from(tag)), fut).await
}

/// Runs `f` without the current tag (for lines about the whole process).
pub fn untagged<R>(f: impl FnOnce() -> R) -> R {
    TAG.sync_scope(None, f)
}

fn emit(level: &str, to_stderr: bool, args: fmt::Arguments<'_>) {
    let print = |tag: Option<&str>| match (tag, to_stderr) {
        (Some(t), false) => println!("[{level}] [{t}] {args}"),
        (Some(t), true) => eprintln!("[{level}] [{t}] {args}"),
        (None, false) => println!("[{level}] {args}"),
        (None, true) => eprintln!("[{level}] {args}"),
    };
    if TAG.try_with(|t| print(t.as_deref())).is_err() {
        print(None);
    }
}

pub fn info(args: fmt::Arguments<'_>) {
    emit("INFO", false, args);
}

pub fn ready(args: fmt::Arguments<'_>) {
    emit("READY", false, args);
}

pub fn debug(args: fmt::Arguments<'_>) {
    if verbose() {
        emit("DEBUG", false, args);
    }
}

pub fn warn(args: fmt::Arguments<'_>) {
    emit("WARN", true, args);
}

pub fn error(args: fmt::Arguments<'_>) {
    emit("ERROR", true, args);
}

/// One output line of a child process started by llampipe.
pub fn child(name: &str, line: &str) {
    println!("[{name}] {line}");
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

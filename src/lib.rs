//! llampipe: a small TCP tunnel that connects a llama.cpp `ggml-rpc-server`
//! to a MAIN PC using TCP simultaneous open (no relay, no listener on the
//! P2P port).
//!
//! The binary (`src/main.rs`) is a thin wrapper around this library so that
//! the tunnel logic can be exercised by integration tests.

#[macro_use]
pub mod log;

pub mod cli;
pub mod endpoint;
pub mod frame;
pub mod handshake;
pub mod p2p;
pub mod plan;
pub mod relay;
pub mod rpcserver;
pub mod server;
pub mod worker;

/// Version string shown by `--version` and in the startup banner.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

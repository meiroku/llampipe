//! Command line interface (specification §5, extended in llampipe 0.2.0).
//!
//! 0.2.0 keeps every 0.1.0 option and adds a short form:
//!
//! ```text
//! llampipe worker <MAIN_IP>                 (GPU Worker PC)
//! llampipe server <WORKER_IP> [WORKER_IP]... (MAIN PC)
//! ```
//!
//! Local addresses and ports are derived by [`crate::plan`].

use std::ffi::OsString;
use std::net::SocketAddrV4;
use std::time::Duration;

use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand};

use crate::endpoint::{HostSpec, parse_loopback_endpoint, parse_p2p_endpoint, parse_p2p_host};

#[derive(Debug, Parser)]
#[command(
    name = "llampipe",
    version,
    about = "TCP tunnel for llama.cpp ggml-rpc-server using TCP simultaneous open",
    long_about = "llampipe connects a llama.cpp ggml-rpc-server on a GPU Worker PC to a MAIN PC.\n\
                  Both PCs bind a fixed IPv4 endpoint and connect to each other at the same time \
                  (TCP simultaneous open). No relay, VPN, listener on the P2P port or admin rights are used.\n\n\
                  Quick start:\n  \
                  GPU Worker PC:  llampipe worker <MAIN_IP> --rpc-server\n  \
                  MAIN PC:        llampipe server <WORKER_IP> [WORKER_IP]...\n\
                  Wait for [READY] on both, then run llama.cpp with the --rpc list printed by the server.",
    propagate_version = true,
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// MAIN PC side: provide local RPC entrances on loopback and tunnel them to the worker(s)
    Server(ServerArgs),
    /// GPU Worker PC side: forward tunnel sessions to the local ggml-rpc-server
    Worker(WorkerArgs),
}

#[derive(Debug, Clone, Args)]
#[command(after_help = "Examples:\n  \
    llampipe server 10.34.47.55\n  \
    llampipe server 10.34.47.55 10.34.47.56      (one process, two workers: --rpc 127.0.0.1:50050,127.0.0.1:50051)\n  \
    llampipe server --bind 10.34.47.48:52001 --peer 10.34.47.55:51001   (0.1.0 form)")]
pub struct ServerArgs {
    /// Worker PC address(es). PORT is the worker's P2P port [default: 51001]
    #[arg(value_name = "WORKER_IP[:PORT]", value_parser = parse_p2p_host)]
    pub workers: Vec<HostSpec>,

    /// IPv4 address (and port) of this PC for the P2P connection
    /// [default: auto-detected; port 52000 + last octet of the worker IP]
    #[arg(long, value_name = "IP[:PORT]", value_parser = parse_p2p_host)]
    pub bind: Option<HostSpec>,

    /// P2P endpoint of the worker (its --bind); the same as giving WORKER_IP:PORT
    #[arg(long, value_name = "IP:PORT", value_parser = parse_p2p_endpoint, conflicts_with = "workers")]
    pub peer: Option<SocketAddrV4>,

    /// Loopback endpoint llama.cpp connects to (--rpc); loopback only.
    /// With several workers the port is counted up: 50050, 50051, ...
    #[arg(long, value_name = "IP:PORT", default_value = "127.0.0.1:50050", value_parser = parse_loopback_endpoint)]
    pub listen: SocketAddrV4,

    /// Delay in milliseconds before retrying a failed P2P connection attempt
    #[arg(long, value_name = "N", default_value_t = 500, value_parser = clap::value_parser!(u64).range(1..=3_600_000))]
    pub retry_ms: u64,

    /// Show every connection attempt and detailed disconnect reasons
    #[arg(short, long)]
    pub verbose: bool,
}

#[derive(Debug, Clone, Args)]
#[command(after_help = "Examples:\n  \
    llampipe worker 10.34.47.48\n  \
    llampipe worker 10.34.47.48 --rpc-server               (start ggml-rpc-server next to llampipe)\n  \
    llampipe worker 10.34.47.48 --rpc-server=C:\\llama.cpp -- -d CUDA0 -c\n  \
    llampipe worker --bind 10.34.47.55:51001 --peer 10.34.47.48:52001   (0.1.0 form)")]
pub struct WorkerArgs {
    /// MAIN PC address. PORT is the MAIN P2P port
    /// [default: 52000 + last octet of this PC's IP]
    #[arg(value_name = "MAIN_IP[:PORT]", value_parser = parse_p2p_host)]
    pub main: Option<HostSpec>,

    /// IPv4 address (and port) of this PC for the P2P connection
    /// [default: auto-detected; port 51001]
    #[arg(long, value_name = "IP[:PORT]", value_parser = parse_p2p_host)]
    pub bind: Option<HostSpec>,

    /// P2P endpoint of the MAIN PC (its --bind); the same as giving MAIN_IP:PORT
    #[arg(long, value_name = "IP:PORT", value_parser = parse_p2p_endpoint, conflicts_with = "main")]
    pub peer: Option<SocketAddrV4>,

    /// ggml-rpc-server endpoint on this PC; loopback only
    #[arg(long, value_name = "IP:PORT", default_value = "127.0.0.1:50052", value_parser = parse_loopback_endpoint)]
    pub target: SocketAddrV4,

    /// Start ggml-rpc-server on --target and restart it if it exits.
    /// Without PATH, ggml-rpc-server next to llampipe is used; PATH may be
    /// the program or its folder. Extra ggml-rpc-server options go after --
    #[arg(
        long,
        value_name = "PATH",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_parser = clap::value_parser!(OsString)
    )]
    pub rpc_server: Option<OsString>,

    /// Delay in milliseconds before retrying a failed P2P connection attempt
    #[arg(long, value_name = "N", default_value_t = 500, value_parser = clap::value_parser!(u64).range(1..=3_600_000))]
    pub retry_ms: u64,

    /// Show every connection attempt and detailed disconnect reasons
    #[arg(short, long)]
    pub verbose: bool,

    /// Extra options for ggml-rpc-server (with --rpc-server), e.g. -- -d CUDA0 -c
    #[arg(
        last = true,
        value_name = "RPC_ARGS",
        requires = "rpc_server",
        allow_hyphen_values = true
    )]
    pub rpc_args: Vec<OsString>,
}

impl ServerArgs {
    pub fn retry(&self) -> Duration {
        Duration::from_millis(self.retry_ms)
    }
}

impl WorkerArgs {
    pub fn retry(&self) -> Duration {
        Duration::from_millis(self.retry_ms)
    }
}

impl Command {
    pub fn verbose(&self) -> bool {
        match self {
            Command::Server(a) => a.verbose,
            Command::Worker(a) => a.verbose,
        }
    }

    pub fn role_name(&self) -> &'static str {
        match self {
            Command::Server(_) => "server",
            Command::Worker(_) => "worker",
        }
    }
}

impl Cli {
    /// Builds a clap-formatted usage error (exit code 2).
    pub fn usage_error(kind: ErrorKind, message: impl std::fmt::Display) -> clap::Error {
        Cli::command().error(kind, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("llampipe").chain(args.iter().copied()))
    }

    fn server(args: &[&str]) -> ServerArgs {
        let mut v = vec!["server"];
        v.extend_from_slice(args);
        match parse(&v).unwrap().command {
            Command::Server(a) => a,
            Command::Worker(_) => panic!("not server"),
        }
    }

    fn worker(args: &[&str]) -> WorkerArgs {
        let mut v = vec!["worker"];
        v.extend_from_slice(args);
        match parse(&v).unwrap().command {
            Command::Worker(a) => a,
            Command::Server(_) => panic!("not worker"),
        }
    }

    #[test]
    fn cli_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn server_0_1_form_with_defaults() {
        let a = server(&["--bind", "10.34.47.48:52001", "--peer", "10.34.47.55:51001"]);
        assert_eq!(a.bind.unwrap().to_string(), "10.34.47.48:52001");
        assert_eq!(a.peer.unwrap().to_string(), "10.34.47.55:51001");
        assert!(a.workers.is_empty());
        assert_eq!(a.listen.to_string(), "127.0.0.1:50050");
        assert_eq!(a.retry_ms, 500);
        assert!(!a.verbose);
    }

    #[test]
    fn worker_0_1_form_with_all_options() {
        let a = worker(&[
            "--bind",
            "10.34.47.55:51001",
            "--peer",
            "10.34.47.48:52001",
            "--target",
            "127.0.0.1:50060",
            "--retry-ms",
            "250",
            "-v",
        ]);
        assert_eq!(a.target.to_string(), "127.0.0.1:50060");
        assert_eq!(a.retry_ms, 250);
        assert!(a.verbose);
        assert!(a.rpc_server.is_none());
    }

    #[test]
    fn short_forms() {
        let a = server(&["10.34.47.55", "10.34.47.56:51002"]);
        assert_eq!(a.workers.len(), 2);
        assert_eq!(a.workers[1].port, Some(51002));
        assert!(a.bind.is_none() && a.peer.is_none());

        let a = worker(&["10.34.47.48"]);
        assert_eq!(a.main.unwrap().to_string(), "10.34.47.48");
        assert_eq!(a.target.to_string(), "127.0.0.1:50052");

        let a = worker(&["--bind", "10.34.47.55", "10.34.47.48"]);
        assert_eq!(a.bind.unwrap().port, None);
    }

    #[test]
    fn rpc_server_option() {
        let a = worker(&["10.34.47.48", "--rpc-server"]);
        assert_eq!(a.rpc_server.as_deref(), Some(std::ffi::OsStr::new("")));
        assert!(a.rpc_args.is_empty());

        let a = worker(&["--rpc-server", "10.34.47.48"]);
        assert_eq!(a.rpc_server.as_deref(), Some(std::ffi::OsStr::new("")));
        assert_eq!(a.main.unwrap().to_string(), "10.34.47.48");

        let a = worker(&[
            "10.34.47.48",
            "--rpc-server=C:\\llama\\ggml-rpc-server.exe",
            "--",
            "-d",
            "CUDA0",
            "-c",
        ]);
        assert_eq!(
            a.rpc_server.as_deref(),
            Some(std::ffi::OsStr::new("C:\\llama\\ggml-rpc-server.exe"))
        );
        assert_eq!(a.rpc_args, ["-d", "CUDA0", "-c"]);

        let err = parse(&["worker", "10.34.47.48", "--", "-c"]).unwrap_err();
        assert!(err.to_string().contains("--rpc-server"), "{err}");
    }

    #[test]
    fn positional_and_peer_conflict() {
        let err = parse(&["server", "10.0.0.2", "--peer", "10.0.0.3:1"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);
        let err = parse(&["worker", "10.0.0.2", "--peer", "10.0.0.3:1"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);
    }

    #[test]
    fn invalid_values_name_the_option() {
        let err = parse(&["server", "--bind", "0.0.0.0:1", "--peer", "10.0.0.1:1"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
        let msg = err.to_string();
        assert!(msg.contains("--bind"), "{msg}");

        let err = parse(&["server", "--bind", "10.0.0.2:1", "--peer", "host:1"]).unwrap_err();
        assert!(err.to_string().contains("--peer"));

        let err = parse(&["server", "host"]).unwrap_err();
        assert!(err.to_string().contains("WORKER_IP"), "{err}");

        let err = parse(&[
            "server",
            "--bind",
            "10.0.0.2:1",
            "--peer",
            "10.0.0.1:1",
            "--listen",
            "10.0.0.2:50050",
        ])
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("--listen") && msg.contains("loopback"),
            "{msg}"
        );

        let err = parse(&[
            "worker",
            "--bind",
            "10.0.0.2:1",
            "--peer",
            "10.0.0.1:1",
            "--target",
            "0.0.0.0:50052",
        ])
        .unwrap_err();
        assert!(err.to_string().contains("--target"));

        let err = parse(&[
            "worker",
            "--bind",
            "10.0.0.2:1",
            "--peer",
            "10.0.0.1:1",
            "--retry-ms",
            "0",
        ])
        .unwrap_err();
        assert!(err.to_string().contains("--retry-ms"));
    }

    #[test]
    fn version_flag() {
        let err = parse(&["--version"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayVersion);
        assert_eq!(err.to_string().trim(), "llampipe 0.2.0");
    }
}

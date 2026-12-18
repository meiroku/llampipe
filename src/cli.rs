//! Command line interface (specification §5).

use std::net::SocketAddrV4;
use std::time::Duration;

use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand};

use crate::endpoint::{parse_loopback_endpoint, parse_p2p_endpoint};

#[derive(Debug, Parser)]
#[command(
    name = "llampipe",
    version,
    about = "TCP tunnel for llama.cpp ggml-rpc-server using TCP simultaneous open",
    long_about = "llampipe connects a llama.cpp ggml-rpc-server on a GPU Worker PC to a MAIN PC.\n\
                  Both PCs bind a fixed IPv4 endpoint and connect to each other at the same time \
                  (TCP simultaneous open). No relay, VPN, listener on the P2P port or admin rights are used.\n\n\
                  Start `llampipe worker` on the GPU Worker PC and `llampipe server` on the MAIN PC, \
                  wait for [READY] on both, then run llama.cpp with --rpc 127.0.0.1:50050.",
    propagate_version = true,
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// MAIN PC side: provide a local RPC entrance on loopback and tunnel it to the worker
    Server(ServerArgs),
    /// GPU Worker PC side: forward tunnel sessions to the local ggml-rpc-server
    Worker(WorkerArgs),
}

#[derive(Debug, Clone, Args)]
pub struct ServerArgs {
    /// Local IPv4 endpoint (source address and port) of this PC used for the P2P connection
    #[arg(long, value_name = "IP:PORT", value_parser = parse_p2p_endpoint)]
    pub bind: SocketAddrV4,

    /// P2P endpoint of the worker (its --bind)
    #[arg(long, value_name = "IP:PORT", value_parser = parse_p2p_endpoint)]
    pub peer: SocketAddrV4,

    /// Loopback endpoint llama.cpp connects to (--rpc); loopback only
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
pub struct WorkerArgs {
    /// Local IPv4 endpoint (source address and port) of this PC used for the P2P connection
    #[arg(long, value_name = "IP:PORT", value_parser = parse_p2p_endpoint)]
    pub bind: SocketAddrV4,

    /// P2P endpoint of the MAIN PC (its --bind)
    #[arg(long, value_name = "IP:PORT", value_parser = parse_p2p_endpoint)]
    pub peer: SocketAddrV4,

    /// ggml-rpc-server endpoint on this PC; loopback only
    #[arg(long, value_name = "IP:PORT", default_value = "127.0.0.1:50052", value_parser = parse_loopback_endpoint)]
    pub target: SocketAddrV4,

    /// Delay in milliseconds before retrying a failed P2P connection attempt
    #[arg(long, value_name = "N", default_value_t = 500, value_parser = clap::value_parser!(u64).range(1..=3_600_000))]
    pub retry_ms: u64,

    /// Show every connection attempt and detailed disconnect reasons
    #[arg(short, long)]
    pub verbose: bool,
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

    pub fn bind(&self) -> SocketAddrV4 {
        match self {
            Command::Server(a) => a.bind,
            Command::Worker(a) => a.bind,
        }
    }

    pub fn peer(&self) -> SocketAddrV4 {
        match self {
            Command::Server(a) => a.peer,
            Command::Worker(a) => a.peer,
        }
    }
}

impl Cli {
    /// Cross-option checks that clap cannot express per option.
    pub fn validate(&self) -> Result<(), clap::Error> {
        let bind = self.command.bind();
        let peer = self.command.peer();
        if bind == peer {
            return Err(Self::usage_error(
                ErrorKind::ArgumentConflict,
                format!("--bind and --peer must be different endpoints (both are {bind})"),
            ));
        }
        Ok(())
    }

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

    #[test]
    fn cli_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn server_with_defaults() {
        let cli = parse(&[
            "server",
            "--bind",
            "10.34.47.48:52001",
            "--peer",
            "10.34.47.55:51001",
        ])
        .unwrap();
        cli.validate().unwrap();
        let Command::Server(a) = cli.command else {
            panic!("not server")
        };
        assert_eq!(a.bind.to_string(), "10.34.47.48:52001");
        assert_eq!(a.peer.to_string(), "10.34.47.55:51001");
        assert_eq!(a.listen.to_string(), "127.0.0.1:50050");
        assert_eq!(a.retry_ms, 500);
        assert!(!a.verbose);
    }

    #[test]
    fn worker_with_all_options() {
        let cli = parse(&[
            "worker",
            "--bind",
            "10.34.47.55:51001",
            "--peer",
            "10.34.47.48:52001",
            "--target",
            "127.0.0.1:50060",
            "--retry-ms",
            "250",
            "-v",
        ])
        .unwrap();
        cli.validate().unwrap();
        let Command::Worker(a) = cli.command else {
            panic!("not worker")
        };
        assert_eq!(a.target.to_string(), "127.0.0.1:50060");
        assert_eq!(a.retry_ms, 250);
        assert!(a.verbose);
    }

    #[test]
    fn worker_default_target() {
        let cli = parse(&["worker", "--bind", "10.0.0.2:1", "--peer", "10.0.0.1:2"]).unwrap();
        let Command::Worker(a) = cli.command else {
            panic!("not worker")
        };
        assert_eq!(a.target.to_string(), "127.0.0.1:50052");
    }

    #[test]
    fn required_options_are_enforced() {
        let err = parse(&["server", "--bind", "10.0.0.1:1"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
        assert!(err.to_string().contains("--peer"));
        let err = parse(&["worker", "--peer", "10.0.0.1:1"]).unwrap_err();
        assert!(err.to_string().contains("--bind"));
    }

    #[test]
    fn invalid_values_name_the_option() {
        let err = parse(&["server", "--bind", "0.0.0.0:1", "--peer", "10.0.0.1:1"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
        let msg = err.to_string();
        assert!(msg.contains("--bind"), "{msg}");

        let err = parse(&["server", "--bind", "10.0.0.2:1", "--peer", "host:1"]).unwrap_err();
        assert!(err.to_string().contains("--peer"));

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
    fn bind_and_peer_must_differ() {
        let cli = parse(&["server", "--bind", "10.0.0.1:1", "--peer", "10.0.0.1:1"]).unwrap();
        let err = cli.validate().unwrap_err();
        assert!(err.to_string().contains("--bind and --peer"));
        // Same IP, different port is a valid (loopback test) configuration.
        let cli = parse(&["server", "--bind", "127.0.0.1:1", "--peer", "127.0.0.1:2"]).unwrap();
        cli.validate().unwrap();
    }

    #[test]
    fn version_flag() {
        let err = parse(&["--version"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayVersion);
        assert_eq!(err.to_string().trim(), "llampipe 0.1.0");
    }
}

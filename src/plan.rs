//! Turns the command line into concrete endpoints (llampipe 0.2.0).
//!
//! The 0.1.0 form (`--bind IP:PORT --peer IP:PORT`) is used unchanged. In
//! the short form missing values are derived so that both PCs arrive at
//! the same pair of endpoints without further configuration:
//!
//! | value                  | default                                         |
//! |------------------------|-------------------------------------------------|
//! | local IP (`--bind`)    | the address Windows would use to reach the peer |
//! | worker P2P port        | 51001                                           |
//! | MAIN P2P port          | 52000 + last octet of the worker IP             |
//! | server `--listen`      | 127.0.0.1:50050, then 50051, 50052, ...         |
//!
//! The local IP is found with a UDP socket that is only `connect`ed (no
//! packet is sent): the operating system picks the source address of the
//! route to the peer.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::Duration;

use clap::error::ErrorKind;

use crate::cli::{Command, ServerArgs, WorkerArgs};
use crate::endpoint::HostSpec;

/// Default P2P port of a worker.
pub const WORKER_P2P_PORT: u16 = 51001;
/// The MAIN P2P port for a worker is this base + the worker IP's last octet.
pub const MAIN_P2P_PORT_BASE: u16 = 52000;

/// MAIN P2P port used for the tunnel to `worker_ip`.
pub fn main_p2p_port(worker_ip: Ipv4Addr) -> u16 {
    MAIN_P2P_PORT_BASE + u16::from(worker_ip.octets()[3])
}

/// A command line problem found while planning (exit code 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanError {
    pub kind: ErrorKind,
    pub message: String,
}

impl PlanError {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        PlanError {
            kind,
            message: message.into(),
        }
    }
}

/// One server tunnel: a loopback frontend connected to one worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerTunnel {
    pub bind: SocketAddrV4,
    pub peer: SocketAddrV4,
    pub listen: SocketAddrV4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPlan {
    pub tunnels: Vec<ServerTunnel>,
    pub retry: Duration,
    /// Human readable explanations of derived values (logged at startup).
    pub notes: Vec<String>,
}

/// `--rpc-server` as given: the raw PATH value ("" = next to llampipe) and
/// the extra ggml-rpc-server options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcServerRequest {
    pub path: std::ffi::OsString,
    pub args: Vec<std::ffi::OsString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPlan {
    pub bind: SocketAddrV4,
    pub peer: SocketAddrV4,
    pub target: SocketAddrV4,
    pub retry: Duration,
    pub rpc_server: Option<RpcServerRequest>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Server(ServerPlan),
    Worker(WorkerPlan),
}

impl Plan {
    /// Every distinct local P2P endpoint (checked against the adapters).
    pub fn binds(&self) -> Vec<SocketAddrV4> {
        match self {
            Plan::Server(p) => p.tunnels.iter().map(|t| t.bind).collect(),
            Plan::Worker(p) => vec![p.bind],
        }
    }
}

/// Finds the local IPv4 address the OS uses to reach `peer`. Sends nothing.
pub fn detect_local_ip(peer: Ipv4Addr) -> io::Result<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.connect((peer, 9))?;
    match sock.local_addr()? {
        std::net::SocketAddr::V4(a) if !a.ip().is_unspecified() => Ok(*a.ip()),
        other => Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("no usable local IPv4 address (got {other})"),
        )),
    }
}

/// Plans `cmd`. `detect` finds the local IP toward a peer (normally
/// [`detect_local_ip`]).
pub fn build(
    cmd: &Command,
    detect: &mut dyn FnMut(Ipv4Addr) -> io::Result<Ipv4Addr>,
) -> Result<Plan, PlanError> {
    match cmd {
        Command::Server(a) => plan_server(a, detect).map(Plan::Server),
        Command::Worker(a) => plan_worker(a, detect).map(Plan::Worker),
    }
}

fn local_ip(
    bind: Option<HostSpec>,
    peer: Ipv4Addr,
    detect: &mut dyn FnMut(Ipv4Addr) -> io::Result<Ipv4Addr>,
    notes: &mut Vec<String>,
) -> Result<Ipv4Addr, PlanError> {
    if let Some(b) = bind {
        return Ok(b.ip);
    }
    let ip = detect(peer).map_err(|e| {
        PlanError::new(
            ErrorKind::ValueValidation,
            format!(
                "cannot determine the local IPv4 address used to reach {peer}: {e}; \
                 check the network connection or give it with --bind <IP>"
            ),
        )
    })?;
    notes.push(format!(
        "local IP {ip} auto-detected from the route to {peer} (override with --bind)"
    ));
    Ok(ip)
}

fn check_distinct(bind: SocketAddrV4, peer: SocketAddrV4) -> Result<(), PlanError> {
    if bind == peer {
        return Err(PlanError::new(
            ErrorKind::ArgumentConflict,
            format!("--bind and --peer must be different endpoints (both are {bind})"),
        ));
    }
    Ok(())
}

pub fn plan_server(
    a: &ServerArgs,
    detect: &mut dyn FnMut(Ipv4Addr) -> io::Result<Ipv4Addr>,
) -> Result<ServerPlan, PlanError> {
    let workers: Vec<HostSpec> = match a.peer {
        Some(p) => vec![p.into()],
        None => a.workers.clone(),
    };
    if workers.is_empty() {
        return Err(PlanError::new(
            ErrorKind::MissingRequiredArgument,
            "missing worker address: give WORKER_IP (e.g. `llampipe server 10.34.47.55`) \
             or the 0.1.0 options --bind <IP:PORT> --peer <IP:PORT>",
        ));
    }
    if workers.len() > 1
        && let Some(b) = a.bind
        && b.port.is_some()
    {
        return Err(PlanError::new(
            ErrorKind::ArgumentConflict,
            format!(
                "--bind {b} sets one P2P port, but {} workers need one port each; \
                 give --bind {} (IP only) and the ports are derived per worker",
                workers.len(),
                b.ip
            ),
        ));
    }

    let mut notes = Vec::new();
    let mut tunnels: Vec<ServerTunnel> = Vec::with_capacity(workers.len());
    for (i, w) in workers.iter().enumerate() {
        let peer = SocketAddrV4::new(w.ip, w.port.unwrap_or(WORKER_P2P_PORT));
        if let Some(prev) = tunnels.iter().find(|t| t.peer == peer) {
            return Err(PlanError::new(
                ErrorKind::ArgumentConflict,
                format!("worker {} is given more than once", prev.peer),
            ));
        }
        let ip = local_ip(a.bind, w.ip, detect, &mut notes)?;
        let port = match a.bind.and_then(|b| b.port) {
            Some(p) => p,
            None => {
                let p = main_p2p_port(w.ip);
                notes.push(format!(
                    "P2P port {p} = {MAIN_P2P_PORT_BASE} + last octet of worker {} \
                     (the worker derives the same)",
                    w.ip
                ));
                p
            }
        };
        let bind = SocketAddrV4::new(ip, port);
        check_distinct(bind, peer)?;
        if let Some(prev) = tunnels.iter().find(|t| t.bind == bind) {
            return Err(PlanError::new(
                ErrorKind::ArgumentConflict,
                format!(
                    "workers {} and {} would both use the local P2P endpoint {bind} \
                     (MAIN port = {MAIN_P2P_PORT_BASE} + last octet of the worker IP); \
                     run a separate `llampipe server --bind IP:PORT --peer IP:PORT` for one of them",
                    prev.peer.ip(),
                    w.ip
                ),
            ));
        }
        let listen_port = u16::try_from(usize::from(a.listen.port()) + i).map_err(|_| {
            PlanError::new(
                ErrorKind::ValueValidation,
                format!(
                    "--listen {}: no room for {} consecutive ports",
                    a.listen,
                    workers.len()
                ),
            )
        })?;
        tunnels.push(ServerTunnel {
            bind,
            peer,
            listen: SocketAddrV4::new(*a.listen.ip(), listen_port),
        });
    }
    notes.dedup();
    Ok(ServerPlan {
        tunnels,
        retry: a.retry(),
        notes,
    })
}

pub fn plan_worker(
    a: &WorkerArgs,
    detect: &mut dyn FnMut(Ipv4Addr) -> io::Result<Ipv4Addr>,
) -> Result<WorkerPlan, PlanError> {
    let main: HostSpec = match (a.peer, a.main) {
        (Some(p), _) => p.into(),
        (None, Some(m)) => m,
        (None, None) => {
            return Err(PlanError::new(
                ErrorKind::MissingRequiredArgument,
                "missing MAIN PC address: give MAIN_IP (e.g. `llampipe worker 10.34.47.48`) \
                 or the 0.1.0 options --bind <IP:PORT> --peer <IP:PORT>",
            ));
        }
    };
    let mut notes = Vec::new();
    let ip = local_ip(a.bind, main.ip, &mut *detect, &mut notes)?;
    let bind = SocketAddrV4::new(ip, a.bind.and_then(|b| b.port).unwrap_or(WORKER_P2P_PORT));
    let peer_port = match main.port {
        Some(p) => p,
        None => {
            let p = main_p2p_port(ip);
            notes.push(format!(
                "MAIN P2P port {p} = {MAIN_P2P_PORT_BASE} + last octet of this PC's IP {ip} \
                 (the server derives the same)"
            ));
            p
        }
    };
    let peer = SocketAddrV4::new(main.ip, peer_port);
    check_distinct(bind, peer)?;

    let rpc_server = match &a.rpc_server {
        None => None,
        Some(path) => {
            for arg in &a.rpc_args {
                let s = arg.to_string_lossy();
                let name = s.split('=').next().unwrap_or_default();
                if matches!(name, "-H" | "--host" | "-p" | "--port") {
                    return Err(PlanError::new(
                        ErrorKind::ArgumentConflict,
                        format!(
                            "'{s}' must not be passed to ggml-rpc-server: llampipe sets \
                             -H {} -p {} from --target",
                            a.target.ip(),
                            a.target.port()
                        ),
                    ));
                }
            }
            Some(RpcServerRequest {
                path: path.clone(),
                args: a.rpc_args.clone(),
            })
        }
    };

    Ok(WorkerPlan {
        bind,
        peer,
        target: a.target,
        retry: a.retry(),
        rpc_server,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::Parser;

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    /// Detection as on a MAIN PC at .48 / worker PC at .55 on 10.34.47.0/24.
    fn lan(peer: Ipv4Addr) -> io::Result<Ipv4Addr> {
        Ok(match peer.octets() {
            [127, ..] => Ipv4Addr::LOCALHOST,
            [10, 34, 47, 48] => ip("10.34.47.55"),
            [10, 34, 47, _] => ip("10.34.47.48"),
            [192, 168, 9, _] => ip("192.168.9.1"),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::NetworkUnreachable,
                    "no route",
                ));
            }
        })
    }

    fn plan(args: &[&str]) -> Result<Plan, PlanError> {
        let cli =
            Cli::try_parse_from(std::iter::once("llampipe").chain(args.iter().copied())).unwrap();
        build(&cli.command, &mut lan)
    }

    fn server(args: &[&str]) -> ServerPlan {
        let mut v = vec!["server"];
        v.extend_from_slice(args);
        match plan(&v).unwrap() {
            Plan::Server(p) => p,
            Plan::Worker(_) => unreachable!(),
        }
    }

    fn worker(args: &[&str]) -> WorkerPlan {
        let mut v = vec!["worker"];
        v.extend_from_slice(args);
        match plan(&v).unwrap() {
            Plan::Worker(p) => p,
            Plan::Server(_) => unreachable!(),
        }
    }

    fn err(args: &[&str]) -> PlanError {
        plan(args).unwrap_err()
    }

    #[test]
    fn old_form_is_used_verbatim() {
        let p = server(&["--bind", "10.34.47.48:52001", "--peer", "10.34.47.55:51001"]);
        assert_eq!(
            p.tunnels,
            [ServerTunnel {
                bind: "10.34.47.48:52001".parse().unwrap(),
                peer: "10.34.47.55:51001".parse().unwrap(),
                listen: "127.0.0.1:50050".parse().unwrap(),
            }]
        );
        assert!(p.notes.is_empty(), "{:?}", p.notes);

        let p = worker(&["--bind", "10.34.47.55:51001", "--peer", "10.34.47.48:52001"]);
        assert_eq!(p.bind.to_string(), "10.34.47.55:51001");
        assert_eq!(p.peer.to_string(), "10.34.47.48:52001");
        assert_eq!(p.target.to_string(), "127.0.0.1:50052");
        assert!(p.notes.is_empty(), "{:?}", p.notes);
        assert!(p.rpc_server.is_none());
    }

    #[test]
    fn short_forms_agree_on_both_sides() {
        let s = server(&["10.34.47.55"]);
        let w = worker(&["10.34.47.48"]);
        assert_eq!(s.tunnels.len(), 1);
        assert_eq!(s.tunnels[0].bind, w.peer);
        assert_eq!(s.tunnels[0].peer, w.bind);
        assert_eq!(w.bind.to_string(), "10.34.47.55:51001");
        assert_eq!(w.peer.to_string(), "10.34.47.48:52055");
        assert_eq!(s.tunnels[0].listen.to_string(), "127.0.0.1:50050");
        assert!(w.notes.iter().any(|n| n.contains("auto-detected")));
        assert!(s.notes.iter().any(|n| n.contains("52055")));
    }

    #[test]
    fn multiple_workers_get_their_own_ports() {
        let p = server(&["10.34.47.55", "10.34.47.56", "10.34.47.57:51009"]);
        let got: Vec<String> = p
            .tunnels
            .iter()
            .map(|t| format!("{} {} {}", t.bind, t.peer, t.listen))
            .collect();
        assert_eq!(
            got,
            [
                "10.34.47.48:52055 10.34.47.55:51001 127.0.0.1:50050",
                "10.34.47.48:52056 10.34.47.56:51001 127.0.0.1:50051",
                "10.34.47.48:52057 10.34.47.57:51009 127.0.0.1:50052",
            ]
        );
        // Each worker computes the same pair from its side.
        for (t, worker_ip) in p.tunnels.iter().zip(["10.34.47.55", "10.34.47.56"]) {
            let mut det = |_| Ok(ip(worker_ip));
            let cli = Cli::try_parse_from(["llampipe", "worker", "10.34.47.48"]).unwrap();
            let Plan::Worker(w) = build(&cli.command, &mut det).unwrap() else {
                unreachable!()
            };
            assert_eq!((w.bind, w.peer), (t.peer, t.bind));
        }
    }

    #[test]
    fn listen_base_and_bind_ip_override() {
        let p = server(&[
            "--listen",
            "127.0.0.1:60000",
            "--bind",
            "192.168.9.1",
            "10.34.47.55",
            "10.34.47.56",
        ]);
        assert_eq!(p.tunnels[0].bind.to_string(), "192.168.9.1:52055");
        assert_eq!(p.tunnels[1].listen.to_string(), "127.0.0.1:60001");
        assert!(!p.notes.iter().any(|n| n.contains("auto-detected")));

        let w = worker(&["--bind", "10.34.47.60", "10.34.47.48"]);
        assert_eq!(w.bind.to_string(), "10.34.47.60:51001");
        assert_eq!(w.peer.to_string(), "10.34.47.48:52060");
        let w = worker(&["--bind", "10.34.47.60:51111", "10.34.47.48:52001"]);
        assert_eq!(w.bind.to_string(), "10.34.47.60:51111");
        assert_eq!(w.peer.to_string(), "10.34.47.48:52001");
    }

    #[test]
    fn peer_without_bind_derives_bind() {
        let p = server(&["--peer", "10.34.47.55:51001"]);
        assert_eq!(p.tunnels[0].bind.to_string(), "10.34.47.48:52055");
        let w = worker(&["--peer", "10.34.47.48:52001"]);
        assert_eq!(w.bind.to_string(), "10.34.47.55:51001");
    }

    #[test]
    fn loopback_test_setup() {
        let s = server(&["127.0.0.1"]);
        let w = worker(&["127.0.0.1"]);
        assert_eq!(s.tunnels[0].bind.to_string(), "127.0.0.1:52001");
        assert_eq!(s.tunnels[0].peer, w.bind);
        assert_eq!(w.peer, s.tunnels[0].bind);
    }

    #[test]
    fn real_detection_toward_loopback() {
        assert_eq!(
            detect_local_ip(Ipv4Addr::LOCALHOST).unwrap(),
            Ipv4Addr::LOCALHOST
        );
    }

    #[test]
    fn errors() {
        let e = err(&["server"]);
        assert_eq!(e.kind, ErrorKind::MissingRequiredArgument);
        assert!(e.message.contains("WORKER_IP") && e.message.contains("--peer"));
        let e = err(&["worker", "--bind", "127.0.0.1:52001"]);
        assert!(e.message.contains("--peer"), "{}", e.message);

        let e = err(&["server", "--bind", "10.0.0.1:1", "--peer", "10.0.0.1:1"]);
        assert!(e.message.contains("--bind and --peer"));

        let e = err(&[
            "server",
            "--bind",
            "10.34.47.48:52001",
            "10.34.47.55",
            "10.34.47.56",
        ]);
        assert_eq!(e.kind, ErrorKind::ArgumentConflict);
        assert!(e.message.contains("IP only"), "{}", e.message);

        let e = err(&["server", "10.34.47.55", "10.34.47.55"]);
        assert!(e.message.contains("more than once"), "{}", e.message);

        let e = err(&[
            "server",
            "--bind",
            "10.34.47.48",
            "10.34.47.55",
            "10.34.48.55",
        ]);
        assert!(e.message.contains("52055"), "{}", e.message);
        // Different local adapters may use the same port number.
        let p = server(&["10.34.47.55", "192.168.9.55"]);
        assert_eq!(p.tunnels[1].bind.to_string(), "192.168.9.1:52055");

        let e = err(&[
            "server",
            "--listen",
            "127.0.0.1:65535",
            "10.34.47.55",
            "10.34.47.56",
        ]);
        assert!(e.message.contains("--listen"), "{}", e.message);

        let e = err(&["worker", "203.0.113.1"]);
        assert!(e.message.contains("--bind"), "{}", e.message);

        let e = err(&["worker", "10.34.47.48", "--rpc-server", "--", "-p", "1"]);
        assert!(e.message.contains("--target"), "{}", e.message);
        let e = err(&[
            "worker",
            "10.34.47.48",
            "--rpc-server",
            "--",
            "--host=0.0.0.0",
        ]);
        assert_eq!(e.kind, ErrorKind::ArgumentConflict);
    }

    #[test]
    fn rpc_server_request_is_kept() {
        let w = worker(&["10.34.47.48", "--rpc-server=/opt/llama", "--", "-c"]);
        let r = w.rpc_server.unwrap();
        assert_eq!(r.path, "/opt/llama");
        assert_eq!(r.args, ["-c"]);
    }
}

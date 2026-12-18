//! GPU Worker PC side (`llampipe worker`, specification §8 "Worker").
//!
//! 1. Establish the P2P connection (simultaneous open + HELLO), print `[READY]`.
//! 2. Wait for `OPEN`, connect to the local `ggml-rpc-server` (`--target`),
//!    answer `OPEN_OK` (or `OPEN_ERR`), relay data until FIN in both
//!    directions, close the RPC connection.
//! 3. On P2P loss go back to 1.
//!
//! With `--rpc-server` (0.2.0) the worker also starts and supervises
//! `ggml-rpc-server` on the target (see [`crate::rpcserver`]); otherwise it
//! expects one to be running already.

use std::convert::Infallible;
use std::io;
use std::net::{SocketAddr, SocketAddrV4};
use std::time::Duration;

use tokio::net::TcpStream;

use crate::frame::{Frame, open_err};
use crate::handshake::Role;
use crate::p2p::{self, P2pConfig};
use crate::plan::WorkerPlan;
use crate::relay::{TcpTunnel, TunnelError, run_session};
use crate::rpcserver::{self, RpcServerSpec};

/// Time allowed to connect to the RPC target. Shorter than the server's
/// OPEN timeout so that OPEN_ERR always arrives in time.
pub const TARGET_CONNECT_TIMEOUT: Duration = Duration::from_millis(3000);

/// Entry point of `llampipe worker`. Returns only on a fatal error.
/// `rpc` is the resolved `--rpc-server` program, if requested.
pub async fn run(plan: WorkerPlan, rpc: Option<RpcServerSpec>) -> Result<Infallible, String> {
    let cfg = P2pConfig::new(plan.bind, plan.peer, plan.retry);
    let connect = async || p2p::connect_loop(&cfg).await;
    let Some(rpc) = rpc else {
        match serve(plan.target, plan.retry, connect).await {}
    };
    let tunnel = serve_with(plan.target, plan.retry, connect, true);
    let supervisor = rpcserver::supervise(rpc);
    tokio::select! {
        never = tunnel => match never {},
        fatal = supervisor => fatal,
    }
}

/// Runs the worker forever. `connect` yields connected P2P streams.
pub async fn serve<C>(target: SocketAddrV4, retry: Duration, connect: C) -> Infallible
where
    C: AsyncFnMut() -> TcpStream,
{
    serve_with(target, retry, connect, false).await
}

/// [`serve`]; `supervised` means llampipe itself runs the RPC server, which
/// may be (re)starting: refused target connections are then retried for up
/// to [`TARGET_CONNECT_TIMEOUT`].
async fn serve_with<C>(
    target: SocketAddrV4,
    retry: Duration,
    mut connect: C,
    supervised: bool,
) -> Infallible
where
    C: AsyncFnMut() -> TcpStream,
{
    loop {
        let stream = p2p::establish(&mut connect, Role::Worker, retry).await;
        let peer = stream
            .peer_addr()
            .map_or_else(|_| "peer".to_string(), |a| a.to_string());
        ready!("{peer} <-> {target} (waiting for OPEN)");
        let mut tunnel = TcpTunnel::from_stream(stream);
        let err = serve_tunnel(target, &mut tunnel, supervised).await;
        warn!("P2P connection lost: {err}; reconnecting");
        drop(tunnel);
        tokio::time::sleep(retry).await;
    }
}

async fn connect_target(target: SocketAddrV4, supervised: bool) -> Result<TcpStream, (u8, String)> {
    let attempt = async {
        loop {
            match TcpStream::connect(SocketAddr::V4(target)).await {
                Err(e) if supervised && e.kind() == io::ErrorKind::ConnectionRefused => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                other => return other,
            }
        }
    };
    match tokio::time::timeout(TARGET_CONNECT_TIMEOUT, attempt).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => {
            let code = if e.kind() == io::ErrorKind::ConnectionRefused {
                open_err::REFUSED
            } else {
                open_err::OTHER
            };
            Err((code, e.to_string()))
        }
        Err(_) if supervised => Err((
            open_err::REFUSED,
            format!(
                "not accepting connections within {} ms",
                TARGET_CONNECT_TIMEOUT.as_millis()
            ),
        )),
        Err(_) => Err((
            open_err::TIMEOUT,
            format!(
                "connect timeout after {} ms",
                TARGET_CONNECT_TIMEOUT.as_millis()
            ),
        )),
    }
}

/// Handles OPEN requests over one P2P connection until it fails.
async fn serve_tunnel(
    target: SocketAddrV4,
    tunnel: &mut TcpTunnel,
    supervised: bool,
) -> TunnelError {
    loop {
        match tunnel.next_frame().await {
            Ok(Frame::Open) => {}
            Ok(f) => {
                return TunnelError::Unexpected {
                    frame: f.name(),
                    state: "while idle",
                };
            }
            Err(e) => return e,
        }
        debug!("OPEN received; connecting to RPC target {target}");
        match connect_target(target, supervised).await {
            Err((code, reason)) => {
                if supervised {
                    error!(
                        "worker RPC target unavailable: {target}: {reason}. \
                         ggml-rpc-server (started by llampipe) is not running; see the [RPC] lines"
                    );
                } else {
                    error!(
                        "worker RPC target unavailable: {target}: {reason}. \
                         Start ggml-rpc-server first (e.g. ggml-rpc-server -H 127.0.0.1 -p {}) \
                         or let llampipe start it with --rpc-server",
                        target.port()
                    );
                }
                if let Err(e) = tunnel.writer.send_open_err(code).await {
                    return TunnelError::Write(e);
                }
            }
            Ok(mut rpc) => {
                if let Err(e) = rpc.set_nodelay(true) {
                    debug!("could not enable TCP_NODELAY on the RPC connection: {e}");
                }
                if let Err(e) = tunnel.writer.send_open_ok().await {
                    return TunnelError::Write(e);
                }
                info!("session opened: RPC target {target} connected");
                let (mut rr, mut rw) = rpc.split();
                match run_session(&mut rr, &mut rw, tunnel, "RPC target").await {
                    Ok(stats) => info!(
                        "session closed ({} bytes to MAIN, {} bytes from MAIN{}); waiting for next OPEN",
                        stats.sent,
                        stats.received,
                        if stats.local_error {
                            ", RPC connection failed"
                        } else {
                            ""
                        }
                    ),
                    Err(e) => return e,
                }
                // `rpc` is dropped here: the RPC connection is closed.
            }
        }
    }
}

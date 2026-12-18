//! MAIN PC side (`llampipe server`, specification §8 "Server").
//!
//! 1. Bind the loopback frontend (`--listen`).
//! 2. Establish the P2P connection (simultaneous open + HELLO), print `[READY]`.
//! 3. Accept one local client at a time, send `OPEN`, wait for `OPEN_OK`,
//!    relay data until FIN in both directions.
//! 4. On P2P loss go back to 2. The frontend listener stays open.

use std::convert::Infallible;
use std::net::{SocketAddr, SocketAddrV4};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};

use crate::cli::ServerArgs;
use crate::frame::{Frame, open_err};
use crate::handshake::Role;
use crate::p2p::{self, P2pConfig};
use crate::relay::{OPEN_TIMEOUT, TcpTunnel, TunnelError, run_session};

/// Binds the loopback frontend that llama.cpp connects to.
pub async fn bind_frontend(listen: SocketAddrV4) -> Result<TcpListener, String> {
    TcpListener::bind(SocketAddr::V4(listen))
        .await
        .map_err(|e| {
            let hint = match e.kind() {
                std::io::ErrorKind::AddrInUse => {
                    " (another program or llampipe instance already listens on this port)"
                }
                std::io::ErrorKind::PermissionDenied => {
                    " (on Windows the port may be reserved by Hyper-V/WSL: check \
                     `netsh interface ipv4 show excludedportrange protocol=tcp` \
                     and use another --listen port)"
                }
                _ => "",
            };
            format!("frontend listener failed: cannot listen on {listen}: {e}{hint}")
        })
}

/// Entry point of `llampipe server`. Only returns on a fatal startup error.
pub async fn run(args: ServerArgs) -> Result<Infallible, String> {
    let listener = bind_frontend(args.listen).await?;
    info!("frontend listening at {}", args.listen);
    let cfg = P2pConfig::new(args.bind, args.peer, args.retry());
    let connect = async || p2p::connect_loop(&cfg).await;
    match serve(&listener, args.retry(), connect).await {}
}

/// Runs the server forever on an already bound frontend. `connect` yields
/// connected P2P streams (the simultaneous-open loop in production).
pub async fn serve<C>(listener: &TcpListener, retry: Duration, mut connect: C) -> Infallible
where
    C: AsyncFnMut() -> TcpStream,
{
    let frontend = listener
        .local_addr()
        .map_or_else(|_| "frontend".to_string(), |a| a.to_string());
    loop {
        let stream = p2p::establish(&mut connect, Role::Server, retry).await;
        let peer = stream
            .peer_addr()
            .map_or_else(|_| "peer".to_string(), |a| a.to_string());
        ready!("{frontend} <-> {peer}");
        let mut tunnel = TcpTunnel::from_stream(stream);
        let err = serve_tunnel(listener, &mut tunnel).await;
        warn!("P2P connection lost: {err}; reconnecting (frontend {frontend} stays open)");
        drop(tunnel);
        tokio::time::sleep(retry).await;
    }
}

enum OpenAnswer {
    Ok,
    Err(u8),
}

/// Serves local clients over one P2P connection until it fails.
async fn serve_tunnel(listener: &TcpListener, tunnel: &mut TcpTunnel) -> TunnelError {
    loop {
        // Wait for a local client, while also watching the idle P2P
        // connection so that a disconnect is noticed immediately.
        let (mut local, from) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
                    warn!("frontend accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            frame = tunnel.reader.read_frame() => {
                return match frame {
                    Ok(None) => TunnelError::PeerClosed,
                    Ok(Some(f)) => TunnelError::Unexpected { frame: f.name(), state: "while idle" },
                    Err(e) => e.into(),
                };
            }
        };
        info!("local client connected ({from})");
        if let Err(e) = local.set_nodelay(true) {
            debug!("could not enable TCP_NODELAY on the local client: {e}");
        }

        if let Err(e) = tunnel.writer.send_open().await {
            return TunnelError::Write(e);
        }
        let answer = match tokio::time::timeout(OPEN_TIMEOUT, tunnel.next_frame()).await {
            Err(_) => return TunnelError::OpenTimeout,
            Ok(Err(e)) => return e,
            Ok(Ok(Frame::OpenOk)) => OpenAnswer::Ok,
            Ok(Ok(Frame::OpenErr(code))) => OpenAnswer::Err(code),
            Ok(Ok(f)) => {
                return TunnelError::Unexpected {
                    frame: f.name(),
                    state: "while waiting for OPEN_OK",
                };
            }
        };
        match answer {
            OpenAnswer::Err(code) => {
                error!(
                    "worker RPC target unavailable: {} (OPEN_ERR 0x{code:02x}); closing local client. \
                     Is ggml-rpc-server running on the worker?",
                    open_err::describe(code)
                );
                drop(local);
            }
            OpenAnswer::Ok => {
                info!("worker RPC target connected");
                let (mut lr, mut lw) = local.split();
                match run_session(&mut lr, &mut lw, tunnel, "local client").await {
                    Ok(stats) => info!(
                        "session closed ({} bytes sent, {} bytes received{}); waiting for next local client",
                        stats.sent,
                        stats.received,
                        if stats.local_error {
                            ", local connection failed"
                        } else {
                            ""
                        }
                    ),
                    Err(e) => return e,
                }
            }
        }
    }
}

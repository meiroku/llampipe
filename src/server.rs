//! MAIN PC side (`llampipe server`, specification §8 "Server").
//!
//! 1. Bind the loopback frontend (`--listen`).
//! 2. Establish the P2P connection (simultaneous open + HELLO), print `[READY]`.
//! 3. Accept one local client at a time, send `OPEN`, wait for `OPEN_OK`,
//!    relay data until FIN in both directions.
//! 4. On P2P loss go back to 2. The frontend listener stays open.
//!
//! Since 0.2.0 one process can serve several workers: one independent
//! tunnel (frontend + P2P connection) per worker, all on the same thread.

use std::cell::RefCell;
use std::convert::Infallible;
use std::future::Future;
use std::net::{SocketAddr, SocketAddrV4};
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};

use crate::frame::{Frame, open_err};
use crate::handshake::Role;
use crate::log;
use crate::p2p::{self, P2pConfig};
use crate::plan::ServerPlan;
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
pub async fn run(plan: ServerPlan) -> Result<Infallible, String> {
    let multi = plan.tunnels.len() > 1;
    let mut listeners = Vec::with_capacity(plan.tunnels.len());
    for t in &plan.tunnels {
        let listener = bind_frontend(t.listen).await?;
        if multi {
            info!("frontend listening at {} for worker {}", t.listen, t.peer);
        } else {
            info!("frontend listening at {}", t.listen);
        }
        listeners.push(listener);
    }
    let cfgs: Vec<P2pConfig> = plan
        .tunnels
        .iter()
        .map(|t| P2pConfig::new(t.bind, t.peer, plan.retry))
        .collect();

    if !multi {
        let cfg = &cfgs[0];
        let connect = async || p2p::connect_loop(cfg).await;
        match serve(&listeners[0], plan.retry, connect).await {}
    }

    info!(
        "llama.cpp option for these workers: --rpc {}",
        rpc_list(&plan)
    );
    let upstreams = listeners
        .into_iter()
        .zip(&cfgs)
        .map(|(listener, cfg)| Upstream {
            listener,
            tag: cfg.peer.ip().to_string(),
            connect: async move || p2p::connect_loop(cfg).await,
        })
        .collect();
    match serve_many(upstreams, plan.retry).await {}
}

/// The `--rpc` value for llama.cpp, in worker order.
pub fn rpc_list(plan: &ServerPlan) -> String {
    plan.tunnels
        .iter()
        .map(|t| t.listen.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Runs the server forever on an already bound frontend. `connect` yields
/// connected P2P streams (the simultaneous-open loop in production).
pub async fn serve<C>(listener: &TcpListener, retry: Duration, mut connect: C) -> Infallible
where
    C: AsyncFnMut() -> TcpStream,
{
    serve_reporting(listener, retry, &mut connect, &|_| {}).await
}

/// [`serve`], calling `status(true)` when the P2P connection is ready and
/// `status(false)` when it is lost.
async fn serve_reporting<C>(
    listener: &TcpListener,
    retry: Duration,
    connect: &mut C,
    status: &dyn Fn(bool),
) -> Infallible
where
    C: AsyncFnMut() -> TcpStream,
{
    let frontend = listener
        .local_addr()
        .map_or_else(|_| "frontend".to_string(), |a| a.to_string());
    loop {
        let stream = p2p::establish(connect, Role::Server, retry).await;
        let peer = stream
            .peer_addr()
            .map_or_else(|_| "peer".to_string(), |a| a.to_string());
        ready!("{frontend} <-> {peer}");
        status(true);
        let mut tunnel = TcpTunnel::from_stream(stream);
        let err = serve_tunnel(listener, &mut tunnel).await;
        warn!("P2P connection lost: {err}; reconnecting (frontend {frontend} stays open)");
        status(false);
        drop(tunnel);
        tokio::time::sleep(retry).await;
    }
}

/// One worker of a multi-worker server.
pub struct Upstream<C> {
    /// Bound frontend for this worker.
    pub listener: TcpListener,
    /// Log tag of this tunnel (the worker IP).
    pub tag: String,
    /// Yields connected P2P streams to this worker.
    pub connect: C,
}

/// Tracks which tunnels are connected and announces when all are.
struct Board {
    up: RefCell<Vec<bool>>,
    rpc: String,
}

impl Board {
    fn set(&self, i: usize, connected: bool) {
        let mut up = self.up.borrow_mut();
        let was_all = up.iter().all(|u| *u);
        up[i] = connected;
        let n = up.len();
        let count = up.iter().filter(|u| **u).count();
        drop(up);
        log::untagged(|| {
            if count == n && !was_all {
                ready!(
                    "all {n} workers connected; run llama.cpp with --rpc {}",
                    self.rpc
                );
            } else if !connected {
                warn!(
                    "{count} of {n} workers connected; llama.cpp sessions to a missing worker \
                     wait until it reconnects"
                );
            }
        });
    }
}

/// Serves several workers concurrently, one tunnel each. Every tunnel
/// behaves exactly like a single [`serve`]; their log lines are tagged.
pub async fn serve_many<C>(upstreams: Vec<Upstream<C>>, retry: Duration) -> Infallible
where
    C: AsyncFnMut() -> TcpStream,
{
    let rpc = upstreams
        .iter()
        .map(|u| {
            u.listener
                .local_addr()
                .map_or_else(|_| "?".to_string(), |a| a.to_string())
        })
        .collect::<Vec<_>>()
        .join(",");
    let board = Board {
        up: RefCell::new(vec![false; upstreams.len()]),
        rpc,
    };
    let board = &board;
    let mut tunnels: Vec<Pin<Box<dyn Future<Output = Infallible> + '_>>> = upstreams
        .into_iter()
        .enumerate()
        .map(|(i, mut u)| {
            let fut: Pin<Box<dyn Future<Output = Infallible> + '_>> = Box::pin(async move {
                let status = move |connected| board.set(i, connected);
                log::tagged(
                    &u.tag,
                    serve_reporting(&u.listener, retry, &mut u.connect, &status),
                )
                .await
            });
            fut
        })
        .collect();
    // All tunnels run on this task; each is polled whenever the task wakes.
    std::future::poll_fn(move |cx| {
        for t in tunnels.iter_mut() {
            if let Poll::Ready(never) = t.as_mut().poll(cx) {
                match never {}
            }
        }
        Poll::Pending
    })
    .await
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

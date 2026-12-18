//! P2P connection establishment with TCP simultaneous open (specification §6.1).
//!
//! Both ends run the same loop: create a new IPv4 TCP socket, `bind()` it to
//! the fixed local endpoint (`--bind`), `connect()` to the fixed peer
//! endpoint (`--peer`), and retry on failure. There is no `listen()` /
//! `accept()` on the P2P port. When both ends' SYNs cross, the TCP stacks
//! complete the connection as a simultaneous open (RFC 9293 §3.5).
//!
//! Socket options:
//! * `SO_REUSEADDR` is never set (on Windows it would allow binding a port
//!   that is in use and enable socket hijacking). On Windows
//!   `SO_EXCLUSIVEADDRUSE` is set instead, so that no other program can
//!   take over the port while llampipe uses it.
//! * `TCP_NODELAY` is enabled once connected.
//! * `SO_LINGER` with a zero timeout is set before `connect()`, so that a
//!   torn down tunnel *or an abandoned connect attempt* is closed with RST
//!   and the fixed port never lingers in FIN_WAIT/TIME_WAIT, which would
//!   block the immediate rebind needed to reconnect.
//! * TCP keepalive is enabled with short intervals so that a vanished peer
//!   (PC restart, cable pulled) is detected while the tunnel is idle.

use std::fmt;
use std::io;
use std::net::{SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use socket2::{SockRef, TcpKeepalive};
use tokio::net::{TcpSocket, TcpStream};

use crate::handshake::{self, Role};

/// Time allowed for one connect attempt.
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(3000);
/// How often repeated connect failures are summarised in normal mode.
pub const SUMMARY_INTERVAL: Duration = Duration::from_secs(10);

const KEEPALIVE_TIME: Duration = Duration::from_secs(10);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(3);
const KEEPALIVE_RETRIES: u32 = 5;

#[derive(Debug, Clone)]
pub struct P2pConfig {
    pub bind: SocketAddrV4,
    pub peer: SocketAddrV4,
    pub retry: Duration,
    pub connect_timeout: Duration,
}

impl P2pConfig {
    pub fn new(bind: SocketAddrV4, peer: SocketAddrV4, retry: Duration) -> Self {
        P2pConfig {
            bind,
            peer,
            retry,
            connect_timeout: CONNECT_TIMEOUT,
        }
    }
}

/// Why a single connection attempt failed.
#[derive(Debug)]
pub enum AttemptError {
    Socket(io::Error),
    Bind { bind: SocketAddrV4, err: io::Error },
    Connect(io::Error),
    Timeout(Duration),
    WrongEndpoint { local: SocketAddr, peer: SocketAddr },
}

impl AttemptError {
    /// Coarse category, used to print a new message only when the kind of
    /// failure changes.
    fn category(&self) -> (u8, io::ErrorKind) {
        match self {
            AttemptError::Socket(e) => (0, e.kind()),
            AttemptError::Bind { err, .. } => (1, err.kind()),
            AttemptError::Connect(e) => (2, classify_connect(e)),
            AttemptError::Timeout(_) => (3, io::ErrorKind::TimedOut),
            AttemptError::WrongEndpoint { .. } => (4, io::ErrorKind::Other),
        }
    }
}

/// Folds the many "the peer did not accept our SYN" errors into one kind.
fn classify_connect(e: &io::Error) -> io::ErrorKind {
    use io::ErrorKind::*;
    match e.kind() {
        ConnectionRefused | ConnectionReset | ConnectionAborted | HostUnreachable
        | NetworkUnreachable | TimedOut => ConnectionRefused,
        k => k,
    }
}

impl fmt::Display for AttemptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AttemptError::Socket(e) => write!(f, "socket creation failed: {e}"),
            AttemptError::Bind { bind, err } => match err.kind() {
                io::ErrorKind::AddrInUse => write!(
                    f,
                    "local bind failed: address already in use ({bind} is used by another process, \
                     or a previous connection is still in TIME_WAIT)"
                ),
                io::ErrorKind::AddrNotAvailable => write!(
                    f,
                    "local bind failed: address not available ({} is not assigned to an active \
                     network adapter of this PC; check --bind with ipconfig)",
                    bind.ip()
                ),
                io::ErrorKind::PermissionDenied => write!(
                    f,
                    "local bind failed: access denied for {bind} ({err}); on Windows the port may \
                     be in a range reserved by Hyper-V/WSL, check with \
                     `netsh interface ipv4 show excludedportrange protocol=tcp` and choose another port"
                ),
                _ => write!(f, "local bind failed: {err}"),
            },
            AttemptError::Connect(e) => match classify_connect(e) {
                io::ErrorKind::ConnectionRefused => write!(f, "peer unreachable or filtered ({e})"),
                io::ErrorKind::AddrInUse => write!(
                    f,
                    "connect failed: address already in use (the previous connection to the peer \
                     may still be in TIME_WAIT) ({e})"
                ),
                io::ErrorKind::AddrNotAvailable => {
                    write!(f, "connect failed: address not available ({e})")
                }
                _ => write!(f, "connect failed: {e}"),
            },
            AttemptError::Timeout(t) => {
                write!(
                    f,
                    "connect timeout (no answer from peer within {} ms)",
                    t.as_millis()
                )
            }
            AttemptError::WrongEndpoint { local, peer } => write!(
                f,
                "connected with unexpected endpoints {local} <-> {peer}; discarding"
            ),
        }
    }
}

/// Checks before any connection attempt that `ip` exists on this PC by
/// binding it with an ephemeral port.
pub fn check_bind_address(bind: SocketAddrV4) -> io::Result<()> {
    let socket = TcpSocket::new_v4()?;
    socket.bind(SocketAddr::V4(SocketAddrV4::new(*bind.ip(), 0)))
}

/// Creates the P2P socket and binds it to the fixed local endpoint.
///
/// Zero linger is set here, *before* `connect()`: a connect attempt that is
/// abandoned on timeout may already be half way through the handshake
/// (SYN_RECV) or even established in the kernel. Closing such a socket
/// gracefully would leave the fixed port in FIN_WAIT/TIME_WAIT for up to
/// minutes and block every following bind. With zero linger any close is an
/// immediate RST and the port is free again at once.
pub fn new_p2p_socket(bind: SocketAddrV4) -> Result<TcpSocket, AttemptError> {
    let socket = TcpSocket::new_v4().map_err(AttemptError::Socket)?;
    if let Err(e) = SockRef::from(&socket).set_linger(Some(Duration::ZERO)) {
        warn!("could not set SO_LINGER on the P2P socket: {e}");
    }
    // Deliberately no set_reuseaddr(): see module documentation. On Windows
    // SO_EXCLUSIVEADDRUSE additionally stops other programs from binding the
    // same port with SO_REUSEADDR while we use it.
    #[cfg(windows)]
    if let Err(e) = SockRef::from(&socket).set_exclusive_address(true) {
        debug!("could not set SO_EXCLUSIVEADDRUSE: {e}");
    }
    socket
        .bind(SocketAddr::V4(bind))
        .map_err(|err| AttemptError::Bind { bind, err })?;
    Ok(socket)
}

/// One attempt: new socket, bind to the fixed local endpoint, connect to the
/// peer with a timeout.
pub async fn connect_once(cfg: &P2pConfig) -> Result<TcpStream, AttemptError> {
    let socket = new_p2p_socket(cfg.bind)?;
    let stream = match tokio::time::timeout(
        cfg.connect_timeout,
        socket.connect(SocketAddr::V4(cfg.peer)),
    )
    .await
    {
        Err(_) => return Err(AttemptError::Timeout(cfg.connect_timeout)),
        Ok(Err(e)) => return Err(AttemptError::Connect(e)),
        Ok(Ok(s)) => s,
    };
    let local = stream.local_addr().map_err(AttemptError::Connect)?;
    let peer = stream.peer_addr().map_err(AttemptError::Connect)?;
    if local != SocketAddr::V4(cfg.bind) || peer != SocketAddr::V4(cfg.peer) {
        return Err(AttemptError::WrongEndpoint { local, peer });
    }
    configure_stream(&stream);
    Ok(stream)
}

/// Applies TCP_NODELAY and keepalive to a connected P2P socket (zero linger
/// is already set by [`new_p2p_socket`]). Failures are reported but are not
/// fatal.
pub fn configure_stream(stream: &TcpStream) {
    if let Err(e) = stream.set_nodelay(true) {
        warn!("could not enable TCP_NODELAY on the P2P connection: {e}");
    }
    let sock = SockRef::from(stream);
    let base = TcpKeepalive::new()
        .with_time(KEEPALIVE_TIME)
        .with_interval(KEEPALIVE_INTERVAL);
    let with_retries = base.clone().with_retries(KEEPALIVE_RETRIES);
    if sock.set_tcp_keepalive(&with_retries).is_err() {
        // Older Windows builds lack TCP_KEEPCNT; the OS default count is fine.
        if let Err(e) = sock.set_tcp_keepalive(&base) {
            warn!("could not enable TCP keepalive on the P2P connection: {e}");
        }
    }
}

/// Retries [`connect_once`] until it succeeds. Never returns an error; the
/// caller cancels it (Ctrl+C) by dropping the future.
///
/// In normal mode the first failure, every change of the failure reason and
/// a periodic summary are printed; with `--verbose` every attempt is shown.
pub async fn connect_loop(cfg: &P2pConfig) -> TcpStream {
    info!("connecting with TCP simultaneous open");
    info!(
        "start the other side now if it is not running: {} -> {}",
        cfg.bind, cfg.peer
    );
    let started = Instant::now();
    let mut attempt: u64 = 0;
    let mut last_category = None;
    let mut window_start = Instant::now();
    let mut window_attempts: u64 = 0;
    loop {
        attempt += 1;
        window_attempts += 1;
        debug!(
            "connect attempt #{attempt}: bind {} -> connect {}",
            cfg.bind, cfg.peer
        );
        match connect_once(cfg).await {
            Ok(stream) => {
                info!(
                    "P2P connected ({} <-> {}) after {} attempt(s), {:.1} s",
                    cfg.bind,
                    cfg.peer,
                    attempt,
                    started.elapsed().as_secs_f64()
                );
                return stream;
            }
            Err(e) => {
                let category = e.category();
                if crate::log::verbose() {
                    debug!("connect attempt #{attempt} failed: {e}");
                } else if last_category != Some(category) {
                    warn!(
                        "connect attempt failed: {e} (retrying every {} ms)",
                        cfg.retry.as_millis()
                    );
                    window_start = Instant::now();
                    window_attempts = 0;
                } else if window_start.elapsed() >= SUMMARY_INTERVAL {
                    info!(
                        "still waiting for peer {}: {} attempt(s) in the last {} s, last error: {}",
                        cfg.peer,
                        window_attempts,
                        window_start.elapsed().as_secs(),
                        e
                    );
                    window_start = Instant::now();
                    window_attempts = 0;
                }
                last_category = Some(category);
            }
        }
        tokio::time::sleep(cfg.retry).await;
    }
}

/// Repeatedly obtains a connected stream from `connect` and performs the
/// HELLO exchange until it succeeds. Returns the handshaked stream.
pub async fn establish<C>(connect: &mut C, me: Role, retry: Duration) -> TcpStream
where
    C: AsyncFnMut() -> TcpStream,
{
    loop {
        let mut stream = connect().await;
        match handshake::exchange(&mut stream, me).await {
            Ok(peer) => {
                info!(
                    "peer handshake OK: {peer} / protocol={}",
                    handshake::PROTOCOL_VERSION
                );
                return stream;
            }
            Err(e) => {
                error!("{e}; closing the P2P connection and retrying");
                drop(stream);
                tokio::time::sleep(retry).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn attempt_error_messages() {
        let bind = SocketAddrV4::new(Ipv4Addr::new(10, 34, 47, 48), 52001);
        let e = AttemptError::Bind {
            bind,
            err: io::Error::from(io::ErrorKind::AddrInUse),
        };
        assert!(
            e.to_string()
                .starts_with("local bind failed: address already in use")
        );
        let e = AttemptError::Bind {
            bind,
            err: io::Error::from(io::ErrorKind::AddrNotAvailable),
        };
        assert!(
            e.to_string()
                .starts_with("local bind failed: address not available")
        );
        let e = AttemptError::Timeout(CONNECT_TIMEOUT);
        assert!(e.to_string().starts_with("connect timeout"));
        let e = AttemptError::Connect(io::Error::from(io::ErrorKind::ConnectionRefused));
        assert!(e.to_string().starts_with("peer unreachable or filtered"));
        let e = AttemptError::Connect(io::Error::from(io::ErrorKind::HostUnreachable));
        assert!(e.to_string().starts_with("peer unreachable or filtered"));
    }

    #[tokio::test]
    async fn bind_address_check() {
        assert!(check_bind_address(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1)).is_ok());
        // TEST-NET-3 is never assigned to a local interface.
        let err =
            check_bind_address(SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AddrNotAvailable);
    }

    #[tokio::test]
    async fn connect_once_reports_bind_errors() {
        let cfg = P2pConfig::new(
            SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 40000),
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 40001),
            Duration::from_millis(10),
        );
        let err = connect_once(&cfg).await.unwrap_err();
        assert!(err.to_string().contains("address not available"), "{err}");
    }

    /// Regression test: a socket that is dropped after the kernel completed
    /// the handshake (as when the connect timeout fires at the wrong moment)
    /// must not keep the fixed port busy.
    #[tokio::test]
    async fn dropped_socket_frees_the_fixed_port_immediately() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let SocketAddr::V4(peer) = listener.local_addr().unwrap() else {
            unreachable!()
        };
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(bind) = probe.local_addr().unwrap() else {
            unreachable!()
        };
        drop(probe);
        for _ in 0..3 {
            let socket = new_p2p_socket(bind).expect("fixed port must be free again");
            let stream = socket.connect(SocketAddr::V4(peer)).await.unwrap();
            // Dropped without configure_stream(): a graceful close here
            // would leave `bind` in FIN_WAIT/TIME_WAIT.
            drop(stream);
            let _ = listener.accept().await;
        }
    }

    #[tokio::test]
    async fn connect_once_uses_the_fixed_source_port() {
        // A plain listener stands in for the peer here; the point of this
        // test is that the outgoing connection uses exactly --bind.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let SocketAddr::V4(peer) = listener.local_addr().unwrap() else {
            unreachable!()
        };
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(bind) = probe.local_addr().unwrap() else {
            unreachable!()
        };
        drop(probe);
        let cfg = P2pConfig::new(bind, peer, Duration::from_millis(10));
        let (stream, accepted) = tokio::join!(connect_once(&cfg), listener.accept());
        let stream = stream.unwrap();
        let (_s, from) = accepted.unwrap();
        assert_eq!(from, SocketAddr::V4(bind));
        assert!(stream.nodelay().unwrap());
    }
}

//! Bidirectional DATA / FIN forwarding between a local TCP connection and
//! the P2P tunnel (specification §7.2).
//!
//! * local -> tunnel: bytes read from the local connection are sent as
//!   `DATA` frames; local EOF is sent as `FIN`.
//! * tunnel -> local: `DATA` payloads are written to the local connection;
//!   `FIN` shuts down only the write half of the local connection.
//!
//! A session ends when a `FIN` has been sent and a `FIN` has been received.
//! Half-closed connections therefore keep working: data can keep flowing in
//! one direction after the other direction has finished.
//!
//! Local I/O errors (the local client or RPC server reset its connection)
//! end the session gracefully: the local side is treated as closed, `FIN`
//! is sent, and remaining tunnel data is discarded until the peer's `FIN`.
//! P2P errors abort the session and are returned to the caller, which drops
//! the P2P connection and reconnects.

use std::fmt;
use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use crate::frame::{Frame, FrameError, FrameReader, FrameWriter};

/// Time allowed between `OPEN` and `OPEN_OK` / `OPEN_ERR`.
pub const OPEN_TIMEOUT: Duration = Duration::from_millis(5000);

/// Why a P2P connection can no longer be used.
#[derive(Debug)]
pub enum TunnelError {
    /// Reading a frame failed (I/O error or invalid frame).
    Read(FrameError),
    /// Writing to the P2P connection failed.
    Write(io::Error),
    /// The peer closed the P2P connection.
    PeerClosed,
    /// A valid frame arrived in a state where it is not allowed.
    Unexpected {
        frame: &'static str,
        state: &'static str,
    },
    /// The worker did not answer `OPEN` in time.
    OpenTimeout,
}

impl fmt::Display for TunnelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TunnelError::Read(e) => write!(f, "{e}"),
            TunnelError::Write(e) => write!(f, "P2P write failed: {e}"),
            TunnelError::PeerClosed => f.write_str("P2P connection closed by peer"),
            TunnelError::Unexpected { frame, state } => {
                write!(f, "invalid frame: unexpected {frame} {state}")
            }
            TunnelError::OpenTimeout => write!(
                f,
                "no OPEN_OK/OPEN_ERR from worker within {} ms",
                OPEN_TIMEOUT.as_millis()
            ),
        }
    }
}

impl std::error::Error for TunnelError {}

impl From<FrameError> for TunnelError {
    fn from(e: FrameError) -> Self {
        TunnelError::Read(e)
    }
}

/// An established, handshaked P2P connection split into a frame reader and
/// a frame writer. The 64 KiB buffers inside are reused for every session.
pub struct Tunnel<R, W> {
    pub reader: FrameReader<R>,
    pub writer: FrameWriter<W>,
}

pub type TcpTunnel = Tunnel<ReadHalf<TcpStream>, WriteHalf<TcpStream>>;

impl TcpTunnel {
    /// Wraps a handshaked P2P stream.
    ///
    /// `tokio::io::split` is used instead of `TcpStream::into_split` on
    /// purpose: tokio's `OwnedWriteHalf` sends FIN when dropped, which would
    /// turn every teardown into a graceful close and leave the fixed P2P
    /// port in TIME_WAIT. With these halves, dropping the tunnel just closes
    /// the socket, and the zero linger set in `p2p::configure_stream` makes
    /// that an immediate RST so the port can be rebound at once.
    pub fn from_stream(stream: TcpStream) -> Self {
        let (r, w) = tokio::io::split(stream);
        Tunnel::new(r, w)
    }
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Tunnel<R, W> {
    pub fn new(r: R, w: W) -> Self {
        Tunnel {
            reader: FrameReader::new(r),
            writer: FrameWriter::new(w),
        }
    }

    /// Reads the next frame, mapping a clean close to [`TunnelError::PeerClosed`].
    pub async fn next_frame(&mut self) -> Result<Frame<'_>, TunnelError> {
        match self.reader.read_frame().await? {
            Some(f) => Ok(f),
            None => Err(TunnelError::PeerClosed),
        }
    }
}

/// Byte counters of a finished session.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SessionStats {
    /// Bytes read from the local connection and sent to the peer.
    pub sent: u64,
    /// Bytes received from the peer and written to the local connection.
    pub received: u64,
    /// The local connection failed (reset) instead of closing normally.
    pub local_error: bool,
}

/// Runs one data session until FIN has been exchanged in both directions.
///
/// `local_name` is used in log messages ("local client" / "RPC target").
pub async fn run_session<LR, LW, PR, PW>(
    local_read: &mut LR,
    local_write: &mut LW,
    tunnel: &mut Tunnel<PR, PW>,
    local_name: &str,
) -> Result<SessionStats, TunnelError>
where
    LR: AsyncRead + Unpin,
    LW: AsyncWrite + Unpin,
    PR: AsyncRead + Unpin,
    PW: AsyncWrite + Unpin,
{
    // Signalled when writing to the local connection failed, so that the
    // local->tunnel direction stops waiting for local data and sends FIN.
    let local_broken = Notify::new();
    let up = pump_up(local_read, &mut tunnel.writer, &local_broken, local_name);
    let down = pump_down(&mut tunnel.reader, local_write, &local_broken, local_name);
    let ((sent, up_err), (received, down_err)) = tokio::try_join!(up, down)?;
    Ok(SessionStats {
        sent,
        received,
        local_error: up_err || down_err,
    })
}

/// local -> tunnel. Returns (bytes sent, local error happened).
async fn pump_up<LR, PW>(
    local: &mut LR,
    writer: &mut FrameWriter<PW>,
    local_broken: &Notify,
    local_name: &str,
) -> Result<(u64, bool), TunnelError>
where
    LR: AsyncRead + Unpin,
    PW: AsyncWrite + Unpin,
{
    let mut sent = 0u64;
    let mut local_error = false;
    loop {
        // Only the local read is raced against the notification: a frame
        // write to the tunnel is never interrupted half way.
        let read = tokio::select! {
            r = writer.fill_from(local) => r,
            _ = local_broken.notified() => {
                debug!("{local_name}: stopping local reads after a local write error");
                Ok(0)
            }
        };
        match read {
            Ok(0) => break,
            Ok(n) => {
                writer.send_filled(n).await.map_err(TunnelError::Write)?;
                sent += n as u64;
            }
            Err(e) => {
                warn!("{local_name} connection read failed: {e}; ending session");
                local_error = true;
                break;
            }
        }
    }
    writer.send_fin().await.map_err(TunnelError::Write)?;
    debug!("{local_name}: EOF -> FIN sent ({sent} bytes)");
    Ok((sent, local_error))
}

/// tunnel -> local. Returns (bytes received, local error happened).
async fn pump_down<PR, LW>(
    reader: &mut FrameReader<PR>,
    local: &mut LW,
    local_broken: &Notify,
    local_name: &str,
) -> Result<(u64, bool), TunnelError>
where
    PR: AsyncRead + Unpin,
    LW: AsyncWrite + Unpin,
{
    let mut received = 0u64;
    let mut local_ok = true;
    loop {
        match reader.read_frame().await? {
            None => return Err(TunnelError::PeerClosed),
            Some(Frame::Data(payload)) => {
                received += payload.len() as u64;
                if !local_ok {
                    continue;
                }
                if let Err(e) = local.write_all(payload).await {
                    warn!(
                        "{local_name} connection write failed: {e}; discarding data until the session ends"
                    );
                    local_ok = false;
                    local_broken.notify_one();
                }
            }
            Some(Frame::Fin) => {
                debug!("{local_name}: FIN received -> shutting down local write half");
                if local_ok && let Err(e) = local.shutdown().await {
                    debug!("{local_name}: shutdown of write half failed: {e}");
                }
                return Ok((received, !local_ok));
            }
            Some(other) => {
                return Err(TunnelError::Unexpected {
                    frame: other.name(),
                    state: "during a data session",
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, DuplexStream, ReadHalf, WriteHalf, duplex, split};

    type Half = (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>);
    type MemTunnel = Tunnel<ReadHalf<DuplexStream>, WriteHalf<DuplexStream>>;

    /// Two tunnel ends connected by a small in-memory pipe.
    fn tunnel_pair(cap: usize) -> (MemTunnel, MemTunnel) {
        let (a, b) = duplex(cap);
        let (ar, aw) = split(a);
        let (br, bw) = split(b);
        (Tunnel::new(ar, aw), Tunnel::new(br, bw))
    }

    /// A local connection: (our end split, the application's end).
    fn local_pair(cap: usize) -> (Half, DuplexStream) {
        let (ours, app) = duplex(cap);
        (split(ours), app)
    }

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| ((i * 131 + seed as usize) % 256) as u8)
            .collect()
    }

    #[tokio::test]
    async fn bidirectional_transfer_large_data() {
        let (mut ta, mut tb) = tunnel_pair(1024);
        let ((mut ar, mut aw), app_a) = local_pair(333);
        let ((mut br, mut bw), app_b) = local_pair(4096);

        let a_to_b = pattern(3_000_001, 1);
        let b_to_a = pattern(1_234_567, 2);
        let (send_a, send_b) = (a_to_b.clone(), b_to_a.clone());

        // Application on side A: write everything, half-close, read all.
        let app_a_task = tokio::spawn(async move {
            let (mut rd, mut wr) = split(app_a);
            let w = async {
                wr.write_all(&send_a).await.unwrap();
                wr.shutdown().await.unwrap();
            };
            let r = async {
                let mut v = Vec::new();
                rd.read_to_end(&mut v).await.unwrap();
                v
            };
            let ((), got) = tokio::join!(w, r);
            got
        });
        // Application on side B: echo-free peer that sends its own data.
        let app_b_task = tokio::spawn(async move {
            let (mut rd, mut wr) = split(app_b);
            let w = async {
                wr.write_all(&send_b).await.unwrap();
                wr.shutdown().await.unwrap();
            };
            let r = async {
                let mut v = Vec::new();
                rd.read_to_end(&mut v).await.unwrap();
                v
            };
            let ((), got) = tokio::join!(w, r);
            got
        });

        let (sa, sb) = tokio::join!(
            run_session(&mut ar, &mut aw, &mut ta, "A"),
            run_session(&mut br, &mut bw, &mut tb, "B"),
        );
        let (sa, sb) = (sa.unwrap(), sb.unwrap());
        assert_eq!(sa.sent, a_to_b.len() as u64);
        assert_eq!(sa.received, b_to_a.len() as u64);
        assert_eq!(sb.sent, b_to_a.len() as u64);
        assert_eq!(sb.received, a_to_b.len() as u64);
        assert!(!sa.local_error && !sb.local_error);

        assert_eq!(app_a_task.await.unwrap(), b_to_a);
        assert_eq!(app_b_task.await.unwrap(), a_to_b);
    }

    #[tokio::test]
    async fn half_close_keeps_reverse_direction_open() {
        let (mut ta, mut tb) = tunnel_pair(256);
        let ((mut ar, mut aw), app_a) = local_pair(256);
        let ((mut br, mut bw), app_b) = local_pair(256);

        // A sends a request and half-closes immediately; B reads the full
        // request (until EOF), then answers and closes. This only works if
        // FIN is propagated as a half-close.
        let client = tokio::spawn(async move {
            let (mut rd, mut wr) = split(app_a);
            wr.write_all(b"request").await.unwrap();
            wr.shutdown().await.unwrap();
            let mut v = Vec::new();
            rd.read_to_end(&mut v).await.unwrap();
            v
        });
        let service = tokio::spawn(async move {
            let (mut rd, mut wr) = split(app_b);
            let mut req = Vec::new();
            rd.read_to_end(&mut req).await.unwrap();
            assert_eq!(req, b"request");
            tokio::time::sleep(Duration::from_millis(20)).await;
            let reply = pattern(200_000, 9);
            wr.write_all(&reply).await.unwrap();
            wr.shutdown().await.unwrap();
            reply
        });

        let (sa, sb) = tokio::join!(
            run_session(&mut ar, &mut aw, &mut ta, "A"),
            run_session(&mut br, &mut bw, &mut tb, "B"),
        );
        sa.unwrap();
        sb.unwrap();
        let reply = service.await.unwrap();
        assert_eq!(client.await.unwrap(), reply);
    }

    #[tokio::test]
    async fn local_reset_ends_session_on_both_sides() {
        let (mut ta, mut tb) = tunnel_pair(256);
        let ((mut ar, mut aw), app_a) = local_pair(64);
        let ((mut br, mut bw), app_b) = local_pair(64);

        // Side A's application vanishes without reading. Side B's
        // application keeps sending until it notices EOF on its read side.
        drop(app_a);
        let service = tokio::spawn(async move {
            let (mut rd, mut wr) = split(app_b);
            let mut buf = [0u8; 16];
            let n = rd.read(&mut buf).await.unwrap();
            assert_eq!(n, 0, "FIN from A must arrive as EOF");
            let _ = wr.write_all(b"late reply").await;
            let _ = wr.shutdown().await;
        });

        let (sa, sb) = tokio::join!(
            run_session(&mut ar, &mut aw, &mut ta, "A"),
            run_session(&mut br, &mut bw, &mut tb, "B"),
        );
        let sa = sa.unwrap();
        sb.unwrap();
        assert_eq!(sa.sent, 0);
        service.await.unwrap();

        // The tunnel is still usable afterwards.
        tb.writer.send_open().await.unwrap();
        assert_eq!(ta.next_frame().await.unwrap(), Frame::Open);
    }

    #[tokio::test]
    async fn sequential_sessions_reuse_the_tunnel() {
        let (mut ta, mut tb) = tunnel_pair(512);
        for round in 0..5u8 {
            let ((mut ar, mut aw), app_a) = local_pair(128);
            let ((mut br, mut bw), app_b) = local_pair(128);
            let msg = pattern(10_000 + round as usize, round);
            let m = msg.clone();
            let client = tokio::spawn(async move {
                let (mut rd, mut wr) = split(app_a);
                wr.write_all(&m).await.unwrap();
                wr.shutdown().await.unwrap();
                let mut v = Vec::new();
                rd.read_to_end(&mut v).await.unwrap();
                v
            });
            // Echo service.
            let echo = tokio::spawn(async move {
                let (mut rd, mut wr) = split(app_b);
                tokio::io::copy(&mut rd, &mut wr).await.unwrap();
                wr.shutdown().await.unwrap();
            });
            let (sa, sb) = tokio::join!(
                run_session(&mut ar, &mut aw, &mut ta, "A"),
                run_session(&mut br, &mut bw, &mut tb, "B"),
            );
            sa.unwrap();
            sb.unwrap();
            echo.await.unwrap();
            assert_eq!(client.await.unwrap(), msg);
        }
    }

    #[tokio::test]
    async fn unexpected_frame_in_session_is_a_tunnel_error() {
        let (mut ta, mut tb) = tunnel_pair(256);
        let ((mut ar, mut aw), _app_a) = local_pair(64);
        tb.writer.send_open_ok().await.unwrap();
        let err = run_session(&mut ar, &mut aw, &mut ta, "A")
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                TunnelError::Unexpected {
                    frame: "OPEN_OK",
                    ..
                }
            ),
            "{err}"
        );
    }

    #[tokio::test]
    async fn peer_close_during_session_is_a_tunnel_error() {
        let (mut ta, tb) = tunnel_pair(256);
        let ((mut ar, mut aw), _app_a) = local_pair(64);
        drop(tb);
        let err = run_session(&mut ar, &mut aw, &mut ta, "A")
            .await
            .unwrap_err();
        assert!(
            matches!(err, TunnelError::PeerClosed | TunnelError::Write(_)),
            "{err}"
        );
    }
}

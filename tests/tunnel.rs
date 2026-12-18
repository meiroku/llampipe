//! Integration tests of the server and worker control flow over real TCP
//! sockets on loopback.
//!
//! The P2P link is injected: each test hands pre-connected TCP stream pairs
//! to `server::serve` and `worker::serve`, so everything after the
//! simultaneous open (HELLO, OPEN/OPEN_OK/OPEN_ERR, DATA/FIN relay, session
//! reuse, reconnect, protocol errors) runs exactly as in production. The
//! simultaneous open itself is exercised by `scripts/e2e_netns.py`.

use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::timeout;

use llampipe::frame::{FrameReader, encode_header};
use llampipe::handshake::{self, Role};
use llampipe::{server, worker};

const RETRY: Duration = Duration::from_millis(20);
const LIMIT: Duration = Duration::from_secs(30);

fn v4(addr: SocketAddr) -> SocketAddrV4 {
    match addr {
        SocketAddr::V4(a) => a,
        SocketAddr::V6(_) => panic!("expected IPv4"),
    }
}

/// Breaks a P2P link the way a vanished peer would: both ends receive a
/// FIN. (A local `shutdown(Both)` would not wake a pending read on Windows.)
struct Kill(std::net::TcpStream, std::net::TcpStream);

impl Kill {
    fn kill(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Write);
        let _ = self.1.shutdown(std::net::Shutdown::Write);
    }
}

/// A connected loopback TCP pair plus a handle that can break it.
async fn tcp_pair() -> (TcpStream, TcpStream, Kill) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (a, b) = tokio::join!(TcpStream::connect(addr), listener.accept());
    let a = a.unwrap().into_std().unwrap();
    let b = b.unwrap().0.into_std().unwrap();
    let kill = Kill(a.try_clone().unwrap(), b.try_clone().unwrap());
    (
        TcpStream::from_std(a).unwrap(),
        TcpStream::from_std(b).unwrap(),
        kill,
    )
}

struct Ctx {
    frontend: SocketAddr,
    to_server: mpsc::UnboundedSender<TcpStream>,
    to_worker: mpsc::UnboundedSender<TcpStream>,
    server_connects: Arc<AtomicUsize>,
}

impl Ctx {
    /// Provides one P2P link to server and worker; returns a kill handle.
    async fn link(&self) -> Kill {
        let (a, b, kill) = tcp_pair().await;
        self.to_server.send(a).unwrap();
        self.to_worker.send(b).unwrap();
        kill
    }

    async fn client(&self) -> TcpStream {
        TcpStream::connect(self.frontend).await.unwrap()
    }
}

/// Runs a server and a worker (forwarding to `target`) next to `body`.
async fn with_tunnel<F, Fut>(target: SocketAddrV4, body: F)
where
    F: FnOnce(Ctx) -> Fut,
    Fut: Future<Output = ()>,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (to_server, mut server_rx) = mpsc::unbounded_channel::<TcpStream>();
    let (to_worker, mut worker_rx) = mpsc::unbounded_channel::<TcpStream>();
    let server_connects = Arc::new(AtomicUsize::new(0));
    let ctx = Ctx {
        frontend: listener.local_addr().unwrap(),
        to_server,
        to_worker,
        server_connects: server_connects.clone(),
    };
    let server = server::serve(&listener, RETRY, async || {
        let s = server_rx
            .recv()
            .await
            .expect("server wants another P2P link");
        server_connects.fetch_add(1, Ordering::SeqCst);
        s
    });
    let worker = worker::serve(target, RETRY, async || {
        worker_rx
            .recv()
            .await
            .expect("worker wants another P2P link")
    });
    tokio::select! {
        _ = server => unreachable!("server::serve returned"),
        _ = worker => unreachable!("worker::serve returned"),
        r = timeout(LIMIT, body(ctx)) => r.expect("test timed out"),
    }
}

/// Echo service standing in for ggml-rpc-server.
async fn echo_target() -> SocketAddrV4 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = v4(listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
                let _ = w.shutdown().await;
            });
        }
    });
    addr
}

/// A loopback port with nothing listening on it.
fn closed_port() -> SocketAddrV4 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    v4(l.local_addr().unwrap())
}

fn pattern(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2654435761).wrapping_add(1);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

/// Sends `data`, half-closes, and returns everything received until EOF.
async fn roundtrip(mut s: TcpStream, data: &[u8]) -> Vec<u8> {
    let (mut r, mut w) = s.split();
    let send = async {
        w.write_all(data).await.unwrap();
        w.shutdown().await.unwrap();
    };
    let recv = async {
        let mut v = Vec::new();
        r.read_to_end(&mut v).await.unwrap();
        v
    };
    tokio::join!(send, recv).1
}

#[tokio::test]
async fn sessions_reuse_one_p2p_connection() {
    let target = echo_target().await;
    with_tunnel(target, |ctx| async move {
        ctx.link().await;
        for i in 0..5 {
            let data = pattern(300_000 + i * 7, i as u32);
            let got = roundtrip(ctx.client().await, &data).await;
            assert_eq!(got.len(), data.len());
            assert!(got == data, "session {i}: data corrupted");
        }
        assert_eq!(ctx.server_connects.load(Ordering::SeqCst), 1);
    })
    .await;
}

#[tokio::test]
async fn large_binary_transfer_is_lossless_and_ordered() {
    let target = echo_target().await;
    with_tunnel(target, |ctx| async move {
        ctx.link().await;
        let data = pattern(16 * 1024 * 1024 + 12345, 99);
        let got = roundtrip(ctx.client().await, &data).await;
        assert_eq!(got.len(), data.len());
        assert!(got == data, "data corrupted");
    })
    .await;
}

#[tokio::test]
async fn half_close_request_then_response() {
    // A service that reads the whole request until EOF and only then
    // answers: works only if FIN is relayed as a half-close.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = v4(listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut req = Vec::new();
                s.read_to_end(&mut req).await.unwrap();
                tokio::time::sleep(Duration::from_millis(50)).await;
                let mut reply = format!("{} bytes:", req.len()).into_bytes();
                reply.extend(req.iter().rev());
                s.write_all(&reply).await.unwrap();
                s.shutdown().await.unwrap();
            });
        }
    });
    with_tunnel(target, |ctx| async move {
        ctx.link().await;
        let req = pattern(200_000, 5);
        let got = roundtrip(ctx.client().await, &req).await;
        let mut expected = b"200000 bytes:".to_vec();
        expected.extend(req.iter().rev());
        assert!(got == expected);
    })
    .await;
}

#[tokio::test]
async fn target_down_gives_open_err_and_keeps_p2p() {
    let target = closed_port();
    with_tunnel(target, |ctx| async move {
        ctx.link().await;
        // Nothing listens on the target: the local client is closed.
        let mut c = ctx.client().await;
        let mut buf = [0u8; 16];
        let n = c.read(&mut buf).await.unwrap_or(0);
        assert_eq!(n, 0);

        // Start the RPC target on that port; the same P2P link serves it.
        let listener = TcpListener::bind(SocketAddr::V4(target)).await.unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let (mut r, mut w) = s.split();
            tokio::io::copy(&mut r, &mut w).await.unwrap();
            w.shutdown().await.unwrap();
        });
        let got = roundtrip(ctx.client().await, b"hello rpc").await;
        assert_eq!(got, b"hello rpc");
        assert_eq!(ctx.server_connects.load(Ordering::SeqCst), 1);
    })
    .await;
}

#[tokio::test]
async fn reconnects_after_p2p_loss_while_idle_and_during_session() {
    let target = echo_target().await;
    with_tunnel(target, |ctx| async move {
        let kill = ctx.link().await;
        assert_eq!(roundtrip(ctx.client().await, b"one").await, b"one");

        // Break the idle P2P link; both sides must ask for a new one.
        kill.kill();
        let kill = ctx.link().await;
        assert_eq!(roundtrip(ctx.client().await, b"two").await, b"two");
        assert_eq!(ctx.server_connects.load(Ordering::SeqCst), 2);

        // Break it in the middle of a session: the local client is closed.
        let mut c = ctx.client().await;
        c.write_all(b"partial").await.unwrap();
        let mut buf = [0u8; 7];
        c.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"partial");
        kill.kill();
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest).await; // EOF or reset
        assert!(rest.is_empty());

        ctx.link().await;
        assert_eq!(roundtrip(ctx.client().await, b"three").await, b"three");
        assert_eq!(ctx.server_connects.load(Ordering::SeqCst), 3);
    })
    .await;
}

#[tokio::test]
async fn concurrent_clients_are_served_one_at_a_time() {
    let target = echo_target().await;
    with_tunnel(target, |ctx| async move {
        ctx.link().await;
        let mut first = ctx.client().await;
        first.write_all(b"first").await.unwrap();
        let mut buf = [0u8; 5];
        first.read_exact(&mut buf).await.unwrap();

        // The second client waits in the accept backlog while the first
        // session is open.
        let second = ctx.client().await;
        let second_task = tokio::spawn(async move { roundtrip(second, b"second").await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!second_task.is_finished());

        first.shutdown().await.unwrap();
        let mut rest = Vec::new();
        first.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
        assert_eq!(second_task.await.unwrap(), b"second");
    })
    .await;
}

#[tokio::test]
async fn bad_handshake_is_rejected_and_retried() {
    let target = echo_target().await;
    with_tunnel(target, |ctx| async move {
        // First "peer" of the server speaks another protocol.
        let (a, mut fake, _) = tcp_pair().await;
        ctx.to_server.send(a).unwrap();
        fake.write_all(b"OTHER-HELLO!").await.unwrap();
        let mut hello = [0u8; 12];
        fake.read_exact(&mut hello).await.unwrap();
        assert_eq!(&hello[..8], b"LLMPIPE1");
        // The server closes it after the mismatch.
        let mut rest = Vec::new();
        let _ = fake.read_to_end(&mut rest).await;

        // First "peer" of the worker claims to be a worker as well.
        let (b, mut fake, _) = tcp_pair().await;
        ctx.to_worker.send(b).unwrap();
        fake.write_all(&handshake::encode(Role::Worker))
            .await
            .unwrap();
        let mut rest = Vec::new();
        let _ = fake.read_to_end(&mut rest).await;
        assert_eq!(rest, handshake::encode(Role::Worker));

        // A proper link works afterwards.
        ctx.link().await;
        assert_eq!(roundtrip(ctx.client().await, b"ok").await, b"ok");
    })
    .await;
}

#[tokio::test]
async fn protocol_error_drops_the_p2p_connection() {
    let target = echo_target().await;
    with_tunnel(target, |ctx| async move {
        // A fake worker that handshakes correctly and then sends garbage.
        let (a, mut fake, _) = tcp_pair().await;
        ctx.to_server.send(a).unwrap();
        handshake::exchange(&mut fake, Role::Worker).await.unwrap();
        fake.write_all(&[0x55, 0, 0, 0, 0]).await.unwrap();
        let mut rest = Vec::new();
        let _ = fake.read_to_end(&mut rest).await; // server drops the link
        assert!(rest.is_empty());

        // A fake server that announces an oversized DATA frame to the worker.
        let (b, mut fake, _) = tcp_pair().await;
        ctx.to_worker.send(b).unwrap();
        handshake::exchange(&mut fake, Role::Server).await.unwrap();
        fake.write_all(&encode_header(0x10, 70_000)).await.unwrap();
        let mut rest = Vec::new();
        let _ = fake.read_to_end(&mut rest).await;
        assert!(rest.is_empty());

        ctx.link().await;
        assert_eq!(
            roundtrip(ctx.client().await, b"still fine").await,
            b"still fine"
        );
        assert_eq!(ctx.server_connects.load(Ordering::SeqCst), 2);
    })
    .await;
}

#[tokio::test]
async fn worker_answers_open_with_open_err_code() {
    // Drive the worker directly with a hand-written server side.
    let target = closed_port();
    let (to_worker, mut worker_rx) = mpsc::unbounded_channel::<TcpStream>();
    let worker = worker::serve(target, RETRY, async || worker_rx.recv().await.unwrap());
    let body = async {
        let (mut ours, theirs, _k) = tcp_pair().await;
        to_worker.send(theirs).unwrap();
        handshake::exchange(&mut ours, Role::Server).await.unwrap();
        let (r, mut w) = ours.into_split();
        let mut reader = FrameReader::new(r);
        w.write_all(&encode_header(0x01, 0)).await.unwrap(); // OPEN
        let frame = reader.read_frame().await.unwrap().unwrap();
        assert_eq!(
            frame,
            llampipe::frame::Frame::OpenErr(llampipe::frame::open_err::REFUSED)
        );
    };
    tokio::select! {
        _ = worker => unreachable!(),
        r = timeout(LIMIT, body) => r.unwrap(),
    }
}

/// Echo service that first sends `hello`, to tell targets apart.
async fn greeting_echo_target(hello: u8) -> SocketAddrV4 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = v4(listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                w.write_all(&[hello]).await.unwrap();
                let _ = tokio::io::copy(&mut r, &mut w).await;
                let _ = w.shutdown().await;
            });
        }
    });
    addr
}

/// Polls all futures on the current task until one finishes.
async fn race_all<T>(mut futs: Vec<std::pin::Pin<Box<dyn Future<Output = T> + '_>>>) -> T {
    std::future::poll_fn(move |cx| {
        for f in futs.iter_mut() {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(cx) {
                return std::task::Poll::Ready(v);
            }
        }
        std::task::Poll::Pending
    })
    .await
}

#[tokio::test]
async fn one_server_process_serves_several_workers() {
    const N: usize = 3;
    let mut upstreams = Vec::new();
    let mut workers: Vec<std::pin::Pin<Box<dyn Future<Output = std::convert::Infallible>>>> =
        Vec::new();
    let mut links = Vec::new();
    let mut frontends = Vec::new();
    for i in 0..N {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        frontends.push(listener.local_addr().unwrap());
        let (to_server, mut server_rx) = mpsc::unbounded_channel::<TcpStream>();
        let (to_worker, mut worker_rx) = mpsc::unbounded_channel::<TcpStream>();
        links.push((to_server, to_worker));
        upstreams.push(server::Upstream {
            listener,
            tag: format!("w{i}"),
            connect: async move || server_rx.recv().await.expect("server link"),
        });
        let target = greeting_echo_target(b'A' + i as u8).await;
        workers.push(Box::pin(worker::serve(target, RETRY, async move || {
            worker_rx.recv().await.expect("worker link")
        })));
    }
    let link = async |i: usize| {
        let (a, b, kill) = tcp_pair().await;
        links[i].0.send(a).unwrap();
        links[i].1.send(b).unwrap();
        kill
    };
    let session = async |i: usize, seed: u32| {
        let data = pattern(200_000, seed);
        let got = roundtrip(TcpStream::connect(frontends[i]).await.unwrap(), &data).await;
        assert_eq!(
            got[0],
            b'A' + i as u8,
            "frontend {i} reached the wrong worker"
        );
        assert!(got[1..] == data[..], "frontend {i}: data corrupted");
    };
    let body = async {
        let mut kills = Vec::new();
        for i in 0..N {
            kills.push(link(i).await);
        }
        // All frontends work at the same time, each to its own worker.
        let all = async {
            tokio::join!(session(0, 1), session(1, 2), session(2, 3));
        };
        all.await;
        // Losing one worker does not disturb the others.
        kills[1].kill();
        session(0, 4).await;
        session(2, 5).await;
        kills[1] = link(1).await;
        session(1, 6).await;
    };
    workers.push(Box::pin(server::serve_many(upstreams, RETRY)));
    tokio::select! {
        _ = race_all(workers) => unreachable!("a tunnel returned"),
        r = timeout(LIMIT, body) => r.expect("test timed out"),
    }
}

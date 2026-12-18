//! Tests of `--rpc-server` supervision with `examples/fake_rpc_server.rs`
//! standing in for llama.cpp's ggml-rpc-server (built by `cargo test`; run
//! `cargo build --examples` first when running this file alone).

use std::ffi::OsString;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use llampipe::rpcserver::{Restart, RpcServerSpec, supervise_with};

fn fake_program() -> PathBuf {
    // Examples are built next to the binaries: target/<profile>/examples.
    let bin = std::path::Path::new(env!("CARGO_BIN_EXE_llampipe"));
    let p = bin
        .parent()
        .unwrap()
        .join("examples")
        .join(format!("fake_rpc_server{}", std::env::consts::EXE_SUFFIX));
    assert!(
        p.is_file(),
        "{} missing: run `cargo build --examples`",
        p.display()
    );
    p
}

fn free_port() -> SocketAddrV4 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    match l.local_addr().unwrap() {
        std::net::SocketAddr::V4(a) => a,
        _ => unreachable!(),
    }
}

fn spec(target: SocketAddrV4, extra: &[&str]) -> RpcServerSpec {
    RpcServerSpec {
        program: fake_program(),
        target,
        extra_args: extra.iter().map(OsString::from).collect(),
    }
}

const FAST: Restart = Restart {
    first: Duration::from_millis(100),
    max: Duration::from_millis(200),
    stable: Duration::from_secs(60),
};

fn temp_file(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("llampipe-{name}-{}", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

fn starts(file: &PathBuf) -> usize {
    std::fs::read_to_string(file).map_or(0, |s| s.lines().count())
}

async fn wait_until(what: &str, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn echo_ok(target: SocketAddrV4) -> bool {
    let Ok(mut s) = TcpStream::connect(target).await else {
        return false;
    };
    s.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    s.read_exact(&mut buf).await.is_ok() && &buf == b"ping"
}

#[tokio::test]
async fn starts_the_rpc_server_and_kills_it_when_dropped() {
    let target = free_port();
    let spec = spec(target, &[]);
    {
        let sup = supervise_with(&spec, FAST);
        tokio::select! {
            r = sup => panic!("supervisor returned: {r:?}"),
            () = wait_until("the RPC server", async || echo_ok(target).await) => {}
        }
    }
    // Dropping the supervisor (as on Ctrl+C) kills the child.
    wait_until("the RPC server to be killed", async || {
        TcpStream::connect(target).await.is_err()
    })
    .await;
}

#[tokio::test]
async fn restarts_the_rpc_server_when_it_exits() {
    let target = free_port();
    let file = temp_file("restarts");
    let f = file.to_str().unwrap();
    let spec = spec(
        target,
        &["--exit-after-ms", "300", "--exit-code", "3", "--starts", f],
    );
    tokio::select! {
        r = supervise_with(&spec, FAST) => panic!("supervisor returned: {r:?}"),
        () = wait_until("3 starts", async || starts(&file) >= 3) => {}
    }
    let _ = std::fs::remove_file(&file);
}

#[tokio::test]
async fn uses_an_rpc_server_that_is_already_running() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let target = match busy.local_addr().unwrap() {
        std::net::SocketAddr::V4(a) => a,
        _ => unreachable!(),
    };
    let file = temp_file("reuse");
    let spec = spec(target, &["--starts", file.to_str().unwrap()]);
    tokio::select! {
        r = supervise_with(&spec, FAST) => panic!("supervisor returned: {r:?}"),
        () = tokio::time::sleep(Duration::from_millis(1500)) => {}
    }
    assert_eq!(starts(&file), 0, "a second RPC server was started");
}

#[tokio::test]
async fn unrunnable_program_is_fatal_with_a_hint() {
    // What Windows reports when a DLL is missing (STATUS_DLL_NOT_FOUND),
    // and what the Linux loader reports for a missing shared library.
    let (code, needle) = if cfg!(windows) {
        ((0xC000_0135_u32 as i32).to_string(), "DLL")
    } else {
        ("127".to_string(), "shared library")
    };
    let target = free_port();
    let spec = spec(target, &["--fail-code", &code]);
    let err = tokio::time::timeout(Duration::from_secs(20), supervise_with(&spec, FAST))
        .await
        .expect("supervisor kept restarting")
        .unwrap_err();
    assert!(err.contains(needle), "{err}");

    let mut missing = spec.clone();
    missing.program = std::env::temp_dir().join("llampipe-no-such-program");
    let err = supervise_with(&missing, FAST).await.unwrap_err();
    assert!(err.contains("cannot start"), "{err}");
}

//! Tests of the `llampipe` executable: options, validation, exit codes and
//! Ctrl+C handling.

use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_llampipe");

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("failed to run llampipe")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn version() {
    let o = run(&["--version"]);
    assert!(o.status.success());
    assert_eq!(stdout(&o), "llampipe 0.1.0\n");
}

#[test]
fn help_lists_both_commands() {
    let o = run(&["--help"]);
    assert!(o.status.success());
    let s = stdout(&o);
    assert!(s.contains("server") && s.contains("worker"), "{s}");

    for (cmd, opts) in [
        (
            "server",
            ["--bind", "--peer", "--listen", "--retry-ms", "--verbose"],
        ),
        (
            "worker",
            ["--bind", "--peer", "--target", "--retry-ms", "--verbose"],
        ),
    ] {
        let o = run(&[cmd, "--help"]);
        assert!(o.status.success());
        let s = stdout(&o);
        for opt in opts {
            assert!(s.contains(opt), "{cmd} --help lacks {opt}:\n{s}");
        }
    }
}

#[test]
fn no_arguments_prints_usage_and_fails() {
    let o = run(&[]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn invalid_values_fail_before_connecting() {
    let cases: &[(&[&str], &str)] = &[
        (
            &["server", "--bind", "0.0.0.0:52001", "--peer", "10.0.0.1:1"],
            "--bind",
        ),
        (
            &[
                "server",
                "--bind",
                "127.0.0.1:52001",
                "--peer",
                "peer.local:1",
            ],
            "--peer",
        ),
        (
            &["server", "--bind", "127.0.0.1:52001", "--peer", "[::1]:1"],
            "--peer",
        ),
        (
            &[
                "server",
                "--bind",
                "127.0.0.1:52001",
                "--peer",
                "127.0.0.1:0",
            ],
            "--peer",
        ),
        (
            &[
                "server",
                "--bind",
                "127.0.0.1:52001",
                "--peer",
                "127.0.0.1:1",
                "--listen",
                "10.1.2.3:50050",
            ],
            "--listen",
        ),
        (
            &[
                "worker",
                "--bind",
                "127.0.0.1:52001",
                "--peer",
                "127.0.0.1:1",
                "--target",
                "192.168.0.10:50052",
            ],
            "--target",
        ),
        (
            &[
                "worker",
                "--bind",
                "127.0.0.1:52001",
                "--peer",
                "127.0.0.1:1",
                "--retry-ms",
                "0",
            ],
            "--retry-ms",
        ),
        (&["worker", "--bind", "127.0.0.1:52001"], "--peer"),
        (
            &[
                "server",
                "--bind",
                "127.0.0.1:52001",
                "--peer",
                "127.0.0.1:52001",
            ],
            "--bind and --peer",
        ),
    ];
    for (args, needle) in cases {
        let o = run(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        let e = stderr(&o);
        assert!(e.contains(needle), "{args:?}: expected '{needle}' in:\n{e}");
        assert!(
            !stdout(&o).contains("connecting"),
            "{args:?} started connecting"
        );
    }
}

#[test]
fn bind_address_must_exist_on_this_pc() {
    // 203.0.113.0/24 (TEST-NET-3) is never assigned to a local adapter.
    let o = run(&[
        "worker",
        "--bind",
        "203.0.113.7:51001",
        "--peer",
        "127.0.0.1:52001",
    ]);
    assert_eq!(o.status.code(), Some(2));
    let e = stderr(&o);
    assert!(e.contains("--bind") && e.contains("not assigned"), "{e}");
}

#[test]
fn frontend_port_in_use_is_fatal() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let listen = format!("127.0.0.1:{port}");
    let o = run(&[
        "server",
        "--bind",
        "127.0.0.1:1",
        "--peer",
        "127.0.0.1:2",
        "--listen",
        &listen,
    ]);
    assert_eq!(o.status.code(), Some(1));
    let e = stderr(&o);
    assert!(e.contains("frontend listener failed"), "{e}");
}

/// Ctrl+C (SIGINT) ends the process cleanly with exit code 0.
#[cfg(unix)]
#[test]
fn ctrl_c_exits_cleanly() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = probe.local_addr().unwrap().to_string();
    drop(probe);
    let mut child = Command::new(BIN)
        .args([
            "worker",
            "--bind",
            &bind,
            "--peer",
            "127.0.0.1:9",
            "--retry-ms",
            "50",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    loop {
        let line = lines.next().expect("llampipe exited early").unwrap();
        if line.contains("connecting with TCP simultaneous open") {
            break;
        }
    }
    let status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(
            Instant::now() < deadline,
            "llampipe did not exit after SIGINT"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
    let rest: Vec<String> = lines.map_while(Result::ok).collect();
    assert!(
        rest.iter().any(|l| l.contains("Ctrl+C received")),
        "{rest:?}"
    );
}

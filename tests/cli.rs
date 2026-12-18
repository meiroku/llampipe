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
    assert_eq!(stdout(&o), "llampipe 0.2.0\n");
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
            ["--bind", "--peer", "--target", "--rpc-server", "--retry-ms"],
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
        (&["server"], "WORKER_IP"),
        (&["worker"], "MAIN_IP"),
        (&["server", "10.0.0.5", "--peer", "10.0.0.5:1"], "--peer"),
        (&["server", "127.0.0.1", "127.0.0.1"], "more than once"),
        (
            &[
                "server",
                "--bind",
                "127.0.0.1:52001",
                "127.0.0.2",
                "127.0.0.3",
            ],
            "IP only",
        ),
        (
            &[
                "worker",
                "127.0.0.1",
                "--rpc-server=/no/such/ggml-rpc-server",
            ],
            "does not exist",
        ),
        (
            &["worker", "127.0.0.1", "--rpc-server"],
            "not found next to llampipe",
        ),
        (&["worker", "127.0.0.1", "--", "-c"], "--rpc-server"),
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

#[cfg(unix)]
mod running {
    //! Tests that start llampipe, read its output and stop it with SIGINT.

    use std::io::{BufRead, BufReader, Lines};
    use std::net::SocketAddr;
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::time::{Duration, Instant};

    use super::BIN;

    pub struct Running {
        child: Child,
        lines: Lines<BufReader<ChildStdout>>,
        pub seen: Vec<String>,
    }

    impl Running {
        pub fn start(args: &[&str]) -> Running {
            let mut child = Command::new(BIN)
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let lines = BufReader::new(child.stdout.take().unwrap()).lines();
            Running {
                child,
                lines,
                seen: Vec::new(),
            }
        }

        /// Reads output until a line contains `needle`; returns that line.
        pub fn wait_for(&mut self, needle: &str) -> String {
            loop {
                let line = match self.lines.next() {
                    Some(Ok(l)) => l,
                    _ => panic!(
                        "llampipe ended before '{needle}':\n{}",
                        self.seen.join("\n")
                    ),
                };
                self.seen.push(line.clone());
                if line.contains(needle) {
                    return line;
                }
            }
        }

        /// Kills llampipe with SIGKILL (no cleanup possible).
        pub fn kill_hard(mut self) {
            self.child.kill().unwrap();
            self.child.wait().unwrap();
        }

        /// Sends SIGINT and returns the exit code and the remaining output.
        pub fn interrupt(mut self) -> (Option<i32>, Vec<String>) {
            let status = Command::new("kill")
                .args(["-INT", &self.child.id().to_string()])
                .status()
                .unwrap();
            assert!(status.success());
            let deadline = Instant::now() + Duration::from_secs(10);
            let status = loop {
                if let Some(s) = self.child.try_wait().unwrap() {
                    break s;
                }
                assert!(
                    Instant::now() < deadline,
                    "llampipe did not exit after SIGINT"
                );
                std::thread::sleep(Duration::from_millis(20));
            };
            let rest = self.lines.map_while(Result::ok).collect();
            (status.code(), rest)
        }
    }

    pub fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn fake_rpc_server() -> String {
        let p = std::path::Path::new(BIN)
            .parent()
            .unwrap()
            .join("examples")
            .join("fake_rpc_server");
        assert!(
            p.is_file(),
            "{} missing: run `cargo build --examples`",
            p.display()
        );
        p.to_string_lossy().into_owned()
    }

    /// Ctrl+C (SIGINT) ends the process cleanly with exit code 0.
    #[test]
    fn ctrl_c_exits_cleanly() {
        let bind = format!("127.0.0.1:{}", free_port());
        let mut r = Running::start(&[
            "worker",
            "--bind",
            &bind,
            "--peer",
            "127.0.0.1:9",
            "--retry-ms",
            "50",
        ]);
        r.wait_for("connecting with TCP simultaneous open");
        let (code, rest) = r.interrupt();
        assert_eq!(code, Some(0));
        assert!(
            rest.iter().any(|l| l.contains("Ctrl+C received")),
            "{rest:?}"
        );
    }

    #[test]
    fn short_worker_form_derives_the_main_port() {
        let bind = format!("127.0.0.1:{}", free_port());
        let mut r = Running::start(&["worker", "127.0.0.1", "--bind", &bind, "--retry-ms", "50"]);
        let role = r.wait_for("role=worker");
        assert!(
            role.contains(&format!(
                "bind={bind} peer=127.0.0.1:52001 target=127.0.0.1:50052"
            )),
            "{role}"
        );
        r.wait_for("MAIN P2P port 52001 = 52000 + last octet");
        r.wait_for("connecting with TCP simultaneous open");
        assert_eq!(r.interrupt().0, Some(0));
    }

    #[test]
    fn short_worker_form_auto_detects_the_local_ip() {
        let mut r = Running::start(&["worker", "127.0.0.1:9", "--retry-ms", "50"]);
        let role = r.wait_for("role=worker");
        assert!(
            role.contains("bind=127.0.0.1:51001 peer=127.0.0.1:9"),
            "{role}"
        );
        r.wait_for("local IP 127.0.0.1 auto-detected");
        assert_eq!(r.interrupt().0, Some(0));
    }

    #[test]
    fn one_server_for_two_workers() {
        let listen = free_port();
        let w1 = free_port();
        let w2 = free_port();
        let listen_arg = format!("127.0.0.1:{listen}");
        let (a, b) = (format!("127.0.0.2:{w1}"), format!("127.0.0.3:{w2}"));
        let mut r = Running::start(&[
            "server",
            &a,
            &b,
            "--listen",
            &listen_arg,
            "--retry-ms",
            "50",
        ]);
        r.wait_for("role=server workers=2");
        let rpc = r.wait_for("--rpc ");
        assert!(
            rpc.ends_with(&format!(
                "--rpc 127.0.0.1:{listen},127.0.0.1:{}",
                listen + 1
            )),
            "{rpc}"
        );
        // Both frontends are open and each tunnel logs with its worker tag.
        for port in [listen, listen + 1] {
            let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
            std::net::TcpStream::connect(addr).expect("frontend not listening");
        }
        r.wait_for("[INFO] [127.0.0.2] connecting with TCP simultaneous open");
        r.wait_for("[INFO] [127.0.0.3] connecting with TCP simultaneous open");
        assert_eq!(r.interrupt().0, Some(0));
    }

    #[test]
    fn worker_starts_and_stops_the_rpc_server() {
        let target = format!("127.0.0.1:{}", free_port());
        let bind = format!("127.0.0.1:{}", free_port());
        let rpc = format!("--rpc-server={}", fake_rpc_server());
        let mut r = Running::start(&[
            "worker",
            "127.0.0.1:9",
            "--bind",
            &bind,
            "--target",
            &target,
            &rpc,
            "--",
            "--extra",
        ]);
        let started = r.wait_for("starting ggml-rpc-server:");
        assert!(
            started.contains(&format!("-H 127.0.0.1 -p {} --extra", &target[10..])),
            "{started}"
        );
        r.wait_for("[RPC] fake rpc server listening on");
        std::net::TcpStream::connect(&target).expect("RPC server not listening");
        let (code, _) = r.interrupt();
        assert_eq!(code, Some(0));
        // The child is gone with llampipe.
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::net::TcpStream::connect(&target).is_ok() {
            assert!(
                Instant::now() < deadline,
                "ggml-rpc-server survived llampipe"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Even when llampipe is killed without any chance to clean up, its
    /// ggml-rpc-server does not stay behind (PR_SET_PDEATHSIG).
    #[cfg(target_os = "linux")]
    #[test]
    fn rpc_server_dies_with_a_killed_llampipe() {
        let target = format!("127.0.0.1:{}", free_port());
        let bind = format!("127.0.0.1:{}", free_port());
        let rpc = format!("--rpc-server={}", fake_rpc_server());
        let mut r = Running::start(&[
            "worker",
            "127.0.0.1:9",
            "--bind",
            &bind,
            "--target",
            &target,
            &rpc,
        ]);
        r.wait_for("[RPC] fake rpc server listening on");
        r.kill_hard();
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::net::TcpStream::connect(&target).is_ok() {
            assert!(
                Instant::now() < deadline,
                "ggml-rpc-server survived a killed llampipe"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

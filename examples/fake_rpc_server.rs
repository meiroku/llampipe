//! Stand-in for llama.cpp's `ggml-rpc-server` used by the `--rpc-server`
//! tests: listens on `-H HOST -p PORT` and echoes every connection.
//!
//! Test options:
//! * `--exit-after-ms N` / `--exit-code C`: exit with code C after N ms
//! * `--starts FILE`: append one line to FILE at every start
//! * `--fail-code C`: exit with code C immediately (before listening)

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

fn main() {
    let mut host = "127.0.0.1".to_string();
    let mut port = "50052".to_string();
    let mut exit_after: Option<u64> = None;
    let mut exit_code = 0;
    let mut fail_code: Option<i32> = None;
    let mut starts: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().expect("missing value");
        match a.as_str() {
            "-H" | "--host" => host = val(),
            "-p" | "--port" => port = val(),
            "--exit-after-ms" => exit_after = Some(val().parse().unwrap()),
            "--exit-code" => exit_code = val().parse().unwrap(),
            "--fail-code" => fail_code = Some(val().parse().unwrap()),
            "--starts" => starts = Some(val()),
            other => println!("ignoring option {other}"),
        }
    }
    if let Some(f) = &starts {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(f)
            .unwrap();
        writeln!(file, "start").unwrap();
    }
    if let Some(c) = fail_code {
        eprintln!("fake rpc server failing with code {c}");
        std::process::exit(c);
    }
    let listener = match TcpListener::bind(format!("{host}:{port}")) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Failed to bind {host}:{port}: {e}");
            std::process::exit(1);
        }
    };
    println!("fake rpc server listening on {host}:{port}");
    eprintln!("fake rpc server stderr line");
    std::io::stdout().flush().unwrap();
    if let Some(ms) = exit_after {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            std::process::exit(exit_code);
        });
    }
    for conn in listener.incoming() {
        let Ok(mut conn) = conn else { continue };
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            loop {
                match conn.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if conn.write_all(&buf[..n]).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    }
}

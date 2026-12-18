//! `llampipe` executable: argument parsing, startup checks, Ctrl+C handling
//! and exit codes.
//!
//! Exit codes: 0 = normal end (Ctrl+C), 1 = fatal runtime error (for
//! example the frontend listener could not be opened), 2 = invalid
//! command line.

use std::io;
use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;

use llampipe::cli::Cli;
use llampipe::plan::{self, Plan};
use llampipe::rpcserver::{self, RpcServerSpec};
use llampipe::{log, p2p, server, worker};

fn main() -> ExitCode {
    let cli = Cli::parse();
    log::set_verbose(cli.command.verbose());
    let plan = match plan::build(&cli.command, &mut plan::detect_local_ip) {
        Ok(p) => p,
        Err(e) => Cli::usage_error(e.kind, e.message).exit(),
    };
    let rpc = match &plan {
        Plan::Worker(w) => w.rpc_server.as_ref().map(|req| {
            match rpcserver::resolve_program(&req.path, rpcserver::exe_dir().as_deref()) {
                Ok(program) => RpcServerSpec {
                    program,
                    target: w.target,
                    extra_args: req.args.clone(),
                },
                Err(msg) => Cli::usage_error(
                    ErrorKind::ValueValidation,
                    format!("invalid value for '--rpc-server[=<PATH>]': {msg}"),
                )
                .exit(),
            }
        }),
        Plan::Server(_) => None,
    };

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            log::error(format_args!("cannot start the async runtime: {e}"));
            return ExitCode::from(1);
        }
    };
    runtime.block_on(run(plan, rpc))
}

fn announce(plan: &Plan, rpc: Option<&RpcServerSpec>) {
    log::info(format_args!(
        "llampipe {} ({}-{})",
        llampipe::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    match plan {
        Plan::Server(p) if p.tunnels.len() == 1 => {
            let t = &p.tunnels[0];
            log::info(format_args!(
                "role=server bind={} peer={} listen={}",
                t.bind, t.peer, t.listen
            ));
        }
        Plan::Server(p) => {
            log::info(format_args!("role=server workers={}", p.tunnels.len()));
            for t in &p.tunnels {
                log::info(format_args!(
                    "worker {}: bind={} peer={} listen={}",
                    t.peer.ip(),
                    t.bind,
                    t.peer,
                    t.listen
                ));
            }
        }
        Plan::Worker(w) => {
            log::info(format_args!(
                "role=worker bind={} peer={} target={}",
                w.bind, w.peer, w.target
            ));
            if let Some(r) = rpc {
                log::info(format_args!(
                    "ggml-rpc-server is started and supervised by llampipe: {}",
                    r.program.display()
                ));
            }
        }
    }
    let notes = match plan {
        Plan::Server(p) => &p.notes,
        Plan::Worker(w) => &w.notes,
    };
    for n in notes {
        log::info(format_args!("{n}"));
    }
}

/// Ctrl+C listener that is registered as soon as it is created (unlike
/// `tokio::signal::ctrl_c()`, which registers at its first poll), so that a
/// Ctrl+C during startup ends llampipe cleanly as well.
struct CtrlC {
    #[cfg(unix)]
    inner: tokio::signal::unix::Signal,
    #[cfg(windows)]
    inner: tokio::signal::windows::CtrlC,
}

impl CtrlC {
    fn new() -> io::Result<CtrlC> {
        #[cfg(unix)]
        let inner = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        #[cfg(windows)]
        let inner = tokio::signal::windows::ctrl_c()?;
        Ok(CtrlC { inner })
    }

    async fn recv(&mut self) {
        self.inner.recv().await;
    }
}

async fn run(plan: Plan, rpc: Option<RpcServerSpec>) -> ExitCode {
    let ctrl_c = CtrlC::new();
    announce(&plan, rpc.as_ref());
    let mut ctrl_c = match ctrl_c {
        Ok(c) => Some(c),
        Err(e) => {
            log::warn(format_args!("Ctrl+C handler unavailable: {e}"));
            None
        }
    };

    // Local P2P addresses must belong to this PC (checked before any attempt).
    for bind in plan.binds() {
        if let Err(e) = p2p::check_bind_address(bind) {
            let reason = if e.kind() == io::ErrorKind::AddrNotAvailable {
                format!(
                    "{} is not assigned to any active network adapter of this PC (check ipconfig)",
                    bind.ip()
                )
            } else {
                e.to_string()
            };
            Cli::usage_error(
                ErrorKind::ValueValidation,
                format!("invalid value '{bind}' for '--bind <IP[:PORT]>': {reason}"),
            )
            .exit();
        }
    }

    let work = async move {
        match plan {
            Plan::Server(p) => server::run(p).await,
            Plan::Worker(w) => worker::run(w, rpc).await,
        }
    };
    tokio::pin!(work);

    let interrupted = async {
        match ctrl_c.as_mut() {
            Some(c) => c.recv().await,
            None => std::future::pending().await,
        }
    };
    let fatal = tokio::select! {
        () = interrupted => {
            log::info(format_args!("Ctrl+C received; shutting down"));
            return ExitCode::SUCCESS;
        }
        result = &mut work => result,
    };
    match fatal {
        Ok(never) => match never {},
        Err(msg) => {
            log::error(format_args!("{msg}"));
            ExitCode::from(1)
        }
    }
}

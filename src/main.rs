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

use llampipe::cli::{Cli, Command};
use llampipe::{log, p2p, server, worker};

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(e) = cli.validate() {
        e.exit();
    }
    log::set_verbose(cli.command.verbose());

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
    runtime.block_on(run(cli))
}

async fn run(cli: Cli) -> ExitCode {
    let cmd = cli.command;
    log::info(format_args!(
        "llampipe {} ({}-{})",
        llampipe::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    match &cmd {
        Command::Server(a) => log::info(format_args!(
            "role=server bind={} peer={} listen={}",
            a.bind, a.peer, a.listen
        )),
        Command::Worker(a) => log::info(format_args!(
            "role=worker bind={} peer={} target={}",
            a.bind, a.peer, a.target
        )),
    }

    // --bind must be an address of this PC (checked before any attempt).
    let bind = cmd.bind();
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
            format!("invalid value '{bind}' for '--bind <IP:PORT>': {reason}"),
        )
        .exit();
    }

    let work = async move {
        match cmd {
            Command::Server(a) => server::run(a).await,
            Command::Worker(a) => worker::run(a).await,
        }
    };
    tokio::pin!(work);

    let fatal = tokio::select! {
        result = &mut work => result,
        signal = tokio::signal::ctrl_c() => match signal {
            Ok(()) => {
                log::info(format_args!("Ctrl+C received; shutting down"));
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                log::warn(format_args!("Ctrl+C handler unavailable: {e}"));
                (&mut work).await
            }
        },
    };
    match fatal {
        Ok(never) => match never {},
        Err(msg) => {
            log::error(format_args!("{msg}"));
            ExitCode::from(1)
        }
    }
}

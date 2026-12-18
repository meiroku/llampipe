//! `llampipe worker --rpc-server`: start and supervise `ggml-rpc-server`
//! (llampipe 0.2.0, opt-in).
//!
//! * The program is the one given by `--rpc-server=PATH` (a file or a
//!   folder), or `ggml-rpc-server(.exe)` in the folder of llampipe itself.
//!   llama.cpp ships ggml-rpc-server with DLLs (`ggml*.dll`, ...) that must
//!   stay next to it, so the usual setup is to copy `llampipe.exe` into the
//!   llama.cpp folder.
//! * It is started as `ggml-rpc-server -H <target ip> -p <target port>
//!   [RPC_ARGS...]`. `--target` is loopback only, so the RPC server is never
//!   reachable from the network.
//! * If something already accepts connections on the target, llampipe uses
//!   it and starts nothing.
//! * Its output is shown with an `[RPC]` prefix. When it exits it is
//!   restarted after 1 s, doubling up to 30 s while it keeps failing (reset
//!   after 60 s of uptime). Exit codes that mean "this program cannot run on
//!   this PC" (missing DLL, mixed DLL versions, ...) end llampipe with an
//!   explanation instead of restarting forever.
//! * The child is killed when llampipe ends: on Ctrl+C or a fatal error, and
//!   also when llampipe itself is killed (Windows: a job object with
//!   KILL_ON_JOB_CLOSE; Linux: PR_SET_PDEATHSIG).

use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::io;
use std::net::{SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};

use crate::log;

/// Program names looked up in a folder, in order (`rpc-server` is the name
/// used by older llama.cpp releases).
pub const PROGRAM_NAMES: [&str; 2] = ["ggml-rpc-server", "rpc-server"];

/// Restart policy of the supervisor.
#[derive(Debug, Clone, Copy)]
pub struct Restart {
    /// Delay before the first restart.
    pub first: Duration,
    /// Upper bound of the doubling delay.
    pub max: Duration,
    /// Uptime after which the delay goes back to `first`.
    pub stable: Duration,
}

impl Default for Restart {
    fn default() -> Self {
        Restart {
            first: Duration::from_secs(1),
            max: Duration::from_secs(30),
            stable: Duration::from_secs(60),
        }
    }
}

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcServerSpec {
    pub program: PathBuf,
    pub target: SocketAddrV4,
    pub extra_args: Vec<OsString>,
}

impl RpcServerSpec {
    /// Full argument list: `-H <ip> -p <port>` followed by the extra options.
    pub fn args(&self) -> Vec<OsString> {
        let mut v: Vec<OsString> = vec![
            "-H".into(),
            self.target.ip().to_string().into(),
            "-p".into(),
            self.target.port().to_string().into(),
        ];
        v.extend(self.extra_args.iter().cloned());
        v
    }

    /// The command line for display.
    pub fn display(&self) -> String {
        let quote = |s: &OsStr| {
            let s = s.to_string_lossy();
            if s.is_empty() || s.contains(' ') {
                format!("\"{s}\"")
            } else {
                s.into_owned()
            }
        };
        std::iter::once(quote(self.program.as_os_str()))
            .chain(self.args().iter().map(|a| quote(a)))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Folder of the running llampipe executable.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

fn find_in(dir: &Path) -> Option<PathBuf> {
    PROGRAM_NAMES
        .iter()
        .map(|n| dir.join(format!("{n}{}", std::env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())
        .map(|p| absolute(&p))
}

/// Resolves the `--rpc-server` value: "" = next to llampipe (`exe_dir`), a
/// folder = the program inside it, otherwise the program file itself.
pub fn resolve_program(value: &OsStr, exe_dir: Option<&Path>) -> Result<PathBuf, String> {
    let exe = std::env::consts::EXE_SUFFIX;
    if value.is_empty() {
        let dir = exe_dir.ok_or_else(|| {
            "cannot determine the folder of llampipe; give --rpc-server=PATH".to_string()
        })?;
        return find_in(dir).ok_or_else(|| {
            format!(
                "ggml-rpc-server{exe} was not found next to llampipe{exe} (in {}). \
                 Put llampipe{exe} into the llama.cpp folder that contains ggml-rpc-server{exe} \
                 and its DLLs, or give --rpc-server=PATH",
                dir.display()
            )
        });
    }
    let p = Path::new(value);
    if p.is_dir() {
        return find_in(p).ok_or_else(|| {
            format!(
                "the folder {} contains no ggml-rpc-server{exe}",
                p.display()
            )
        });
    }
    if p.is_file() {
        return Ok(absolute(p));
    }
    if !exe.is_empty() {
        let mut with_exe = value.to_os_string();
        with_exe.push(exe);
        let q = Path::new(&with_exe);
        if q.is_file() {
            return Ok(absolute(q));
        }
    }
    Err(format!("{} does not exist", p.display()))
}

/// Whether something already accepts TCP connections on `target`.
pub async fn target_in_use(target: SocketAddrV4) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_secs(1),
            TcpStream::connect(SocketAddr::V4(target))
        )
        .await,
        Ok(Ok(_))
    )
}

/// How a child process ended, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitReport {
    /// e.g. "exit code 1", "exit code 0xC0000135", "signal 9".
    pub what: String,
    /// Explanation of a well-known failure.
    pub hint: Option<&'static str>,
    /// The program cannot run on this PC as installed: do not restart.
    pub fatal: bool,
    /// Ended by Ctrl+C (the console sends it to every process).
    pub ctrl_c: bool,
}

const HINT_DLL_NOT_FOUND: &str = "a DLL needed by ggml-rpc-server was not found (STATUS_DLL_NOT_FOUND). \
     ggml-rpc-server.exe does not run alone: keep it in its llama.cpp folder together with the DLLs \
     of the same release (ggml.dll, ggml-base.dll, ggml-cpu-*.dll, ggml-rpc.dll, ...; CUDA builds also \
     need the cudart/cublas DLLs from the cudart zip) and put llampipe.exe there, or point \
     --rpc-server=PATH at that folder. llama.cpp builds also need the Microsoft Visual C++ \
     Redistributable (VCRUNTIME140.dll, MSVCP140.dll)";

/// Interprets an exit code of ggml-rpc-server.
pub fn describe_code(code: i32) -> ExitReport {
    let u = code as u32;
    let what = if u >= 0x8000_0000 {
        format!("exit code 0x{u:08X}")
    } else {
        format!("exit code {code}")
    };
    let (hint, fatal, ctrl_c) = match u {
        0xC000_0135 => (Some(HINT_DLL_NOT_FOUND), true, false),
        0xC000_0139 => (
            Some(
                "a DLL does not match ggml-rpc-server (STATUS_ENTRYPOINT_NOT_FOUND): \
                 the exe and the DLLs come from different llama.cpp releases; \
                 use the files of one release",
            ),
            true,
            false,
        ),
        0xC000_007B => (
            Some(
                "a DLL is broken or for another architecture (STATUS_INVALID_IMAGE_FORMAT); \
                 extract the llama.cpp release again",
            ),
            true,
            false,
        ),
        0xC000_001D => (
            Some(
                "this ggml-rpc-server build uses CPU instructions this PC lacks \
                 (STATUS_ILLEGAL_INSTRUCTION); use another llama.cpp build",
            ),
            true,
            false,
        ),
        0xC000_0005 => (
            Some("ggml-rpc-server crashed (access violation)"),
            false,
            false,
        ),
        0xFFFF_FFFF if cfg!(windows) => (
            Some("it was terminated by another program (taskkill /F, Stop-Process, ...)"),
            false,
            false,
        ),
        0xC000_013A => (None, false, true),
        127 if cfg!(unix) => (
            Some(
                "a shared library needed by ggml-rpc-server was not found; \
                 keep it together with the libggml*.so files of its release",
            ),
            true,
            false,
        ),
        _ => (None, false, false),
    };
    ExitReport {
        what,
        hint,
        fatal,
        ctrl_c,
    }
}

/// Interprets the exit status of ggml-rpc-server.
pub fn describe(status: ExitStatus) -> ExitReport {
    if let Some(code) = status.code() {
        return describe_code(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return ExitReport {
                what: format!("signal {sig}"),
                hint: None,
                fatal: false,
                ctrl_c: sig == 2,
            };
        }
    }
    ExitReport {
        what: status.to_string(),
        hint: None,
        fatal: false,
        ctrl_c: false,
    }
}

async fn pump<R: AsyncRead + Unpin>(reader: Option<R>) {
    let Some(reader) = reader else { return };
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                while matches!(line.last(), Some(b'\n' | b'\r')) {
                    line.pop();
                }
                if !line.is_empty() {
                    log::child("RPC", &String::from_utf8_lossy(&line));
                }
            }
        }
    }
}

/// Waits for `child` while copying its output to the console.
async fn run_child(child: &mut Child) -> io::Result<ExitStatus> {
    let out = child.stdout.take();
    let err = child.stderr.take();
    let mut pumps = Box::pin(async move {
        tokio::join!(pump(out), pump(err));
    });
    let mut pumps_done = false;
    let status = tokio::select! {
        status = child.wait() => status,
        () = &mut pumps => {
            pumps_done = true;
            child.wait().await
        }
    };
    if !pumps_done {
        // Pick up the last lines; a grandchild may keep the pipes open.
        let _ = tokio::time::timeout(Duration::from_millis(500), &mut pumps).await;
    }
    status
}

fn spawn(spec: &RpcServerSpec) -> io::Result<Child> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(spec.args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = spec.program.parent().filter(|d| !d.as_os_str().is_empty()) {
        cmd.current_dir(dir);
    }
    #[cfg(target_os = "linux")]
    unsafe {
        // SAFETY: only an async-signal-safe system call runs in the child
        // between fork and exec.
        cmd.pre_exec(|| {
            if linux::prctl(linux::PR_SET_PDEATHSIG, linux::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    #[cfg(windows)]
    if let Err(e) = windows::kill_with_llampipe(&child) {
        debug!("could not tie ggml-rpc-server to llampipe's lifetime: {e}");
    }
    Ok(child)
}

#[cfg(target_os = "linux")]
mod linux {
    pub const PR_SET_PDEATHSIG: i32 = 1;
    pub const SIGKILL: std::ffi::c_ulong = 9;
    unsafe extern "C" {
        pub fn prctl(option: i32, ...) -> i32;
    }
}

/// Windows: all children are put into one job object that kills its
/// processes when the last handle to it closes, i.e. when llampipe ends in
/// any way (including TerminateProcess from Task Manager).
#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::io;
    use std::sync::OnceLock;

    type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInformation {
        basic: BasicLimitInformation,
        io_counters: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(job: Handle, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    }

    /// The job handle, as an address (handles are process-wide values).
    fn job() -> io::Result<usize> {
        static JOB: OnceLock<Result<usize, i32>> = OnceLock::new();
        let r = JOB.get_or_init(|| unsafe {
            // SAFETY: plain Win32 calls with valid arguments; the handle is
            // intentionally never closed (it closes when llampipe exits).
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error().raw_os_error().unwrap_or(0));
            }
            let mut info = ExtendedLimitInformation::default();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                (&raw const info).cast(),
                size_of::<ExtendedLimitInformation>() as u32,
            );
            if ok == 0 {
                return Err(io::Error::last_os_error().raw_os_error().unwrap_or(0));
            }
            Ok(job as usize)
        });
        r.map_err(io::Error::from_raw_os_error)
    }

    pub fn kill_with_llampipe(child: &tokio::process::Child) -> io::Result<()> {
        let job = job()? as Handle;
        let process = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("child has already exited"))?;
        // SAFETY: both handles are valid for the duration of the call.
        if unsafe { AssignProcessToJobObject(job, process.cast()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Runs ggml-rpc-server forever with the default restart policy. Returns
/// only when it cannot run at all.
pub async fn supervise(spec: RpcServerSpec) -> Result<Infallible, String> {
    supervise_with(&spec, Restart::default()).await
}

/// [`supervise`] with an explicit restart policy.
pub async fn supervise_with(spec: &RpcServerSpec, policy: Restart) -> Result<Infallible, String> {
    let target = spec.target;
    if target_in_use(target).await {
        warn!(
            "{target} already accepts connections: using the RPC server that is already running \
             there instead of starting {}",
            spec.program.display()
        );
        return std::future::pending().await;
    }
    let mut delay = policy.first;
    loop {
        info!("starting ggml-rpc-server: {}", spec.display());
        let started = Instant::now();
        let mut child = spawn(spec).map_err(|e| {
            format!(
                "cannot start ggml-rpc-server {}: {e}",
                spec.program.display()
            )
        })?;
        if let Some(pid) = child.id() {
            debug!("ggml-rpc-server pid {pid}");
        }
        let status = run_child(&mut child).await;
        let uptime = started.elapsed();
        match status {
            Err(e) => error!("lost track of ggml-rpc-server: {e}"),
            Ok(status) => {
                let r = describe(status);
                if r.ctrl_c {
                    info!("ggml-rpc-server stopped by Ctrl+C");
                } else if r.fatal {
                    return Err(format!(
                        "ggml-rpc-server exited ({}) after {:.1} s: {}",
                        r.what,
                        uptime.as_secs_f64(),
                        r.hint.unwrap_or("it cannot run on this PC")
                    ));
                } else {
                    let hint = match r.hint {
                        Some(h) => format!(": {h}"),
                        None if uptime < Duration::from_secs(5) => {
                            "; see the [RPC] lines above (a used port or a wrong option \
                             makes it exit at once)"
                                .to_string()
                        }
                        None => String::new(),
                    };
                    error!(
                        "ggml-rpc-server exited ({}) after {:.1} s{hint}",
                        r.what,
                        uptime.as_secs_f64()
                    );
                }
            }
        }
        drop(child);
        if uptime >= policy.stable {
            delay = policy.first;
        }
        if target_in_use(target).await {
            warn!("{target} is now served by another program; ggml-rpc-server is not restarted");
            return std::future::pending().await;
        }
        warn!("restarting ggml-rpc-server in {:.1} s", delay.as_secs_f64());
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(policy.max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(extra: &[&str]) -> RpcServerSpec {
        RpcServerSpec {
            program: PathBuf::from("/opt/llama cpp/ggml-rpc-server"),
            target: "127.0.0.1:50052".parse().unwrap(),
            extra_args: extra.iter().map(OsString::from).collect(),
        }
    }

    #[test]
    fn command_line() {
        let s = spec(&["-d", "CUDA0", "-c"]);
        assert_eq!(
            s.args(),
            ["-H", "127.0.0.1", "-p", "50052", "-d", "CUDA0", "-c"]
        );
        assert_eq!(
            s.display(),
            "\"/opt/llama cpp/ggml-rpc-server\" -H 127.0.0.1 -p 50052 -d CUDA0 -c"
        );
    }

    #[test]
    fn windows_exit_codes() {
        let r = describe_code(0xC000_0135_u32 as i32);
        assert_eq!(r.what, "exit code 0xC0000135");
        assert!(r.fatal && r.hint.unwrap().contains("DLL"));
        assert!(describe_code(0xC000_0139_u32 as i32).fatal);
        assert!(describe_code(0xC000_007B_u32 as i32).fatal);
        assert!(describe_code(0xC000_001D_u32 as i32).fatal);
        let r = describe_code(0xC000_013A_u32 as i32);
        assert!(r.ctrl_c && !r.fatal);
        let r = describe_code(-1);
        assert_eq!(r.what, "exit code 0xFFFFFFFF");
        assert_eq!(r.hint.is_some(), cfg!(windows));
        let r = describe_code(1);
        assert_eq!(r.what, "exit code 1");
        assert!(!r.fatal && r.hint.is_none());
    }

    #[test]
    fn resolves_program_locations() {
        let base = std::env::temp_dir().join(format!("llampipe-resolve-{}", std::process::id()));
        let llama = base.join("llama");
        let empty = base.join("empty");
        std::fs::create_dir_all(&llama).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        let exe = std::env::consts::EXE_SUFFIX;
        let prog = llama.join(format!("ggml-rpc-server{exe}"));
        std::fs::write(&prog, b"").unwrap();

        assert_eq!(resolve_program(OsStr::new(""), Some(&llama)).unwrap(), prog);
        assert_eq!(resolve_program(llama.as_os_str(), None).unwrap(), prog);
        assert_eq!(resolve_program(prog.as_os_str(), None).unwrap(), prog);

        let e = resolve_program(OsStr::new(""), Some(&empty)).unwrap_err();
        assert!(e.contains("not found next to llampipe"), "{e}");
        let e = resolve_program(empty.as_os_str(), None).unwrap_err();
        assert!(e.contains("contains no ggml-rpc-server"), "{e}");
        let e = resolve_program(base.join("nope").as_os_str(), None).unwrap_err();
        assert!(e.contains("does not exist"), "{e}");

        // Older releases name it rpc-server.
        std::fs::remove_file(&prog).unwrap();
        let old = llama.join(format!("rpc-server{exe}"));
        std::fs::write(&old, b"").unwrap();
        assert_eq!(resolve_program(llama.as_os_str(), None).unwrap(), old);
        std::fs::remove_dir_all(&base).unwrap();
    }
}

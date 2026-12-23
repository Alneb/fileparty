//! Running ffmpeg / ffprobe / pdftoppm on untrusted files: the thumbnailer's decoders and the
//! indexer's tag reader share this, so both get the same confinement (docs/SECURITY.md).
//!
//! The child never gets a path: the file, already opened beneath the volume (or share) root, is
//! its stdin. ffmpeg tools read it as [`FFMPEG_INPUT`] (`-protocol_whitelist fd -i fd:`), which
//! seeks like a file but allows no other protocol for anything the input opens in turn, so a
//! DASH/HLS/concat manifest disguised as media cannot make the tool open a file elsewhere or a
//! URL (ffmpeg's own default for a file input still allows `file:`). pdftoppm reads `-`
//! (stdin through poppler's own cache; `/dev/stdin` would re-open the file's path through
//! `/proc`, which Landlock refuses).
//!
//! The tool writes its result to stdout: a pipe read with a size cap, or (`run_to`) one file the
//! server opened. Always: rlimits (address space, CPU, file size), `no_new_privs`, every
//! inherited descriptor past stderr closed at exec, killed with the server and after a timeout,
//! an empty environment, the calling thread's nice level. Then the strongest layer that works
//! here, probed once ([`Sandbox::probe`]):
//!
//! 1. bubblewrap (`bwrap`): no network, no other processes, no nested user namespaces, and a
//!    filesystem of `/usr` (+ the loader) only, with a private `/tmp`.
//! 2. Landlock (kernel ≥ 5.13; inside containers too, where bwrap usually cannot create
//!    namespaces): reads only beneath `/usr` (+ the loader), no file created, written, renamed,
//!    removed or truncated anywhere, no TCP, no connecting to named unix sockets (ABI 9), no
//!    signals to or ptrace of processes outside the sandbox, no abstract unix sockets (ABI 6).
//!    Each part needs its ABI; an older kernel enforces the parts it knows ([`Sandbox::name`]
//!    says which ABI). Not covered: UDP, and the kernel's syscall surface.
//! 3. rlimits only: the tool runs with the server user's rights (docs/SECURITY.md).
//!
//! Under every layer, a seccomp filter ([`seccomp`]) denies the kernel surface privilege
//! exploits go through (io_uring, bpf, userfaultfd, perf, keyrings, namespaces, mount, ptrace,
//! modules) and every socket.

mod seccomp;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use wait_timeout::ChildExt;

/// How an ffmpeg tool (ffmpeg, ffprobe) must name its input: the stdin descriptor through the
/// `fd` protocol, with `fd` the only protocol allowed. Spliced in where `-i <file>` would go.
pub const FFMPEG_INPUT: [&str; 4] = ["-protocol_whitelist", "fd", "-i", "fd:"];

/// Why a tool run produced nothing.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The program could not be started at all.
    #[error("{0}")]
    Spawn(String),
    /// It exited non-zero: the file is damaged or not what its name says.
    #[error("{0}")]
    Failed(String),
    #[error("timed out")]
    Timeout,
    #[error("tool output too large")]
    TooLarge,
}

/// Address space of a tool: ffmpeg decoding 4K HEVC stays well under this.
const MAX_AS: u64 = 3 << 30;

#[derive(Debug, Clone)]
pub enum Sandbox {
    /// bubblewrap at this path works here.
    Bwrap(PathBuf),
    /// No bubblewrap, but the kernel has Landlock: this ruleset is applied in each child.
    Landlock(Arc<Landlock>),
    /// Only the rlimits and the stdin-only input.
    Rlimits,
}

/// A Landlock ruleset built once (it is reusable: each child joins its own copy of the domain)
/// and the kernel's ABI version, for the log line.
#[derive(Debug)]
pub struct Landlock {
    fd: OwnedFd,
    abi: i32,
}

/// What a tool may read (and execute): the program, its libraries and the loader's cache, the
/// harmless devices, and the CPU list glibc counts threads from. The same set bubblewrap binds.
const LANDLOCK_READ: [&str; 12] = [
    "/usr",
    "/lib",
    "/lib64",
    "/bin",
    "/sbin",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/dev/null",
    "/dev/zero",
    "/dev/urandom",
    "/sys/devices/system/cpu",
];

impl Landlock {
    /// The ruleset, or `None` when the kernel has no Landlock (not built in, or not enabled).
    pub fn new() -> Option<Landlock> {
        use landlock::{
            ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, Scope,
            path_beneath_rules,
        };
        let abi = kernel_landlock_abi()?;
        // The newest ABI this crate knows, best effort: the kernel enforces what it supports.
        // Handled + no rule = denied: every write, TCP bind/connect, and the two scopes.
        let want = ABI::V9;
        let created = Ruleset::default()
            .handle_access(AccessFs::from_all(want))
            .ok()?
            .handle_access(AccessNet::from_all(want))
            .ok()?
            .scope(Scope::from_all(want))
            .ok()?
            .create()
            .ok()?
            .add_rules(path_beneath_rules(LANDLOCK_READ, AccessFs::from_read(want)))
            .ok()?
            // `> /dev/null` (a shell's, or a tool discarding a stream) opens it to write and
            // truncate; writing there reaches nothing
            .add_rules(path_beneath_rules(
                ["/dev/null"],
                AccessFs::ReadFile | AccessFs::WriteFile | AccessFs::Truncate,
            ))
            .ok()?;
        let fd: Option<OwnedFd> = created.into();
        Some(Landlock { fd: fd?, abi })
    }
}

/// The running kernel's Landlock ABI version (≥ 1), or `None` without Landlock.
fn kernel_landlock_abi() -> Option<i32> {
    const LANDLOCK_CREATE_RULESET_VERSION: libc::c_uint = 1;
    // SAFETY: the documented version query: no ruleset pointer, size 0, no memory touched.
    #[allow(unsafe_code)]
    let v = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u8>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    (v >= 1).then_some(v as i32)
}

/// A program that downloads (aria2c, curl): it needs the network and a folder to write in, so
/// none of the [`Sandbox`] layers above fits. It starts in `dir` (an open folder: no path is
/// looked up again) with an empty environment, no core dumps, at most `fsize` bytes per file,
/// `no_new_privs`, none of the server's descriptors, and dies with the thread that started it:
/// start it from the runtime, not from a short-lived thread. With Landlock it can also read only
/// programs, libraries and certificates, write only beneath `dir`, and connect (TCP) only to
/// `port`, the server's own guarding proxy.
pub fn net_command(
    prog: &Path,
    dir: &impl std::os::fd::AsFd,
    port: u16,
    fsize: Option<u64>,
) -> std::io::Result<Command> {
    let dir = dir.as_fd().try_clone_to_owned()?;
    let landlock = net_landlock(&dir, port);
    let mut cmd = Command::new(prog);
    cmd.env_clear();
    limits::apply_net(&mut cmd, dir, landlock, fsize);
    Ok(cmd)
}

/// The ruleset of [`net_command`]; `None` without Landlock in the kernel.
fn net_landlock(dir: &OwnedFd, port: u16) -> Option<OwnedFd> {
    use landlock::{
        ABI, Access, AccessFs, AccessNet, NetPort, PathBeneath, Ruleset, RulesetAttr,
        RulesetCreatedAttr, Scope, path_beneath_rules,
    };
    kernel_landlock_abi()?;
    let want = ABI::V9;
    let certs = [
        "/etc/ssl",
        "/etc/pki",
        "/etc/ca-certificates",
        "/etc/crypto-policies",
        "/etc/gnutls",
        // Nix: programs, their libraries and the certificates all live here
        "/nix/store",
    ];
    let created = Ruleset::default()
        .handle_access(AccessFs::from_all(want))
        .ok()?
        .handle_access(AccessNet::from_all(want))
        .ok()?
        .scope(Scope::from_all(want))
        .ok()?
        .create()
        .ok()?
        .add_rules(path_beneath_rules(LANDLOCK_READ, AccessFs::from_read(want)))
        .ok()?
        .add_rules(path_beneath_rules(certs, AccessFs::from_read(want)))
        .ok()?
        .add_rules(path_beneath_rules(
            ["/dev/null"],
            AccessFs::ReadFile | AccessFs::WriteFile | AccessFs::Truncate,
        ))
        .ok()?
        .add_rule(PathBeneath::new(dir, AccessFs::from_all(want)))
        .ok()?
        .add_rule(NetPort::new(port, AccessNet::ConnectTcp))
        .ok()?;
    created.into()
}

/// External programs found on `PATH` at startup.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub pdftoppm: Option<PathBuf>,
}

impl Tools {
    pub fn discover() -> Tools {
        Tools {
            ffmpeg: which("ffmpeg"),
            ffprobe: which("ffprobe"),
            pdftoppm: which("pdftoppm"),
        }
    }
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .and_then(|p| p.canonicalize().ok())
}

impl Sandbox {
    /// The strongest confinement that can run `probe` (a found tool) here: bubblewrap, else
    /// Landlock, else rlimits only.
    pub fn probe(probe: Option<&Path>) -> Sandbox {
        let Some(prog) = probe else {
            return Sandbox::Rlimits;
        };
        let bwrap = which("bwrap").map(Sandbox::Bwrap);
        let landlock = || Landlock::new().map(|l| Sandbox::Landlock(Arc::new(l)));
        bwrap
            .filter(|sb| sb.runs(prog))
            .or_else(|| landlock().filter(|sb| sb.runs(prog)))
            .unwrap_or(Sandbox::Rlimits)
    }

    /// Landlock if the kernel has it (for tests and callers that want this layer explicitly).
    pub fn landlock() -> Option<Sandbox> {
        Landlock::new().map(|l| Sandbox::Landlock(Arc::new(l)))
    }

    /// Whether `prog -version` succeeds inside this sandbox.
    fn runs(&self, prog: &Path) -> bool {
        self.command(prog, 0)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    pub fn name(&self) -> String {
        let sc = if seccomp::supported() {
            "seccomp"
        } else {
            "no seccomp in this kernel"
        };
        match self {
            Sandbox::Bwrap(_) => format!("bubblewrap + {sc} + rlimits"),
            Sandbox::Landlock(l) => {
                format!(
                    "Landlock ABI {} + {sc} + rlimits (bubblewrap unavailable)",
                    l.abi
                )
            }
            Sandbox::Rlimits => format!("{sc} + rlimits (bubblewrap and Landlock unavailable)"),
        }
    }

    /// `fsize`: the largest file the tool may write (0 = none: output only through a pipe).
    fn command(&self, prog: &Path, fsize: u64) -> Command {
        let mut cmd = match self {
            Sandbox::Bwrap(bwrap) => {
                let mut c = Command::new(bwrap);
                c.args([
                    "--unshare-all",
                    // a user namespace, explicitly, so that the tool cannot make another one
                    // inside it (nested namespaces open kernel paths exploits like)
                    "--unshare-user",
                    "--disable-userns",
                    "--die-with-parent",
                    "--new-session",
                    "--cap-drop",
                    "ALL",
                ]);
                // The program and its libraries; merged-/usr systems link the rest there.
                for d in ["/usr", "/lib", "/lib64", "/bin", "/sbin"] {
                    match std::fs::read_link(d) {
                        Ok(target) => {
                            c.arg("--symlink").arg(target).arg(d);
                        }
                        Err(_) if Path::new(d).is_dir() => {
                            c.args(["--ro-bind", d, d]);
                        }
                        Err(_) => {}
                    }
                }
                for f in ["/etc/ld.so.cache", "/etc/ld.so.conf"] {
                    if Path::new(f).exists() {
                        c.args(["--ro-bind", f, f]);
                    }
                }
                c.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
                // the seccomp filter, applied by bwrap to the tool once the sandbox is built
                // (limits::apply puts it at this descriptor)
                if seccomp::supported() {
                    c.args(["--seccomp", &seccomp::BWRAP_FD.to_string()]);
                }
                c.arg("--");
                c.arg(prog);
                c
            }
            Sandbox::Landlock(_) | Sandbox::Rlimits => Command::new(prog),
        };
        cmd.env_clear();
        let landlock = match self {
            Sandbox::Landlock(l) => Some(l.clone()),
            Sandbox::Bwrap(_) | Sandbox::Rlimits => None,
        };
        let filter = match self {
            _ if !seccomp::supported() => limits::Filter::None,
            Sandbox::Bwrap(_) => limits::Filter::ViaBwrap,
            Sandbox::Landlock(_) | Sandbox::Rlimits => limits::Filter::Direct,
        };
        limits::apply(&mut cmd, fsize, landlock, filter);
        cmd
    }

    /// Run `prog args…` with `input` as stdin; its stdout (at most `max_out` bytes), or an
    /// error. A non-zero exit is [`RunError::Failed`]. The tool may write no file at all.
    pub fn run(
        &self,
        prog: &Path,
        args: &[&str],
        input: File,
        timeout: Duration,
        max_out: u64,
    ) -> Result<Vec<u8>, RunError> {
        let mut cmd = self.command(prog, 0);
        cmd.args(args).stdout(Stdio::piped());
        exec(prog, cmd, input, timeout, |child| {
            let mut out = child.stdout.take().expect("piped");
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = (&mut out).take(max_out + 1).read_to_end(&mut buf);
                buf
            })
        })
        .and_then(|out| {
            if out.len() as u64 > max_out {
                Err(RunError::TooLarge)
            } else {
                Ok(out)
            }
        })
    }

    /// Like [`Sandbox::run`], but the tool's stdout is `output`, a regular file the caller
    /// opened (for muxers that seek back to fill in a header: WebM cues, an MP3's Xing frame,
    /// FLAC's sample count); returns the bytes written. ffmpeg names it `-fd 1 fd:`.
    ///
    /// The file-size limit is `max_out` instead of 0 here, enforced by the kernel (a write
    /// past it fails and the run is [`RunError::TooLarge`]). Under bubblewrap the only other
    /// writable place is the sandbox's own `/tmp`, under Landlock there is none; with rlimits
    /// only, the tool could write files the server user can (docs/SECURITY.md).
    pub fn run_to(
        &self,
        prog: &Path,
        args: &[&str],
        input: File,
        output: &File,
        timeout: Duration,
        max_out: u64,
    ) -> Result<u64, RunError> {
        output
            .set_len(0)
            .map_err(|e| RunError::Spawn(format!("output: {e}")))?;
        let out = output
            .try_clone()
            .map_err(|e| RunError::Spawn(format!("output: {e}")))?;
        let mut cmd = self.command(prog, max_out.max(1));
        cmd.args(args).stdout(Stdio::from(out));
        let res = exec(prog, cmd, input, timeout, |_| std::thread::spawn(|| ()));
        let len = output.metadata().map(|m| m.len()).unwrap_or(0);
        match res {
            Ok(()) => Ok(len),
            // SIGXFSZ, or the tool reporting EFBIG: it hit the cap
            Err(RunError::Failed(_)) if len >= max_out => Err(RunError::TooLarge),
            Err(e) => Err(e),
        }
    }
}

/// SIGKILL the tool's whole process group (`exec` made it the group leader).
///
/// Only while the leader is **not yet reaped**: its pid is the group id, and once reaped that
/// number can be handed to a new process that starts its own group, which this would then
/// kill. Callers wait with [`wait_unreaped`] and reap afterwards.
fn kill_group(child: &std::process::Child) {
    let pid = rustix::process::Pid::from_child(child);
    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
}

/// Wait until the tool exits or `timeout` passes, **without reaping it** (a pidfd becomes
/// readable at exit; the zombie stays): `Some(true)` when it exited, `Some(false)` on timeout.
/// `None` when pidfds are unavailable (Linux before 5.3, or a seccomp filter refusing it).
fn wait_unreaped(child: &std::process::Child, timeout: Duration) -> Option<bool> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let pid = rustix::process::Pid::from_child(child);
    let fd = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).ok()?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let ts = Timespec {
            tv_sec: left.as_secs().try_into().unwrap_or(i64::MAX),
            tv_nsec: left.subsec_nanos().into(),
        };
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => return Some(false),
            Ok(_) => return Some(true),
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return None,
        }
    }
}

/// Spawn `cmd` (stdout already set up; `drain` starts its reader) with `input` as stdin, wait
/// at most `timeout`, and turn the exit into a result.
fn exec<T: Send + 'static>(
    prog: &Path,
    mut cmd: Command,
    input: File,
    timeout: Duration,
    drain: impl FnOnce(&mut std::process::Child) -> std::thread::JoinHandle<T>,
) -> Result<T, RunError> {
    // `fd:` reads the descriptor itself, whose offset is shared with every clone of it (an
    // earlier run on a `try_clone` leaves it wherever that tool stopped), and ffmpeg takes
    // the offset it finds as position 0: rewind, so every run sees the whole file.
    // A pipe cannot seek and is read as a stream anyway.
    let _ = (&input).seek(SeekFrom::Start(0));
    // Its own process group: a helper the tool forks (a decoder child, a shell) is then
    // killed with it. Otherwise such a helper inherits stdout, keeps the pipe open, and
    // `reader.join()` below waits forever.
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
    let mut child = cmd
        .stdin(Stdio::from(input))
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| RunError::Spawn(format!("{}: {e}", prog.display())))?;
    let mut err = child.stderr.take().expect("piped");
    // Drain both pipes on helper threads so a chatty child never blocks on a full pipe.
    let reader = drain(&mut child);
    let ereader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = (&mut err).take(8 << 10).read_to_string(&mut buf);
        buf
    });
    let status = match wait_unreaped(&child, timeout) {
        // Alive or a zombie: the group id is still the tool's own. Kill the group either way:
        // after a timeout to stop it, after an exit because anything it forked and left
        // behind would keep the pipes open. Only then reap.
        Some(exited) => {
            kill_group(&child);
            let reaped = child.wait();
            match (exited, reaped) {
                (true, Ok(s)) => s,
                (exited, reaped) => {
                    let _ = reader.join();
                    let _ = ereader.join();
                    return Err(match (exited, reaped) {
                        (true, Err(e)) => RunError::Failed(format!("wait: {e}")),
                        _ => RunError::Timeout,
                    });
                }
            }
        }
        // No pidfd: `wait_timeout` reaps on exit, so the group may only be killed on timeout
        // (before the reap). A helper left behind after a normal exit is not cleaned up here.
        None => match child.wait_timeout(timeout) {
            Ok(Some(s)) => s,
            Ok(None) | Err(_) => {
                kill_group(&child);
                let _ = child.wait();
                let _ = reader.join();
                let _ = ereader.join();
                return Err(RunError::Timeout);
            }
        },
    };
    let out = reader
        .join()
        .map_err(|_| RunError::Failed("output reader panicked".into()))?;
    let stderr = ereader.join().unwrap_or_default();
    if !status.success() {
        let last = stderr.lines().rev().find(|l| !l.trim().is_empty());
        return Err(RunError::Failed(format!(
            "{} exited with {status}: {}",
            prog.file_name().unwrap_or_default().to_string_lossy(),
            last.unwrap_or("no message")
        )));
    }
    Ok(out)
}

/// The one place this workspace runs code between fork and exec.
#[allow(unsafe_code)]
mod limits {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::sync::Arc;

    use rustix::process::{Resource, Rlimit, setrlimit};

    use super::{AsRawFd, Landlock, OwnedFd, seccomp};

    /// See [`super::net_command`].
    pub(super) fn apply_net(
        cmd: &mut Command,
        dir: OwnedFd,
        landlock: Option<OwnedFd>,
        fsize: Option<u64>,
    ) {
        // SAFETY: as in `apply` below: only raw syscalls between fork and exec, on descriptors
        // the closure owns.
        unsafe {
            cmd.pre_exec(move || {
                rustix::process::fchdir(&dir)?;
                let lim = |n: u64| Rlimit {
                    current: Some(n),
                    maximum: Some(n),
                };
                setrlimit(Resource::Core, lim(0))?;
                if let Some(n) = fsize {
                    setrlimit(Resource::Fsize, lim(n))?;
                }
                rustix::thread::set_no_new_privs(true)?;
                rustix::process::set_parent_process_death_signal(Some(
                    rustix::process::Signal::KILL,
                ))?;
                const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
                if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if let Some(l) = &landlock
                    && libc::syscall(libc::SYS_landlock_restrict_self, l.as_raw_fd(), 0u32) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    /// Where the seccomp filter goes: on the tool itself, or to bubblewrap, which needs mount
    /// and namespaces to build the sandbox and applies the filter to the tool afterwards.
    pub(super) enum Filter {
        Direct,
        ViaBwrap,
        /// a kernel without seccomp
        None,
    }

    pub(super) fn apply(
        cmd: &mut Command,
        fsize: u64,
        landlock: Option<Arc<Landlock>>,
        filter: Filter,
    ) {
        // built before the fork: the child only installs it
        let prog = seccomp::program();
        // SAFETY: the closure runs in the forked child before exec. It only makes raw
        // syscalls (setrlimit, prctl, close_range, landlock_restrict_self, memfd/write/dup2
        // for bwrap's filter): no allocation, no
        // locks, so it is async-signal-safe as `pre_exec` requires. The ruleset descriptor
        // stays open because the closure owns an `Arc` of it until the Command is dropped.
        unsafe {
            cmd.pre_exec(move || {
                // bwrap's copy of the filter is written first: the file-size limit below would
                // stop the write
                let bwrap_fd = match filter {
                    Filter::ViaBwrap => Some(seccomp::bwrap_memfd(prog)?),
                    Filter::Direct | Filter::None => None,
                };
                let lim = |cur: u64| Rlimit {
                    current: Some(cur),
                    maximum: Some(cur),
                };
                setrlimit(Resource::As, lim(super::MAX_AS))?;
                // CPU seconds; the wall-clock timeout usually ends it first.
                setrlimit(Resource::Cpu, lim(180))?;
                // No file writes (0: output goes to the stdout pipe), or none past the cap of
                // the one output file the caller handed over (`run_to`).
                setrlimit(Resource::Fsize, lim(fsize))?;
                setrlimit(Resource::Core, lim(0))?;
                setrlimit(Resource::Nofile, lim(256))?;
                rustix::thread::set_no_new_privs(true)?;
                rustix::process::set_parent_process_death_signal(Some(
                    rustix::process::Signal::KILL,
                ))?;
                // Any descriptor of the server past stdin/stdout/stderr that lacks O_CLOEXEC
                // (a library's socket or database) closes at exec. Marked rather than closed:
                // std's own exec-error pipe must survive until exec.
                const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
                if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if let Some(l) = &landlock {
                    // needs no_new_privs (set above); joins this child and its exec'd program
                    if libc::syscall(libc::SYS_landlock_restrict_self, l.fd.as_raw_fd(), 0u32) != 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                // last: from here on only the exec itself is left to do
                match (bwrap_fd, &filter) {
                    (Some(fd), _) => seccomp::bwrap_place(fd)?,
                    (None, Filter::Direct) => seccomp::install(prog)?,
                    (None, _) => {}
                }
                Ok(())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> (Sandbox, PathBuf) {
        let head = which("head").expect("coreutils head");
        (Sandbox::probe(Some(&head)), head)
    }

    #[test]
    fn run_to_writes_the_handed_file_only_up_to_the_cap() {
        let (sb, head) = sandbox();
        let out = tempfile::tempfile().unwrap();
        let zero = || File::open("/dev/zero").unwrap();
        let t = Duration::from_secs(10);
        // within the cap: all of it, in the caller's file
        let n = sb
            .run_to(&head, &["-c", "5000"], zero(), &out, t, 10_000)
            .unwrap();
        assert_eq!((n, out.metadata().unwrap().len()), (5000, 5000));
        // past it: the kernel stops the write, the run is "too large" (and the file truncated
        // first, not appended to)
        let e = sb.run_to(&head, &["-c", "50000"], zero(), &out, t, 10_000);
        assert!(matches!(e, Err(RunError::TooLarge)), "{e:?}");
        assert_eq!(out.metadata().unwrap().len(), 10_000);
    }

    /// A tool that leaves a forked helper behind (holding stdout) must not hang the run: the
    /// group kill after its exit ends the helper, so the reader sees EOF. And a run that times
    /// out returns promptly with its whole group gone.
    #[test]
    fn helpers_left_behind_are_killed_with_the_group() {
        let sb = Sandbox::Rlimits;
        let sh = which("sh").expect("sh");
        let t0 = std::time::Instant::now();
        let out = sb
            .run(
                &sh,
                &["-c", "sleep 30 & echo hi"],
                File::open("/dev/null").unwrap(),
                Duration::from_secs(20),
                1024,
            )
            .unwrap();
        assert_eq!(out, b"hi\n");
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());

        let t0 = std::time::Instant::now();
        let e = sb.run(
            &sh,
            &["-c", "sleep 30 & sleep 30"],
            File::open("/dev/null").unwrap(),
            Duration::from_millis(300),
            1024,
        );
        assert!(matches!(e, Err(RunError::Timeout)), "{e:?}");
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    }

    #[test]
    fn run_still_allows_no_file_writes() {
        // rlimits only: under bubblewrap the path would not even be visible, and the check
        // could not fail
        let sb = Sandbox::Rlimits;
        let sh = which("sh").expect("sh");
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("x");
        let script = format!("echo hi > {}; echo done", target.display());
        let out = sb.run(
            &sh,
            &["-c", &script],
            File::open("/dev/null").unwrap(),
            Duration::from_secs(10),
            1024,
        );
        // the shell creates the file (opening is allowed) but cannot write a byte into it
        assert_eq!(
            std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0),
            0,
            "{out:?}"
        );
        let n = sb.run_to(
            &sh,
            &["-c", &script],
            File::open("/dev/null").unwrap(),
            &tempfile::tempfile().unwrap(),
            Duration::from_secs(10),
            1024,
        );
        assert!(n.is_ok(), "{n:?}");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap_or_default(),
            "hi\n",
            "the documented cost of run_to without bubblewrap: other files are writable too"
        );
    }

    /// Run `sh -c script` under `sb`, both ways (pipe and handed file); the pipe's output.
    fn sh(sb: &Sandbox, script: &str) -> (String, Result<u64, RunError>) {
        let sh = which("sh").expect("sh");
        let null = || File::open("/dev/null").unwrap();
        let t = Duration::from_secs(10);
        let out = sb.run(&sh, &["-c", script], null(), t, 1 << 16);
        let out = match out {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => format!("{e}"),
        };
        let to = sb.run_to(
            &sh,
            &["-c", script],
            null(),
            &tempfile::tempfile().unwrap(),
            t,
            1024,
        );
        (out, to)
    }

    #[test]
    fn landlock_confines_files_signals_and_tcp() {
        let Some(sb) = Sandbox::landlock() else {
            eprintln!("no Landlock in this kernel: skipped");
            return;
        };
        let d = tempfile::tempdir().unwrap();
        let secret = d.path().join("secret");
        std::fs::write(&secret, "s3cret").unwrap();
        let target = d.path().join("x");
        // the control: the same script without Landlock does every one of these things
        let script = format!(
            "echo hi > {t}; cat {s}; rm -f {s}; kill -0 $PPID && echo signalled; \
             (echo > /dev/tcp/127.0.0.1/1) 2>/dev/null; ls /usr/bin/sh >/dev/null && echo usr-ok",
            t = target.display(),
            s = secret.display()
        );
        // (without the write and the removal: the file-size limit of `run` kills the shell
        // on the write, and the secret must survive for the real runs)
        let control = format!("cat {}; kill -0 $PPID && echo signalled", secret.display());
        let (plain, _) = sh(&Sandbox::Rlimits, &control);
        assert!(
            plain.contains("s3cret") && plain.contains("signalled"),
            "control: {plain}"
        );
        let _ = std::fs::remove_file(&target);

        for _ in 0..2 {
            let (out, to) = sh(&sb, &script);
            assert!(
                out.contains("usr-ok"),
                "the program still runs and reads /usr: {out}"
            );
            assert!(!out.contains("s3cret"), "read outside /usr: {out}");
            assert!(!out.contains("signalled"), "signalled the server: {out}");
            assert!(to.is_ok(), "{to:?}");
            assert!(!target.exists(), "created a file");
            assert_eq!(
                std::fs::read_to_string(&secret).unwrap(),
                "s3cret",
                "removed a file"
            );
        }
        // TCP: a listener the tool must not reach
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let port = l.local_addr().unwrap().port();
        if let Some(bash) = which("bash") {
            let r = sb.run(
                &bash,
                &["-c", &format!("echo x > /dev/tcp/127.0.0.1/{port}")],
                File::open("/dev/null").unwrap(),
                Duration::from_secs(10),
                1024,
            );
            assert!(r.is_err(), "connected: {r:?}");
            assert!(l.accept().is_err(), "the listener saw a connection");
        }
    }

    #[test]
    fn ffmpeg_works_under_landlock() {
        let (Some(sb), Some(ffmpeg)) = (Sandbox::landlock(), which("ffmpeg")) else {
            eprintln!("no Landlock or no ffmpeg: skipped");
            return;
        };
        // a real input file, decoded through stdin like the thumbnailer does
        let d = tempfile::tempdir().unwrap();
        let wav = d.path().join("in.wav");
        let ok = Command::new(&ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "sine=d=1", "-y"])
            .arg(&wav)
            .status()
            .unwrap();
        assert!(ok.success());
        let t = Duration::from_secs(30);
        let mut args = vec!["-v", "error"];
        args.extend(FFMPEG_INPUT);
        args.extend(["-c:a", "libopus", "-f", "webm", "-fd", "1", "fd:"]);
        let out = tempfile::tempfile().unwrap();
        let n = sb.run_to(&ffmpeg, &args, File::open(&wav).unwrap(), &out, t, 1 << 24);
        assert!(n.as_ref().is_ok_and(|&n| n > 1000), "{n:?}");
        let mut args = vec!["-v", "error"];
        args.extend(FFMPEG_INPUT);
        args.extend([
            "-filter_complex",
            "showwavespic",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "png",
            "-",
        ]);
        let png = sb
            .run(&ffmpeg, &args, File::open(&wav).unwrap(), t, 1 << 24)
            .unwrap();
        assert!(png.starts_with(b"\x89PNG"), "{} bytes", png.len());
    }

    /// Every layer that works here: rlimits only, Landlock, bubblewrap. (Not through
    /// `Sandbox::probe`, whose `prog -version` check python3 fails: bubblewrap would be left
    /// out silently.)
    fn layers() -> Vec<Sandbox> {
        let mut v = vec![Sandbox::Rlimits];
        v.extend(Sandbox::landlock());
        let t = Duration::from_secs(10);
        if let (Some(bw), Some(tr)) = (which("bwrap"), which("true")) {
            let sb = Sandbox::Bwrap(bw);
            if sb
                .run(&tr, &[], File::open("/dev/null").unwrap(), t, 16)
                .is_ok()
            {
                v.push(sb);
            }
        }
        // said, so a layer that did not run here is visible in the test output
        eprintln!(
            "layers: {:?}",
            v.iter().map(Sandbox::name).collect::<Vec<_>>()
        );
        v
    }

    #[test]
    fn the_server_probe_picks_bubblewrap_when_it_works() {
        // a filter handed to bwrap through a memfd written after the file-size limit (0) killed
        // every bwrap run with SIGXFSZ; the probe then fell back to Landlock without a word
        let Some(ffmpeg) = which("ffmpeg") else {
            return;
        };
        if !layers().iter().any(|l| matches!(l, Sandbox::Bwrap(_))) {
            eprintln!("no working bubblewrap: skipped");
            return;
        }
        let sb = Sandbox::probe(Some(&ffmpeg));
        assert!(matches!(sb, Sandbox::Bwrap(_)), "{}", sb.name());
    }

    #[test]
    fn seccomp_denies_namespaces_and_sockets_under_every_layer() {
        let (Some(unshare), Some(py)) = (which("unshare"), which("python3")) else {
            eprintln!("no unshare or python3: skipped");
            return;
        };
        let udp = "import socket; socket.socket(socket.AF_INET, socket.SOCK_DGRAM); print('made')";
        let pair = "import socket; socket.socketpair(); print('made')";
        // the controls: outside the sandbox both work on this machine, so a refusal inside is
        // the filter's (if user namespaces are off here, that half proves nothing: skipped)
        let userns_here = Command::new(&unshare)
            .args(["-U", "true"])
            .status()
            .is_ok_and(|s| s.success());
        for code in [udp, pair] {
            let o = Command::new(&py).args(["-c", code]).output().unwrap();
            assert_eq!(
                String::from_utf8_lossy(&o.stdout).trim(),
                "made",
                "control: {code}"
            );
        }
        let t = Duration::from_secs(20);
        let null = || File::open("/dev/null").unwrap();
        for sb in layers() {
            let name = sb.name();
            // the sandbox runs programs at all
            let ok = sb.run(&py, &["-c", "print('ok')"], null(), t, 64);
            assert_eq!(ok.as_deref().ok(), Some(&b"ok\n"[..]), "{name}: {ok:?}");
            for code in [udp, pair] {
                let r = sb.run(&py, &["-c", code], null(), t, 64);
                assert!(
                    matches!(r, Err(RunError::Failed(_))),
                    "{name}: a socket was made: {r:?}"
                );
            }
            if userns_here {
                let r = sb.run(&unshare, &["-U", "true"], null(), t, 64);
                assert!(
                    matches!(r, Err(RunError::Failed(_))),
                    "{name}: made a user namespace: {r:?}"
                );
            }
            // threads still work (clone without namespace flags passes the filter)
            let th = "import threading; t = threading.Thread(target=lambda: None); t.start(); t.join(); print('ok')";
            let r = sb.run(&py, &["-c", th], null(), t, 64);
            assert_eq!(
                r.as_deref().ok(),
                Some(&b"ok\n"[..]),
                "{name}: threads: {r:?}"
            );
        }
    }

    #[test]
    fn ffmpeg_decodes_under_every_layer_with_the_filter() {
        let Some(ffmpeg) = which("ffmpeg") else {
            eprintln!("no ffmpeg: skipped");
            return;
        };
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("in.mp4");
        let ok = Command::new(&ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=s=320x240:d=1",
                "-pix_fmt",
                "yuv420p",
                "-y",
            ])
            .arg(&src)
            .status()
            .unwrap();
        assert!(ok.success());
        let mut args = vec!["-v", "error", "-threads", "4"];
        args.extend(FFMPEG_INPUT);
        args.extend(["-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"]);
        for sb in layers() {
            let png = sb.run(
                &ffmpeg,
                &args,
                File::open(&src).unwrap(),
                Duration::from_secs(30),
                1 << 22,
            );
            let png = png.unwrap_or_else(|e| panic!("{}: {e}", sb.name()));
            assert!(
                png.starts_with(b"\x89PNG"),
                "{}: {} bytes",
                sb.name(),
                png.len()
            );
        }
    }

    #[test]
    fn bubblewrap_forbids_nested_user_namespaces() {
        let (Some(unshare), Some(sh)) = (which("unshare"), which("sh")) else {
            return;
        };
        let sb = Sandbox::probe(Some(&sh));
        if !matches!(sb, Sandbox::Bwrap(_)) {
            eprintln!("no working bubblewrap: skipped");
            return;
        }
        let t = Duration::from_secs(10);
        let null = || File::open("/dev/null").unwrap();
        // the control: the sandbox runs programs at all
        assert!(sb.run(&sh, &["-c", "true"], null(), t, 64).is_ok());
        let r = sb.run(&unshare, &["-U", "true"], null(), t, 64);
        assert!(
            matches!(r, Err(RunError::Failed(_))),
            "made a user namespace: {r:?}"
        );
    }
}

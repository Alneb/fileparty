//! A seccomp filter for the tools: the kernel surface a decoder 0day could reach next.
//!
//! bubblewrap and Landlock keep a compromised ffmpeg away from files, the network and other
//! processes, but not from the kernel itself: an exploit chained with a kernel bug escapes
//! every layer (docs/SECURITY.md §49). This filter shrinks that surface. It is a **deny-list**
//! of the syscalls that kernel privilege exploits typically go through and that a decoder never
//! needs, not an allow-list: ffmpeg's real syscall set changes with its build, its libraries
//! (VA-API, OpenCL, fontconfig) and glibc, and an allow-list that misses one would break
//! thumbnails in ways only a user would notice. Denied (with EPERM, so a tool that probes one
//! gets a clean error instead of dying):
//!
//! - io_uring (`io_uring_setup/enter/register`), eBPF (`bpf`), `userfaultfd`,
//!   `perf_event_open`, the keyrings (`keyctl`, `add_key`, `request_key`): the usual LPE paths;
//! - namespaces (`unshare`, `setns`, and `clone` with any `CLONE_NEW*` flag; `clone3`, whose
//!   flags a filter cannot read, answers ENOSYS so glibc falls back to `clone`);
//! - mounting (`mount`, `umount2`, `pivot_root`, `chroot`, the new mount API), `ptrace`,
//!   `process_vm_readv/writev`, `pidfd_getfd`, kernel modules and kexec, file handles
//!   (`open_by_handle_at`, `name_to_handle_at`), `swapon/off`, `reboot`, `acct`, `quotactl`,
//!   `fanotify_init`, `syslog`;
//! - on x86-64: `modify_ldt`, `iopl`, `ioperm`, `uselib`, and every x32-ABI syscall;
//! - **every socket** (`socket`, `socketpair`): a decoder reads its stdin and writes its stdout.
//!   This also closes the one network gap Landlock leaves (UDP).
//!
//! A syscall from another architecture than the server's (the 32-bit ABI) kills the process.
//!
//! The program is classic BPF over `struct seccomp_data`, built once ([`program`]) before any
//! fork; a child installs it with `prctl` after `no_new_privs` ([`install`]). Under bubblewrap
//! the filter goes to bwrap instead (`--seccomp FD`, [`bwrap_memfd`]), which applies it to the
//! tool after building the sandbox (bwrap itself needs mount and namespaces to do that).

use std::sync::OnceLock;

use libc::sock_filter;

// classic BPF opcodes (linux/bpf_common.h)
const LD_W_ABS: u16 = 0x20; // BPF_LD | BPF_W | BPF_ABS
const JEQ_K: u16 = 0x15; // BPF_JMP | BPF_JEQ | BPF_K
const JGE_K: u16 = 0x35; // BPF_JMP | BPF_JGE | BPF_K
const JSET_K: u16 = 0x45; // BPF_JMP | BPF_JSET | BPF_K
const RET_K: u16 = 0x06; // BPF_RET | BPF_K

// linux/seccomp.h
const RET_KILL_PROCESS: u32 = 0x8000_0000;
const RET_ERRNO: u32 = 0x0005_0000;
const RET_ALLOW: u32 = 0x7fff_0000;
const SET_MODE_FILTER: libc::c_ulong = 2; // SECCOMP_MODE_FILTER

// struct seccomp_data: nr at 0, arch at 4, args[0] at 16 (its low 32 bits on little-endian)
const OFF_NR: u32 = 0;
const OFF_ARCH: u32 = 4;
const OFF_ARG0: u32 = 16;

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xC000_003E; // AUDIT_ARCH_X86_64
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xC000_00B7; // AUDIT_ARCH_AARCH64

/// The `CLONE_NEW*` flags: a new namespace of any kind.
const CLONE_NEW_ANY: u32 = (libc::CLONE_NEWNS
    | libc::CLONE_NEWCGROUP
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET
    | libc::CLONE_NEWTIME) as u32;

/// Denied with EPERM (see the module comment for why each group).
const DENIED: &[libc::c_long] = &[
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_bpf,
    libc::SYS_userfaultfd,
    libc::SYS_perf_event_open,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_fsopen,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_fspick,
    libc::SYS_mount_setattr,
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_pidfd_getfd,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_kexec_load,
    libc::SYS_kexec_file_load,
    libc::SYS_open_by_handle_at,
    libc::SYS_name_to_handle_at,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_reboot,
    libc::SYS_acct,
    libc::SYS_quotactl,
    libc::SYS_fanotify_init,
    libc::SYS_syslog,
    libc::SYS_socket,
    libc::SYS_socketpair,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_modify_ldt,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_iopl,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_ioperm,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_uselib,
];

const fn stmt(code: u16, k: u32) -> sock_filter {
    sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}
const fn jump(code: u16, k: u32, jt: u8, jf: u8) -> sock_filter {
    sock_filter { code, jt, jf, k }
}

/// Whether this kernel has seccomp filters (`Seccomp:` in `/proc/self/status`, CONFIG_SECCOMP).
/// Without them the tools run under the other layers only, and the log's sandbox name says so.
pub(crate) fn supported() -> bool {
    static S: OnceLock<bool> = OnceLock::new();
    *S.get_or_init(|| {
        std::fs::read_to_string("/proc/self/status")
            .is_ok_and(|t| t.lines().any(|l| l.starts_with("Seccomp:")))
    })
}

/// The filter program, built once.
pub(crate) fn program() -> &'static [sock_filter] {
    static PROG: OnceLock<Vec<sock_filter>> = OnceLock::new();
    PROG.get_or_init(|| {
        let eperm = RET_ERRNO | libc::EPERM as u32;
        let mut p = vec![
            stmt(LD_W_ABS, OFF_ARCH),
            jump(JEQ_K, AUDIT_ARCH, 1, 0),
            stmt(RET_K, RET_KILL_PROCESS),
            stmt(LD_W_ABS, OFF_NR),
        ];
        // x32 syscalls are the x86-64 numbers with bit 30 set: none is needed
        #[cfg(target_arch = "x86_64")]
        p.extend([jump(JGE_K, 0x4000_0000, 0, 1), stmt(RET_K, eperm)]);
        for &nr in DENIED {
            p.extend([jump(JEQ_K, nr as u32, 0, 1), stmt(RET_K, eperm)]);
        }
        p.extend([
            jump(JEQ_K, libc::SYS_clone3 as u32, 0, 1),
            stmt(RET_K, RET_ERRNO | libc::ENOSYS as u32),
            // clone: threads and plain forks pass, a new namespace does not
            jump(JEQ_K, libc::SYS_clone as u32, 0, 3),
            stmt(LD_W_ABS, OFF_ARG0),
            jump(JSET_K, CLONE_NEW_ANY, 0, 1),
            stmt(RET_K, eperm),
            stmt(RET_K, RET_ALLOW),
        ]);
        p
    })
}

/// Installs the filter on the calling thread (and everything it execs). Needs `no_new_privs`.
///
/// # Safety
/// Meant for `pre_exec`: only a `prctl` syscall, no allocation (the program is built before
/// the fork).
#[allow(unsafe_code)]
pub(crate) unsafe fn install(prog: &'static [sock_filter]) -> std::io::Result<()> {
    let fprog = libc::sock_fprog {
        len: prog.len() as libc::c_ushort,
        filter: prog.as_ptr().cast_mut(),
    };
    // SAFETY: fprog points at a live, correctly sized program for the duration of the call.
    let r = unsafe { libc::prctl(libc::PR_SET_SECCOMP, SET_MODE_FILTER, &fprog as *const _) };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The descriptor bwrap reads the filter from (`--seccomp`), set up by [`bwrap_fd`].
pub(crate) const BWRAP_FD: i32 = 10;

/// The filter's bytes in a memfd, for `bwrap --seccomp`: step one, made **before** the file-size
/// limit is set (the limit is 0 for most runs, and writing the memfd past it raised SIGXFSZ:
/// bubblewrap then failed its startup probe and the server fell back to Landlock). The caller
/// then [`bwrap_place`]s it after marking descriptors close-on-exec.
///
/// # Safety
/// Meant for `pre_exec`: raw syscalls only.
#[allow(unsafe_code)]
pub(crate) unsafe fn bwrap_memfd(prog: &'static [sock_filter]) -> std::io::Result<i32> {
    let err = std::io::Error::last_os_error;
    // SAFETY: raw syscalls on a descriptor this child owns; the byte view covers the program.
    unsafe {
        let fd = libc::memfd_create(c"fp-seccomp".as_ptr(), 0);
        if fd < 0 {
            return Err(err());
        }
        let bytes =
            std::slice::from_raw_parts(prog.as_ptr().cast::<u8>(), std::mem::size_of_val(prog));
        let mut done = 0;
        while done < bytes.len() {
            let n = libc::write(fd, bytes[done..].as_ptr().cast(), bytes.len() - done);
            if n <= 0 {
                return Err(err());
            }
            done += n as usize;
        }
        if libc::lseek(fd, 0, libc::SEEK_SET) != 0 {
            return Err(err());
        }
        Ok(fd)
    }
}

/// Step two: the memfd at [`BWRAP_FD`], open across exec (`dup2` clears close-on-exec).
///
/// # Safety
/// Meant for `pre_exec`: raw syscalls only.
#[allow(unsafe_code)]
pub(crate) unsafe fn bwrap_place(fd: i32) -> std::io::Result<()> {
    // SAFETY: raw syscalls on descriptors this child owns.
    unsafe {
        if fd != BWRAP_FD {
            if libc::dup2(fd, BWRAP_FD) != BWRAP_FD {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(fd);
        } else if libc::fcntl(fd, libc::F_SETFD, 0) != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_jump_lands_inside_the_program_and_it_ends_in_allow() {
        let p = program();
        for (i, ins) in p.iter().enumerate() {
            if ins.code & 0x07 == 0x05 {
                // BPF_JMP: both targets in range
                assert!(i + 1 + (ins.jt as usize) < p.len(), "jt of {i}");
                assert!(i + 1 + (ins.jf as usize) < p.len(), "jf of {i}");
            }
        }
        assert_eq!(
            (p.last().unwrap().code, p.last().unwrap().k),
            (RET_K, RET_ALLOW)
        );
        assert!(p.len() < 4096, "BPF_MAXINSNS");
    }
}

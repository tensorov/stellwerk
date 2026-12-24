//! Raw Linux seccomp-user-notification and `SCM_RIGHTS` syscalls.
//!
//! ADR-0042 confines `unsafe` to this module: the rest of the workspace keeps the
//! `unsafe_code` lint. Every wrapper below is a thin, checked syscall shim; policy,
//! path classification and approval decisions live in safe Rust elsewhere.

#![allow(unsafe_code)]

use std::io;
use std::mem::{size_of, MaybeUninit};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

const SECCOMP_SET_MODE_FILTER: libc::c_uint = 1;
const SECCOMP_FILTER_FLAG_NEW_LISTENER: libc::c_uint = 1 << 3;
const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_RET_USER_NOTIF: u32 = 0x7fc0_0000;
const SECCOMP_IOCTL_NOTIF_RECV: libc::c_ulong = 0xc050_2100;
const SECCOMP_IOCTL_NOTIF_SEND: libc::c_ulong = 0xc018_2101;
const SECCOMP_IOCTL_NOTIF_ID_VALID: libc::c_ulong = 0x4008_2102;
const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JMP_JEQ_K: u16 = 0x15;
const BPF_RET_K: u16 = 0x06;

#[repr(C)]
#[derive(Clone, Copy)]
struct SockFilter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

#[repr(C)]
struct SockFprog {
    len: u16,
    filter: *const SockFilter,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SeccompData {
    pub nr: i32,
    pub arch: u32,
    pub instruction_pointer: u64,
    pub args: [u64; 6],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Notif {
    pub id: u64,
    pub pid: u32,
    pub flags: u32,
    pub data: SeccompData,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NotifResp {
    pub id: u64,
    pub val: i64,
    pub error: i32,
    pub flags: u32,
}

impl NotifResp {
    pub fn continue_syscall(id: u64) -> Self {
        // SECCOMP_USER_NOTIF_FLAG_CONTINUE: run the original syscall. Without
        // this flag the ioctl fakes a successful return value instead.
        Self {
            id,
            val: 0,
            error: 0,
            flags: 1,
        }
    }

    pub fn deny_errno(id: u64, errno: i32) -> Self {
        Self {
            id,
            val: 0,
            error: -errno,
            flags: 0,
        }
    }
}

fn insn(code: u16, jt: u8, jf: u8, k: u32) -> SockFilter {
    SockFilter { code, jt, jf, k }
}

fn filter() -> Vec<SockFilter> {
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    compile_error!("seccomp user-notify filter supports x86_64 and aarch64 only");

    #[cfg(target_arch = "x86_64")]
    const SYSCALLS: &[u32] = &[2, 257, 437]; // open, openat, openat2
    #[cfg(target_arch = "aarch64")]
    const SYSCALLS: &[u32] = &[56, 437]; // openat, openat2

    let mut out = vec![
        insn(BPF_LD_W_ABS, 0, 0, 4), // data.arch
        insn(BPF_JMP_JEQ_K, 1, 0, ARCH),
        insn(BPF_RET_K, 0, 0, SECCOMP_RET_KILL_PROCESS),
        insn(BPF_LD_W_ABS, 0, 0, 0), // data.nr
    ];
    for nr in SYSCALLS {
        out.push(insn(BPF_JMP_JEQ_K, 0, 1, *nr));
        out.push(insn(BPF_RET_K, 0, 0, SECCOMP_RET_USER_NOTIF));
    }
    out.push(insn(BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW));
    out
}

/// Installs the open/openat/openat2 user-notify filter in the current thread and
/// returns the listener fd. The filter cannot be removed once installed.
pub fn install_open_notify_filter() -> io::Result<OwnedFd> {
    let filter = filter();
    let prog = SockFprog {
        len: u16::try_from(filter.len()).map_err(|_| io::Error::other("filter too long"))?,
        filter: filter.as_ptr(),
    };
    // SAFETY: `prog` points at a live slice for the duration of the syscall; the
    // kernel copies the program before returning.
    let ret = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            SECCOMP_SET_MODE_FILTER,
            SECCOMP_FILTER_FLAG_NEW_LISTENER,
            &prog as *const SockFprog,
        )
    };
    if ret < 0 {
        return Err(io::Error::last_os_error());
    }
    let raw = RawFd::try_from(ret).map_err(|_| io::Error::other("seccomp returned invalid fd"))?;
    // SAFETY: `ret` is a freshly installed listener fd owned by this process.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Sends one file descriptor over a connected Unix stream using `SCM_RIGHTS`.
pub fn send_fd(stream: RawFd, fd: RawFd) -> io::Result<()> {
    let mut byte = 0u8;
    let mut iov = libc::iovec {
        iov_base: (&mut byte as *mut u8).cast(),
        iov_len: 1,
    };
    // SAFETY: CMSG_SPACE is a pure macro-like function; buffer is aligned for cmsghdr.
    let space = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) } as usize;
    let mut control = vec![0u64; space.div_ceil(size_of::<u64>())];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = space;
    // SAFETY: msg.msg_control points at an aligned buffer of at least CMSG_SPACE.
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null() {
            return Err(io::Error::other("no control header"));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>(), fd);
        loop {
            let n = libc::sendmsg(stream, &msg, 0);
            if n >= 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }
}

/// Receives one file descriptor sent with `send_fd`.
pub fn recv_fd(stream: RawFd) -> io::Result<OwnedFd> {
    let mut byte = 0u8;
    let mut iov = libc::iovec {
        iov_base: (&mut byte as *mut u8).cast(),
        iov_len: 1,
    };
    // SAFETY: pure size computation.
    let space = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) } as usize;
    let mut control = vec![0u64; space.div_ceil(size_of::<u64>())];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = space;
    loop {
        // SAFETY: msghdr points to valid iovec/control storage.
        let n = unsafe { libc::recvmsg(stream, &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "peer closed fd channel",
            ));
        }
        break;
    }
    // SAFETY: control buffer was filled by recvmsg; CMSG_FIRSTHDR validates bounds.
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null()
            || (*cmsg).cmsg_level != libc::SOL_SOCKET
            || (*cmsg).cmsg_type != libc::SCM_RIGHTS
        {
            return Err(io::Error::other("missing SCM_RIGHTS descriptor"));
        }
        let fd = std::ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>());
        RawFd::try_from(fd)
            .map(|raw| OwnedFd::from_raw_fd(raw))
            .map_err(|_| io::Error::other("received invalid fd"))
    }
}

/// Blocks until a notification arrives. `None` means the listener has no tracee left.
pub fn recv_notif(listener: RawFd) -> io::Result<Option<Notif>> {
    // The kernel rejects a non-zero input header with EINVAL; zero the buffer
    // before every RECV attempt (a retry after EINTR is also a fresh request).
    let mut notif: MaybeUninit<Notif> = MaybeUninit::zeroed();
    loop {
        // SAFETY: kernel writes a complete `seccomp_notif` on success.
        let ret = unsafe { libc::ioctl(listener, SECCOMP_IOCTL_NOTIF_RECV, notif.as_mut_ptr()) };
        if ret == 0 {
            return Ok(Some(unsafe { notif.assume_init() }));
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(None);
        }
        return Err(err);
    }
}

/// Sends the supervisor's answer for `resp.id`.
pub fn send_notif(listener: RawFd, resp: &NotifResp) -> io::Result<()> {
    loop {
        // SAFETY: pointer is valid for the ioctl duration; kernel reads only.
        let ret =
            unsafe { libc::ioctl(listener, SECCOMP_IOCTL_NOTIF_SEND, resp as *const NotifResp) };
        if ret == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

/// Checks that the tracee notification id has not gone stale before acting on it.
pub fn notif_id_valid(listener: RawFd, id: u64) -> bool {
    // SAFETY: id is a plain u64 input/output for the ioctl.
    let ret = unsafe { libc::ioctl(listener, SECCOMP_IOCTL_NOTIF_ID_VALID, &id as *const u64) };
    ret == 0
}

/// Waits up to `timeout_ms` for the listener to become readable.
pub fn poll_readable(fd: RawFd, timeout_ms: i32) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: one valid pollfd entry.
        let ret = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ret < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if ret == 0 {
            return Ok(false);
        }
        if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
            && pfd.revents & libc::POLLIN == 0
        {
            return Ok(false);
        }
        return Ok(pfd.revents & libc::POLLIN != 0);
    }
}

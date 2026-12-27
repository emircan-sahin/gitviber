//! The ports the programs in a terminal listen on (a dev server started in a pane), for the
//! browser's ports menu. Read from the kernel, as procinfo.rs reads processes: the shell's
//! process tree (procinfo::tree), then each process's listening TCP sockets. No lsof, and
//! nothing polls: a menu asks as it opens.

use serde::Serialize;
use std::net::{Ipv4Addr, Ipv6Addr};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Port {
    pub port: u16,
    pub pid: u32,
    /// The program's name: node, python3, bun.
    pub process: String,
    /// On this machine's loopback address only, not every interface.
    pub loopback: bool,
}

/// Deduplicates raw `(pid, port, loopback)` entries into lowest-port-first order; a port bound on
/// both loopback and wildcard interfaces is marked non-loopback.
fn dedup_sockets(mut raw: Vec<(u32, u16, bool)>) -> Vec<(u32, u16, bool)> {
    raw.sort_unstable_by_key(|&(pid, port, _)| (port, pid));
    // IPv4 and IPv6 both: loopback only if neither listens on every interface.
    raw.dedup_by(|b, a| {
        let same = a.1 == b.1;
        if same {
            a.2 &= b.2;
        }
        same
    });
    raw
}

/// What the process trees under `shells` listen on: one entry a port, the lowest first.
pub fn listening(shells: &[u32]) -> Vec<Port> {
    if shells.is_empty() {
        return Vec::new();
    }
    let pids = gitviber_core::procinfo::tree(shells);
    if pids.is_empty() {
        return Vec::new();
    }
    let raw = dedup_sockets(sockets(&pids));
    if raw.is_empty() {
        return Vec::new();
    }
    // Cache process names per PID: a dev server listening on multiple ports only queries
    // `procinfo::process` (which allocates KERN_ARGMAX on macOS) once per PID.
    let mut names: Vec<(u32, String)> = Vec::new();
    raw.into_iter()
        .map(|(pid, port, loopback)| {
            let process = match names.iter().find(|(p, _)| *p == pid) {
                Some((_, found)) => found.clone(),
                None => {
                    let found = name(pid);
                    names.push((pid, found.clone()));
                    found
                }
            };
            Port {
                port,
                pid,
                process,
                loopback,
            }
        })
        .collect()
}

fn name(pid: u32) -> String {
    let argv0 = gitviber_core::procinfo::process(pid).and_then(|p| p.argv.into_iter().next());
    let path = argv0.unwrap_or_default();
    path.rsplit('/').next().unwrap_or_default().to_string()
}

fn loopback(v6: bool, address: [u8; 16]) -> bool {
    if v6 {
        Ipv6Addr::from(address).is_loopback()
            || Ipv6Addr::from(address)
                .to_ipv4_mapped()
                .is_some_and(|a| a.is_loopback())
    } else {
        Ipv4Addr::new(address[12], address[13], address[14], address[15]).is_loopback()
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::mem::size_of;

    /// sys/proc_info.h's values, which libc doesn't name.
    const PROC_PIDFDSOCKETINFO: i32 = 3;
    const SOCKINFO_TCP: i32 = 2;
    const TSI_S_LISTEN: i32 = 1;
    const INI_IPV6: u8 = 2;

    // sys/proc_info.h's socket_fdinfo, as far as a TCP socket's state and local address. The
    // kernel fills it whole or not at all: a reply of another size (a layout this mirror doesn't
    // know) is no answer.

    #[repr(C)]
    pub struct SocketFdInfo {
        pfi: ProcFileInfo,
        pub psi: SocketInfo,
    }

    #[repr(C)]
    struct ProcFileInfo {
        openflags: u32,
        status: u32,
        offset: i64,
        kind: i32,
        guardflags: u32,
    }

    #[repr(C)]
    pub struct SocketInfo {
        stat: libc::vinfo_stat,
        so: u64,
        pcb: u64,
        kind_of_socket: i32,
        protocol: i32,
        family: i32,
        options: i16,
        linger: i16,
        state: i16,
        qlen: i16,
        incqlen: i16,
        qlimit: i16,
        timeo: i16,
        error: u16,
        oobmark: u32,
        rcv: SockbufInfo,
        snd: SockbufInfo,
        pub kind: i32,
        rfu: u32,
        pub proto: SocketProto,
    }

    #[repr(C)]
    struct SockbufInfo {
        cc: u32,
        hiwat: u32,
        mbcnt: u32,
        mbmax: u32,
        lowat: u32,
        flags: i16,
        timeo: i16,
    }

    /// The union's largest member is a Unix socket's two addresses: 528 bytes.
    #[repr(C)]
    pub union SocketProto {
        pub tcp: TcpSockInfo,
        size: [u64; 66],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct TcpSockInfo {
        pub ini: InSockInfo,
        pub state: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct InSockInfo {
        fport: i32,
        /// In network order, in its low 16 bits.
        pub lport: i32,
        gencnt: u64,
        flags: u32,
        flow: u32,
        pub vflag: u8,
        ip_ttl: u8,
        rfu: u32,
        faddr: [u8; 16],
        /// IPv4 in the last four bytes.
        pub laddr: [u8; 16],
        v4: u8,
        v6: [u32; 3],
    }

    /// PROC_PIDFDSOCKETINFO_SIZE in the headers.
    pub const SOCKET_FDINFO_SIZE: usize = 792;
    const _: () = assert!(size_of::<SocketFdInfo>() == SOCKET_FDINFO_SIZE);

    /// The port a socket listens on over TCP, and whether on loopback only.
    pub fn listening_port(info: &SocketFdInfo) -> Option<(u16, bool)> {
        if info.psi.kind != SOCKINFO_TCP {
            return None;
        }
        // SAFETY: soi_kind says the union holds a TCP socket's info.
        let tcp = unsafe { info.psi.proto.tcp };
        if tcp.state != TSI_S_LISTEN {
            return None;
        }
        let port = u16::from_be(tcp.ini.lport as u16);
        let v6 = tcp.ini.vflag & INI_IPV6 != 0;
        (port != 0).then(|| (port, super::loopback(v6, tcp.ini.laddr)))
    }

    /// One socket's info, when the kernel gives all of it.
    fn socket(pid: i32, fd: i32) -> Option<SocketFdInfo> {
        // SAFETY: plain integers, for which all zeros is a value.
        let mut info: SocketFdInfo = unsafe { std::mem::zeroed() };
        let size = i32::try_from(SOCKET_FDINFO_SIZE).ok()?;
        // SAFETY: `info` holds `size` bytes, which is all the kernel writes.
        let got = unsafe {
            libc::proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, (&raw mut info).cast(), size)
        };
        (got == size).then_some(info)
    }

    /// A process's open files, however many: asked how many first, then read with room to spare,
    /// reusing `fds` across processes to avoid repeated allocations.
    fn fill_files(pid: i32, fds: &mut Vec<libc::proc_fdinfo>) {
        fds.clear();
        let entry = size_of::<libc::proc_fdinfo>();
        // SAFETY: a null buffer asks only for the size the list takes.
        let needed =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return;
        }
        // Files opened between the two calls: a few more than asked for.
        let len = (needed as usize / entry).saturating_add(32);
        let Some(size) = entry.checked_mul(len).and_then(|n| i32::try_from(n).ok()) else {
            return;
        };
        let empty = libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        };
        fds.resize(len, empty);
        // SAFETY: the buffer holds `size` bytes, which is all the kernel writes.
        let got = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), size)
        };
        fds.truncate(usize::try_from(got).unwrap_or(0) / entry);
    }

    /// Every (pid, port, loopback) the processes listen on.
    pub fn sockets(pids: &[u32]) -> Vec<(u32, u16, bool)> {
        if pids.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut fds = Vec::new();
        for &pid in pids {
            let Ok(cpid) = i32::try_from(pid) else {
                continue;
            };
            fill_files(cpid, &mut fds);
            for fd in &fds {
                if fd.proc_fdtype != libc::PROX_FDTYPE_SOCKET as u32 {
                    continue;
                }
                if let Some((port, lo)) = socket(cpid, fd.proc_fd).as_ref().and_then(listening_port)
                {
                    out.push((pid, port, lo));
                }
            }
        }
        out
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;

    /// Every (pid, port, loopback) the processes listen on: their sockets' inodes, found in
    /// the kernel's TCP tables.
    pub fn sockets(pids: &[u32]) -> Vec<(u32, u16, bool)> {
        if pids.is_empty() {
            return Vec::new();
        }
        let mut listening = HashMap::new();
        for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
            let table = std::fs::read_to_string(file).unwrap_or_default();
            for l in super::parse_proc_net_tcp(&table, v6) {
                listening.insert(l.inode, (l.port, l.loopback));
            }
        }
        if listening.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &pid in pids {
            let fds = std::fs::read_dir(format!("/proc/{pid}/fd"));
            for fd in fds.into_iter().flatten().flatten() {
                let target = std::fs::read_link(fd.path()).unwrap_or_default();
                let inode = target
                    .to_str()
                    .and_then(|t| t.strip_prefix("socket:["))
                    .and_then(|t| t.strip_suffix(']'))
                    .and_then(|t| t.parse::<u64>().ok());
                if let Some(&(port, lo)) = inode.and_then(|i| listening.get(&i)) {
                    out.push((pid, port, lo));
                }
            }
        }
        out
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    pub fn sockets(_: &[u32]) -> Vec<(u32, u16, bool)> {
        Vec::new()
    }
}

use platform::sockets;

/// A listening socket in /proc/net/tcp{,6}.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, PartialEq)]
pub struct Listen {
    pub inode: u64,
    pub port: u16,
    pub loopback: bool,
}

/// The LISTEN rows (st 0A) of /proc/net/tcp, or tcp6 (`v6`). An address is hex, each 32-bit
/// word in the kernel's byte order, then ":" and the port in hex.
#[cfg(any(target_os = "linux", test))]
pub fn parse_proc_net_tcp(table: &str, v6: bool) -> Vec<Listen> {
    let expected_words = if v6 { 4 } else { 1 };
    let expected_hex = expected_words * 8;
    table
        .lines()
        .skip(1)
        .filter_map(|row| {
            let mut cols = row.split_ascii_whitespace();
            let _sl = cols.next()?;
            let local = cols.next()?;
            let _rem = cols.next()?;
            if cols.next()? != "0A" {
                return None;
            }
            // Columns 4..=8: tx:rx, tr:tm, retrnsmt, uid, timeout; column 9 is inode.
            let inode = cols.nth(5)?.parse().ok()?;
            let (address, port) = local.split_once(':')?;
            if address.len() != expected_hex {
                return None;
            }
            let port = u16::from_str_radix(port, 16).ok()?;
            let mut bytes = [0u8; 16];
            for w in 0..expected_words {
                let word = u32::from_str_radix(&address[w * 8..w * 8 + 8], 16).ok()?;
                let at = if v6 { w * 4 } else { 12 };
                bytes[at..at + 4].copy_from_slice(&word.to_ne_bytes());
            }
            Some(Listen {
                inode,
                port,
                loopback: loopback(v6, bytes),
            })
        })
        .collect()
}

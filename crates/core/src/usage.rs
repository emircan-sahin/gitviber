//! What the whole computer uses: CPU as a share of all its cores, memory in use and how short of it
//! the OS says it is, a volume's free space and the GPU; and, on asking, what is using the most.
//! Read of the kernel with no subprocesses. The [`Meter`] is a few system calls, cheap enough for
//! every other second; [`Processes`] walks every process, a millisecond or so. All of it blocks:
//! not for the UI thread.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

/// The OS's word on memory: Activity Monitor's green, yellow and red; on Linux, how long tasks
/// stood waiting for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

/// Memory in use and built in, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub used: u64,
    pub total: u64,
}

/// The whole computer at one reading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Load {
    /// Percent of all cores since the reading before; None on the first, which has nothing to
    /// compare.
    pub cpu: Option<f32>,
    /// None where it can't be read.
    pub memory: Option<Memory>,
    pub pressure: Pressure,
}

/// The cores' busy and total time since boot, in ticks. Kept to 32 bits, as macOS counts them:
/// only differences are read, which wrapping leaves right.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ticks {
    busy: u32,
    total: u32,
}

/// Percent of all cores between two readings.
fn busy_share(before: Ticks, now: Ticks) -> Option<f32> {
    // Signed: Linux's iowait, counted as idle, can step back.
    let total = now.total.wrapping_sub(before.total) as i32;
    let busy = now.busy.wrapping_sub(before.busy) as i32;
    (total > 0).then(|| (busy.max(0) as f32 / total as f32 * 100.).min(100.))
}

/// The CPU time counted at the last reading, to take the difference from. Read at most about once
/// a second: macOS answers an app that asks more often with an old copy, and no share.
#[derive(Default)]
pub struct Meter {
    before: Option<Ticks>,
}

impl Meter {
    pub fn read(&mut self) -> Load {
        let now = cpu_ticks();
        let cpu = self
            .before
            .zip(now)
            .and_then(|(before, now)| busy_share(before, now));
        self.before = now;
        Load {
            cpu,
            memory: memory(),
            pressure: pressure(),
        }
    }
}

/// Who a process counts towards.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Who {
    /// GitViber and its own helpers, its terminals left out.
    Own,
    /// A terminal's shell, by pid, and everything under it.
    Session(u32),
    /// An app (its outermost .app bundle on macOS), else the processes of one program.
    Program(String),
}

/// What one of those uses.
#[derive(Clone, Debug, PartialEq)]
pub struct Eater {
    pub who: Who,
    /// The program of its heaviest process. A name alone, never a command line.
    pub name: String,
    /// Percent of all cores since the walk before; 0 on the first.
    pub cpu: f32,
    /// Bytes, Activity Monitor's Memory column.
    pub memory: u64,
}

/// One walk over every process this user may read.
#[derive(Clone, Debug, Default)]
pub struct Walk {
    pub eaters: Vec<Eater>,
    /// Whether their `cpu` means anything yet.
    pub timed: bool,
}

/// What one process has used: CPU time of its own and of the children it has reaped (so a
/// short-lived compiler still counts), and its memory now.
#[derive(Clone, Copy, Default)]
struct Spent {
    cpu_ns: u64,
    memory: u64,
}

/// A process as the walk before saw it.
#[derive(Clone, Copy)]
struct Seen {
    parent: u32,
    cpu_ns: u64,
}

/// The CPU time each process used between two walks. One that exited in between left all its time
/// with the parent that reaped it, what was counted before included: that part is taken off again.
fn used_since(before: &HashMap<u32, Seen>, now: &HashMap<u32, Seen>) -> HashMap<u32, u64> {
    let mut used: HashMap<u32, u64> = now
        .iter()
        .map(|(&pid, p)| {
            let was = before.get(&pid).map_or(0, |b| b.cpu_ns);
            (pid, p.cpu_ns.saturating_sub(was))
        })
        .collect();
    for (pid, gone) in before {
        if now.contains_key(pid) {
            continue;
        }
        // The nearest one above that's still there. Bounded: a reused pid could make a loop.
        let mut up = gone.parent;
        for _ in 0..64 {
            if let Some(left) = used.get_mut(&up) {
                *left = left.saturating_sub(gone.cpu_ns);
                break;
            }
            let Some(next) = before.get(&up) else { break };
            up = next.parent;
        }
    }
    used
}

/// The processes' CPU time at the last walk.
#[derive(Default)]
pub struct Processes {
    at: Option<Instant>,
    seen: HashMap<u32, Seen>,
}

impl Processes {
    /// Every process, gathered by who it counts towards, `sessions` (terminals' shells) told apart.
    /// Those of other users that can't be read are left out.
    pub fn walk(&mut self, sessions: &[u32]) -> Walk {
        let now = Instant::now();
        let elapsed = self.at.map(|at| now.duration_since(at).as_nanos() as f64);
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let children = children();
        let mut owner: HashMap<u32, Who> = HashMap::new();
        for &root in sessions {
            for pid in under(&children, root) {
                owner.insert(pid, Who::Session(root));
            }
        }
        for pid in under(&children, std::process::id()) {
            owner.entry(pid).or_insert(Who::Own);
        }
        let mut seen = HashMap::new();
        let mut read = Vec::new();
        for (&parent, pids) in &children {
            for &pid in pids {
                let Some(spent) = spent(pid) else { continue };
                seen.insert(
                    pid,
                    Seen {
                        parent,
                        cpu_ns: spent.cpu_ns,
                    },
                );
                read.push((pid, spent.memory));
            }
        }
        let used = if elapsed.is_some() {
            used_since(&self.seen, &seen)
        } else {
            HashMap::new()
        };
        // Each group's sums and the heaviest process seen in it.
        let mut groups: HashMap<Who, (u64, u64, (u64, u64), String)> = HashMap::new();
        for (pid, memory) in read {
            let ns = used.get(&pid).copied().unwrap_or(0);
            let Some(name) = program(pid) else { continue };
            let who = owner
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| Who::Program(name.clone()));
            let group = groups.entry(who).or_default();
            group.0 = group.0.saturating_add(ns);
            group.1 = group.1.saturating_add(memory);
            if group.3.is_empty() || (ns, memory) > group.2 {
                group.2 = (ns, memory);
                group.3 = name;
            }
        }
        let eaters = groups
            .into_iter()
            .map(|(who, (ns, memory, _, name))| Eater {
                who,
                name,
                cpu: elapsed.map_or(0., |t| {
                    (ns as f64 / (t.max(1.) * cores) * 100.).min(100.) as f32
                }),
                memory,
            })
            .collect();
        self.at = Some(now);
        self.seen = seen;
        Walk {
            eaters,
            timed: elapsed.is_some(),
        }
    }
}

/// The name a program at `path` goes by: its outermost .app bundle's, so helpers count towards
/// their app; else the file's, or the folder's when the file is named by a version alone
/// (`claude/versions/2.1.3`).
fn program_name(path: &str) -> Option<String> {
    let bundle = path.split('/').find_map(|p| p.strip_suffix(".app"));
    let named = bundle.or_else(|| {
        path.rsplit('/')
            .find(|p| *p != "versions" && p.chars().any(char::is_alphabetic))
    });
    named.filter(|n| !n.is_empty()).map(str::to_string)
}

#[cfg(target_os = "macos")]
fn program(pid: u32) -> Option<String> {
    // PROC_PIDPATHINFO_MAXSIZE.
    let mut buffer = [0u8; 4096];
    // SAFETY: the buffer holds the length given, which is all the kernel writes.
    let len = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
        )
    };
    let len = usize::try_from(len).ok().filter(|&n| n > 0)?;
    program_name(&String::from_utf8_lossy(&buffer[..len]))
}

/// The kernel's short name for it (`comm`), which holds no arguments.
#[cfg(target_os = "linux")]
fn program(pid: u32) -> Option<String> {
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    program_name(comm.trim())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn program(_pid: u32) -> Option<String> {
    None
}

/// The port host statistics are asked of. Each call for it takes a reference, so it's asked once.
#[cfg(target_os = "macos")]
fn host() -> libc::mach_port_t {
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // libc's binding is deprecated.
    #[allow(deprecated)]
    // SAFETY: takes nothing and returns this host's port.
    *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
}

#[cfg(target_os = "macos")]
fn cpu_ticks() -> Option<Ticks> {
    // SAFETY: an all-zero host_cpu_load_info is a valid one, plain numbers.
    let mut info: libc::host_cpu_load_info = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: the buffer is the struct the flavor fills, `count` its length in integers.
    let ok = unsafe {
        libc::host_statistics(
            host(),
            libc::HOST_CPU_LOAD_INFO,
            (&mut info as *mut libc::host_cpu_load_info).cast(),
            &mut count,
        )
    };
    (ok == 0).then(|| load_ticks(info.cpu_ticks))
}

/// User, system, idle and nice time, as macOS lists them.
#[cfg(any(target_os = "macos", test))]
fn load_ticks([user, system, idle, nice]: [u32; 4]) -> Ticks {
    let busy = user.wrapping_add(system).wrapping_add(nice);
    Ticks {
        busy,
        total: busy.wrapping_add(idle),
    }
}

/// /proc/stat's first line: user, nice, system, idle, iowait, irq, softirq, steal. Guest time is
/// already in user and nice; waiting on a disk is idle.
#[cfg(any(target_os = "linux", test))]
fn stat_ticks(text: &str) -> Option<Ticks> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let fields: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(|f| f.parse().ok())
        .collect::<Option<_>>()?;
    let idle = fields.get(3)? + fields.get(4).copied().unwrap_or(0);
    let total: u64 = fields.iter().sum();
    Some(Ticks {
        busy: (total - idle) as u32,
        total: total as u32,
    })
}

#[cfg(target_os = "linux")]
fn cpu_ticks() -> Option<Ticks> {
    stat_ticks(&std::fs::read_to_string("/proc/stat").ok()?)
}

/// Activity Monitor's Memory Used: what apps hold (anonymous pages that can't be dropped), what's
/// wired down and what the compressor takes. File caches aren't in it.
#[cfg(target_os = "macos")]
fn memory() -> Option<Memory> {
    // SAFETY: an all-zero vm_statistics64 is a valid one, plain numbers.
    let mut info: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: the buffer is the struct the flavor fills, `count` its length in integers.
    let ok = unsafe {
        libc::host_statistics64(
            host(),
            libc::HOST_VM_INFO64,
            (&mut info as *mut libc::vm_statistics64).cast(),
            &mut count,
        )
    };
    // SAFETY: sysconf only reads its argument.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page = u64::try_from(page).ok()?;
    let total = sysctl::<u64>(c"hw.memsize")?;
    (ok == 0).then(|| Memory {
        used: pages_used(
            info.internal_page_count,
            info.purgeable_count,
            info.wire_count,
            info.compressor_page_count,
        )
        .saturating_mul(page)
        .min(total),
        total,
    })
}

#[cfg(any(target_os = "macos", test))]
fn pages_used(internal: u32, purgeable: u32, wired: u32, compressor: u32) -> u64 {
    u64::from(internal.saturating_sub(purgeable)) + u64::from(wired) + u64::from(compressor)
}

/// What MemTotal and MemAvailable leave.
#[cfg(any(target_os = "linux", test))]
fn meminfo(text: &str) -> Option<Memory> {
    let field = |name: &str| -> Option<u64> {
        let line = text.lines().find_map(|l| l.strip_prefix(name))?;
        let kib: u64 = line.split_whitespace().next()?.parse().ok()?;
        Some(kib.saturating_mul(1024))
    };
    let total = field("MemTotal:")?;
    Some(Memory {
        used: total.saturating_sub(field("MemAvailable:")?),
        total,
    })
}

#[cfg(target_os = "linux")]
fn memory() -> Option<Memory> {
    meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[cfg(target_os = "macos")]
fn sysctl<T: Default>(name: &std::ffi::CStr) -> Option<T> {
    let mut value = T::default();
    let mut len = std::mem::size_of::<T>();
    // SAFETY: the name is NUL-ended, and `value` has the `len` bytes given.
    let ok = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut T).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (ok == 0).then_some(value)
}

/// A process tree's share.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// Percent of all cores since the last sample; 0 on the first, which has nothing to compare.
    pub cpu: f32,
    /// Bytes.
    pub memory: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    /// GitViber and everything under it.
    pub total: Usage,
    /// Each root asked about, with what runs under it.
    pub roots: Vec<(u32, Usage)>,
    /// Whether `total.cpu` and the roots' mean anything yet.
    pub timed: bool,
    /// The OS says memory is short.
    pub tight: bool,
}

/// The trees' CPU time at the last sample, to take the difference from.
#[derive(Default)]
pub struct Sampler {
    at: Option<Instant>,
    total_ns: u64,
    roots_ns: HashMap<u32, u64>,
}

impl Sampler {
    /// One reading of GitViber's tree, with `roots` (terminals' shells) told apart.
    pub fn sample(&mut self, roots: &[u32]) -> Reading {
        let now = Instant::now();
        let elapsed = self.at.map(|at| now.duration_since(at).as_nanos() as f64);
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let share = |now_ns: u64, before: Option<u64>| -> f32 {
            match (elapsed, before) {
                (Some(t), Some(before)) if t > 0. => {
                    // Down when a process went unreaped by anything in the tree.
                    let spent = now_ns.saturating_sub(before) as f64;
                    (spent / (t * cores) * 100.).min(100.) as f32
                }
                _ => 0.,
            }
        };
        let children = children();
        let mut read: HashMap<u32, Spent> = HashMap::new();
        let mut sum = |root: u32| {
            let mut out = Spent::default();
            for pid in under(&children, root) {
                let s = *read
                    .entry(pid)
                    .or_insert_with(|| spent(pid).unwrap_or_default());
                out.cpu_ns = out.cpu_ns.saturating_add(s.cpu_ns);
                out.memory = out.memory.saturating_add(s.memory);
            }
            out
        };
        let mine = sum(std::process::id());
        let total = Usage {
            cpu: share(mine.cpu_ns, self.at.map(|_| self.total_ns)),
            memory: mine.memory,
        };
        let mut roots_ns = HashMap::with_capacity(roots.len());
        let roots = roots
            .iter()
            .map(|&root| {
                let s = sum(root);
                roots_ns.insert(root, s.cpu_ns);
                let usage = Usage {
                    cpu: share(s.cpu_ns, self.roots_ns.get(&root).copied()),
                    memory: s.memory,
                };
                (root, usage)
            })
            .collect();
        self.at = Some(now);
        self.total_ns = mine.cpu_ns;
        self.roots_ns = roots_ns;
        Reading {
            total,
            roots,
            timed: elapsed.is_some(),
            tight: pressure() > Pressure::Normal,
        }
    }
}

/// A volume's room, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disk {
    /// What a user's process can still write, which the filesystem's own reserve isn't.
    pub free: u64,
    pub total: u64,
}

/// The volume `path` is on; None when it can't be read (a gone folder, a dead mount).
#[cfg(unix)]
pub fn disk(path: &Path) -> Option<Disk> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: an all-zero statvfs is a valid one, plain numbers.
    let mut fs: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-ended path, and a struct the call fills.
    if unsafe { libc::statvfs(path.as_ptr(), &mut fs) } != 0 {
        return None;
    }
    // The block counts are in f_frsize units; their types differ between the OSes.
    #[allow(clippy::unnecessary_cast)]
    let (block, total, free) = (fs.f_frsize as u64, fs.f_blocks as u64, fs.f_bavail as u64);
    let total = total.saturating_mul(block);
    (total > 0).then(|| Disk {
        free: free.saturating_mul(block).min(total),
        total,
    })
}

#[cfg(not(unix))]
pub fn disk(_path: &Path) -> Option<Disk> {
    None
}

/// `root` and every process under it. Guarded against a loop: the list isn't one instant's, and a
/// pid can be reused while it's read.
fn under(children: &HashMap<u32, Vec<u32>>, root: u32) -> Vec<u32> {
    let mut all = vec![root];
    let mut seen = HashSet::from([root]);
    let mut at = 0;
    while let Some(&pid) = all.get(at) {
        for &child in children.get(&pid).into_iter().flatten() {
            if seen.insert(child) {
                all.push(child);
            }
        }
        at += 1;
    }
    all
}

/// Every process's children. One pass over the machine: asking the kernel a parent at a time
/// (`procinfo::tree`) walks every process for each, several times the cost with many terminals.
#[cfg(target_os = "macos")]
fn children() -> HashMap<u32, Vec<u32>> {
    let mut out: HashMap<u32, Vec<u32>> = HashMap::new();
    // SAFETY: a null buffer only asks how many there are.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Room for the ones started in between.
    let len = usize::try_from(count).unwrap_or(0) + 64;
    let mut pids = vec![0 as libc::pid_t; len];
    let bytes = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(0);
    // SAFETY: the buffer holds `bytes`, which is all the kernel writes.
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(usize::try_from(got).unwrap_or(0));
    let size = std::mem::size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
    for pid in pids.into_iter().filter(|&p| p > 0) {
        // SAFETY: an all-zero proc_bsdshortinfo is a valid one, plain numbers and bytes.
        let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        // SAFETY: the buffer is `size` bytes, the struct the flavor fills.
        let got = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDT_SHORTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdshortinfo).cast(),
                size,
            )
        };
        if got == size {
            out.entry(info.pbsi_ppid).or_default().push(pid as u32);
        }
    }
    out
}

/// CPU time and physical footprint, Activity Monitor's Memory column. None for another user's
/// process (a `sudo` in a terminal), which isn't counted.
#[cfg(target_os = "macos")]
fn spent(pid: u32) -> Option<Spent> {
    // SAFETY: an all-zero rusage_info_v2 is a valid one, plain numbers.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is rusage_info_v2, which the V2 flavor fills.
    let ok = unsafe {
        libc::proc_pid_rusage(
            pid as libc::c_int,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast(),
        )
    };
    let ticks = info
        .ri_user_time
        .saturating_add(info.ri_system_time)
        .saturating_add(info.ri_child_user_time)
        .saturating_add(info.ri_child_system_time);
    (ok == 0).then(|| Spent {
        cpu_ns: nanos(ticks),
        memory: info.ri_phys_footprint,
    })
}

/// rusage_info's times are in mach ticks, not nanoseconds (125/3 ns each on Apple Silicon).
#[cfg(target_os = "macos")]
fn nanos(ticks: u64) -> u64 {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        // libc's binding is deprecated.
        fn mach_timebase_info(info: *mut Timebase) -> libc::c_int;
    }
    static BASE: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    let &(numer, denom) = BASE.get_or_init(|| {
        let mut t = Timebase { numer: 0, denom: 0 };
        // SAFETY: the call fills the two fields of the struct it's given.
        unsafe { mach_timebase_info(&mut t) };
        (u64::from(t.numer.max(1)), u64::from(t.denom.max(1)))
    });
    u64::try_from(u128::from(ticks) * u128::from(numer) / u128::from(denom)).unwrap_or(u64::MAX)
}

/// The kernel's own level, 1, 2 or 4: Activity Monitor's green, yellow and red.
#[cfg(any(target_os = "macos", test))]
fn level_pressure(level: i32) -> Pressure {
    match level {
        4.. => Pressure::Critical,
        2.. => Pressure::Warning,
        _ => Pressure::Normal,
    }
}

#[cfg(target_os = "macos")]
fn pressure() -> Pressure {
    sysctl::<libc::c_int>(c"kern.memorystatus_vm_pressure_level")
        .map_or(Pressure::Normal, level_pressure)
}

/// How busy the whole machine's GPU is, percent; None where it can't be read. On macOS, the
/// busiest accelerator's "Device Utilization %" from IOKit's registry: no root, well under a
/// tenth of a millisecond.
#[cfg(target_os = "macos")]
pub fn gpu() -> Option<u8> {
    iokit::gpu()
}

#[cfg(target_os = "macos")]
mod iokit {
    use std::ffi::{c_char, c_void, CStr};

    type CfRef = *const c_void;
    /// kCFStringEncodingUTF8.
    const UTF8: u32 = 0x0800_0100;
    /// kCFNumberSInt64Type.
    const SINT64: isize = 4;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CfRef;
        fn IOServiceGetMatchingServices(port: u32, matching: CfRef, iterator: *mut u32) -> i32;
        fn IOIteratorNext(iterator: u32) -> u32;
        fn IOObjectRelease(object: u32) -> i32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: CfRef,
            allocator: CfRef,
            options: u32,
        ) -> CfRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(allocator: CfRef, text: *const c_char, encoding: u32)
            -> CfRef;
        fn CFDictionaryGetValue(dictionary: CfRef, key: CfRef) -> CfRef;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFGetTypeID(object: CfRef) -> usize;
        fn CFNumberGetValue(number: CfRef, kind: isize, value: *mut c_void) -> u8;
        fn CFRelease(object: CfRef);
    }

    /// Releases what a Create call gave.
    struct Owned(CfRef);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: a non-null reference this owns, released once.
            unsafe { CFRelease(self.0) }
        }
    }

    impl Owned {
        fn new(object: CfRef) -> Option<Self> {
            (!object.is_null()).then(|| Self(object))
        }
    }

    fn string(text: &CStr) -> Option<Owned> {
        // SAFETY: a NUL-ended string, copied by the call; null is the default allocator.
        Owned::new(unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) })
    }

    pub fn gpu() -> Option<u8> {
        let statistics = string(c"PerformanceStatistics")?;
        let utilization = string(c"Device Utilization %")?;
        // SAFETY: a NUL-ended class name; the dictionary it returns is consumed below.
        let matching = unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) };
        if matching.is_null() {
            return None;
        }
        let mut services = 0;
        // SAFETY: port 0 is the default one; the call takes `matching`'s reference.
        if unsafe { IOServiceGetMatchingServices(0, matching, &mut services) } != 0 {
            return None;
        }
        let mut busiest = None;
        loop {
            // SAFETY: the iterator the call above gave.
            let service = unsafe { IOIteratorNext(services) };
            if service == 0 {
                break;
            }
            // SAFETY: a live service and key; the property returned is ours to release.
            let properties = Owned::new(unsafe {
                IORegistryEntryCreateCFProperty(service, statistics.0, std::ptr::null(), 0)
            });
            // SAFETY: released once, after its last use above.
            unsafe { IOObjectRelease(service) };
            let Some(properties) = properties else {
                continue;
            };
            // SAFETY: each call gets a live object, of the type checked before it's read as one.
            // The value belongs to the dictionary, which outlives the read.
            let value = unsafe {
                if CFGetTypeID(properties.0) != CFDictionaryGetTypeID() {
                    continue;
                }
                let number = CFDictionaryGetValue(properties.0, utilization.0);
                if number.is_null() || CFGetTypeID(number) != CFNumberGetTypeID() {
                    continue;
                }
                let mut value = 0i64;
                if CFNumberGetValue(number, SINT64, (&mut value as *mut i64).cast()) == 0 {
                    continue;
                }
                value
            };
            busiest = busiest.max(Some(value.clamp(0, 100) as u8));
        }
        // SAFETY: the iterator, released once.
        unsafe { IOObjectRelease(services) };
        busiest
    }
}

/// From one read of /proc.
#[cfg(target_os = "linux")]
fn children() -> HashMap<u32, Vec<u32>> {
    let mut out: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, stat) in crate::procinfo::stats() {
        if let Some(ppid) = crate::procinfo::stat_field(&stat, 4).and_then(|f| f.parse().ok()) {
            out.entry(ppid).or_default().push(pid);
        }
    }
    out
}

/// CPU time from /proc/<pid>/stat (utime, stime, cutime, cstime) and the resident pages not
/// shared with others from statm: PSS would be fairer, but smaps_rollup walks every page.
#[cfg(target_os = "linux")]
fn spent(pid: u32) -> Option<Spent> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let ticks: u64 = (14..=17)
        .filter_map(|n| crate::procinfo::stat_field(&stat, n)?.parse::<u64>().ok())
        .fold(0, u64::saturating_add);
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let mut pages = statm.split_whitespace().skip(1).map(|f| f.parse::<u64>());
    let resident = pages.next()?.ok()?;
    let shared = pages.next()?.ok()?;
    // SAFETY: sysconf only reads its argument.
    let (hz, page) = unsafe {
        (
            libc::sysconf(libc::_SC_CLK_TCK),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let hz = u64::try_from(hz).ok().filter(|&h| h > 0)?;
    Some(Spent {
        cpu_ns: ticks.saturating_mul(1_000_000_000 / hz),
        memory: resident
            .saturating_sub(shared)
            .saturating_mul(u64::try_from(page).ok()?),
    })
}

/// Tasks waited on memory for a tenth of the last ten seconds, or three (pressure stall
/// information).
#[cfg(any(target_os = "linux", test))]
fn stall_pressure(text: &str) -> Pressure {
    match stalled(text) {
        Some(percent) if percent > 30. => Pressure::Critical,
        Some(percent) if percent > 10. => Pressure::Warning,
        _ => Pressure::Normal,
    }
}

#[cfg(target_os = "linux")]
fn pressure() -> Pressure {
    std::fs::read_to_string("/proc/pressure/memory")
        .map_or(Pressure::Normal, |text| stall_pressure(&text))
}

/// The "some" line's avg10.
#[cfg(any(target_os = "linux", test))]
fn stalled(text: &str) -> Option<f32> {
    let line = text.lines().find(|l| l.starts_with("some "))?;
    let field = line
        .split_whitespace()
        .find_map(|f| f.strip_prefix("avg10="))?;
    field.parse().ok()
}

/// How busy the whole machine's GPU is, percent; None where it can't be read: amdgpu's share from
/// sysfs. Intel's drivers have no such file.
#[cfg(target_os = "linux")]
pub fn gpu() -> Option<u8> {
    std::fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .filter_map(|card| card_busy(&card.path()))
        .max()
        .map(|p| p.min(100))
}

/// One card's busy share. None while it's asleep: reading it then wakes it on some kernels, which
/// costs a hybrid laptop's battery.
#[cfg(any(target_os = "linux", test))]
fn card_busy(card: &Path) -> Option<u8> {
    let read = |file| std::fs::read_to_string(card.join("device").join(file)).ok();
    if read("power/runtime_status").is_some_and(|s| s.trim() == "suspended") {
        return None;
    }
    read("gpu_busy_percent")?.trim().parse().ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn children() -> HashMap<u32, Vec<u32>> {
    HashMap::new()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn spent(_pid: u32) -> Option<Spent> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn cpu_ticks() -> Option<Ticks> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn memory() -> Option<Memory> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn pressure() -> Pressure {
    Pressure::Normal
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn gpu() -> Option<u8> {
    None
}

/// Where it reads anything at all.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_the_root_and_everything_under_it_once() {
        let children = HashMap::from([(1, vec![2, 3]), (2, vec![4]), (4, vec![1]), (9, vec![10])]);
        assert_eq!(under(&children, 1), [1, 2, 3, 4]);
        assert_eq!(under(&children, 3), [3]);
        assert_eq!(under(&children, 7), [7]);
    }

    #[test]
    fn pressure_stall_reads_the_some_line() {
        let text = "some avg10=12.50 avg60=3.00 avg300=1.00 total=5\n\
                    full avg10=2.00 avg60=0.00 avg300=0.00 total=1\n";
        assert_eq!(stalled(text), Some(12.5));
        assert_eq!(stalled("garbage"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_volume_reports_its_room_and_a_gone_path_nothing() {
        let room = disk(&std::env::temp_dir()).unwrap();
        assert!(room.total > 0 && room.free <= room.total, "{room:?}");
        assert_eq!(disk(Path::new("/nonexistent-gitviber/volume")), None);
    }

    #[test]
    fn a_sleeping_card_is_not_read() {
        let card = crate::scratch::ScratchDir::new("gpu-test").unwrap();
        let power = card.path().join("device/power");
        std::fs::create_dir_all(&power).unwrap();
        std::fs::write(card.path().join("device/gpu_busy_percent"), "42\n").unwrap();
        assert_eq!(card_busy(card.path()), Some(42), "no power state to tell");
        for (state, read) in [("active\n", Some(42)), ("suspended\n", None)] {
            std::fs::write(power.join("runtime_status"), state).unwrap();
            assert_eq!(card_busy(card.path()), read, "{state:?}");
        }
    }

    /// Runs the registry reads; a machine with no accelerator (a CI VM) has nothing to say.
    #[test]
    fn the_gpu_share_is_a_percent_or_unknown() {
        let read = gpu();
        eprintln!("GPU {read:?}");
        assert!(read.is_none_or(|p| p <= 100));
    }

    #[test]
    fn a_share_is_busy_time_over_all_time_between_two_readings() {
        let t = |busy, total| Ticks { busy, total };
        assert_eq!(busy_share(t(100, 1000), t(150, 1100)), Some(50.));
        assert_eq!(busy_share(t(100, 1000), t(100, 1100)), Some(0.));
        assert_eq!(busy_share(t(100, 1000), t(200, 1100)), Some(100.));
        // Across the counter's end.
        assert_eq!(
            busy_share(t(u32::MAX - 9, u32::MAX - 19), t(15, 80)),
            Some(25.)
        );
        // A clock that stood still says nothing; one that stepped back isn't a huge share.
        assert_eq!(busy_share(t(100, 1000), t(100, 1000)), None);
        assert_eq!(busy_share(t(100, 1000), t(99, 1100)), Some(0.));
    }

    #[test]
    fn mac_ticks_count_all_but_idle_as_busy() {
        // user, system, idle, nice
        assert_eq!(
            load_ticks([10, 20, 60, 5]),
            Ticks {
                busy: 35,
                total: 95
            }
        );
    }

    #[test]
    fn proc_stat_counts_iowait_as_idle_and_guest_once() {
        //                  user nice sys idle io irq sirq steal guest guest_nice
        let text = "cpu  100 10 50 700 40 5 5 10 30 3\ncpu0 1 1 1 1 1 1 1 1 1 1\n";
        assert_eq!(
            stat_ticks(text),
            Some(Ticks {
                busy: 100 + 10 + 50 + 5 + 5 + 10,
                total: 920,
            })
        );
        assert_eq!(stat_ticks("cpu0 1 2 3 4\n"), None);
        assert_eq!(stat_ticks("cpu  x 2 3 4\n"), None);
    }

    #[test]
    fn memory_used_is_what_is_not_available_or_an_apps_wired_and_compressed() {
        let text = "MemTotal:       16000 kB\nMemFree:         1000 kB\n\
                    MemAvailable:    4000 kB\n";
        assert_eq!(
            meminfo(text),
            Some(Memory {
                used: 12000 * 1024,
                total: 16000 * 1024,
            })
        );
        assert_eq!(meminfo("MemTotal: 16 kB\n"), None);
        assert_eq!(pages_used(100, 30, 20, 5), 95);
        assert_eq!(pages_used(10, 30, 20, 5), 25, "purgeable past internal");
    }

    #[test]
    fn pressure_follows_the_kernels_level_and_the_stall_share() {
        let levels = [1, 2, 4].map(level_pressure);
        assert_eq!(
            levels,
            [Pressure::Normal, Pressure::Warning, Pressure::Critical]
        );
        let some = |v: &str| stall_pressure(&format!("some avg10={v} avg60=0.00\n"));
        assert_eq!(some("10.00"), Pressure::Normal);
        assert_eq!(some("10.01"), Pressure::Warning);
        assert_eq!(some("30.00"), Pressure::Warning);
        assert_eq!(some("30.01"), Pressure::Critical);
        assert_eq!(stall_pressure(""), Pressure::Normal);
    }

    #[test]
    fn a_program_is_named_by_its_app_or_its_file() {
        let name = |path| program_name(path);
        let chrome = "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome \
                      Framework.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/\
                      Google Chrome Helper";
        assert_eq!(name(chrome).as_deref(), Some("Google Chrome"));
        assert_eq!(name("/Users/a/.cargo/bin/cargo").as_deref(), Some("cargo"));
        assert_eq!(
            name("/Users/a/.local/share/claude/versions/2.1.3").as_deref(),
            Some("claude")
        );
        assert_eq!(name("rustc").as_deref(), Some("rustc"));
        assert_eq!(name(""), None);
    }

    #[test]
    fn an_exited_childs_time_is_not_counted_twice() {
        let p = |parent, cpu_ns| Seen { parent, cpu_ns };
        // 1 → 2 → 3: 3 had used 500 and 2 700, both gone now, their time (with 40 more) in 1's.
        let before = HashMap::from([(1, p(0, 100)), (2, p(1, 700)), (3, p(2, 500))]);
        let now = HashMap::from([(1, p(0, 100 + 1240)), (9, p(1, 30))]);
        assert_eq!(used_since(&before, &now), HashMap::from([(1, 40), (9, 30)]));
        // One whose parent isn't read (another user's) is left out; nothing goes below zero.
        let before = HashMap::from([(5, p(4, 900)), (6, p(5, 900))]);
        let now = HashMap::from([(5, p(4, 1000))]);
        assert_eq!(used_since(&before, &now), HashMap::from([(5, 0)]));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn the_meter_reads_the_whole_machine() {
        let mut meter = Meter::default();
        let first = meter.read();
        assert_eq!(first.cpu, None);
        let memory = first.memory.unwrap();
        assert!(memory.used > 0 && memory.used < memory.total, "{memory:?}");
        // Ticks are a hundredth of a second, and macOS may answer with a copy under a second old:
        // ask until one was counted.
        let cpu = (0..20)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(300));
                meter.read().cpu
            })
            .unwrap();
        assert!((0. ..=100.).contains(&cpu), "{cpu}");
    }

    /// A shell that waits, runs a busy child to its end, then waits again: the child's CPU time
    /// stays in its terminal's group once it's gone.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_session_counts_its_memory_and_what_its_exited_children_used() {
        use std::io::{BufRead as _, Write as _};
        use std::process::Stdio;

        let script = "read go; sh -c 'i=0; while [ $i -lt 50000 ]; do i=$((i+1)); done'; \
                      echo done; read stop";
        let mut shell = crate::process::spawning(|| {
            std::process::Command::new("/bin/sh")
                .args(["-c", script])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
        })
        .unwrap();
        let pid = shell.id();
        let find = |walk: &Walk, who: Who| walk.eaters.iter().find(|e| e.who == who).cloned();
        let mut processes = Processes::default();
        let first = processes.walk(&[pid]);
        assert!(!first.timed);
        let session = find(&first, Who::Session(pid)).unwrap();
        assert_eq!(session.cpu, 0.);
        assert!(session.memory > 0, "{session:?}");
        // GitViber's (here the test's) own group leaves the terminal out.
        assert!(find(&first, Who::Own).unwrap().memory > 0);
        assert!(
            first
                .eaters
                .iter()
                .any(|e| matches!(e.who, Who::Program(_))),
            "the rest of the machine"
        );
        let before = processes.seen[&pid].cpu_ns;

        let mut to = shell.stdin.take().unwrap();
        to.write_all(b"go\n").unwrap();
        let mut from = std::io::BufReader::new(shell.stdout.take().unwrap());
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        assert_eq!(line, "done\n");
        let second = processes.walk(&[pid]);
        assert!(second.timed);
        // The busy loop is over and its process gone, yet its time is here. CPU time, not the
        // share of the machine: a busy one stretches how long the loop took, not what it used.
        // The loop takes over 100 ms, so unconverted mach ticks, a 41st of it, fail this too.
        let used = processes.seen[&pid].cpu_ns - before;
        assert!(used > 10_000_000, "{used} ns");
        assert!(find(&second, Who::Session(pid)).unwrap().cpu > 0.);
        to.write_all(b"stop\n").unwrap();
        shell.wait().unwrap();
    }

    /// Prints a reading to set beside `top` and `vm_stat`.
    #[test]
    #[ignore]
    fn print_a_reading() {
        let mut meter = Meter::default();
        meter.read();
        std::thread::sleep(std::time::Duration::from_secs(2));
        let load = meter.read();
        eprintln!("{load:?}");
    }

    /// A shell that waits, runs a busy child to its end, then waits again: the child's CPU time
    /// stays in its tree once it's gone.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_tree_counts_its_memory_and_what_its_exited_children_used() {
        use std::io::{BufRead as _, Write as _};
        use std::process::Stdio;

        let script = "read go; sh -c 'i=0; while [ $i -lt 50000 ]; do i=$((i+1)); done'; \
                      echo done; read stop";
        let mut shell = crate::process::spawning(|| {
            std::process::Command::new("/bin/sh")
                .args(["-c", script])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
        })
        .unwrap();
        let pid = shell.id();
        let mut sampler = Sampler::default();
        let first = sampler.sample(&[pid]);
        assert!(!first.timed);
        assert_eq!(first.roots[0].1.cpu, 0.);
        assert!(first.roots[0].1.memory > 0);
        // GitViber's (here the test's) tree holds the shell's.
        assert!(first.total.memory > first.roots[0].1.memory);
        let before = sampler.roots_ns[&pid];

        let mut to = shell.stdin.take().unwrap();
        to.write_all(b"go\n").unwrap();
        let mut from = std::io::BufReader::new(shell.stdout.take().unwrap());
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        assert_eq!(line, "done\n");
        let second = sampler.sample(&[pid]);
        assert!(second.timed);
        // The busy loop is over and its process gone, yet its time is here. CPU time, not the
        // share of the machine: a busy one stretches how long the loop took, not what it used.
        // The loop takes over 100 ms, so unconverted mach ticks, a 41st of it, fail this too.
        let used = sampler.roots_ns[&pid] - before;
        assert!(used > 10_000_000, "{used} ns");
        assert!(
            second.roots[0].1.cpu > 0. && second.total.cpu > 0.,
            "{second:?}"
        );
        to.write_all(b"stop\n").unwrap();
        shell.wait().unwrap();
    }
}

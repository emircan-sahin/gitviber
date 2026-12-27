//! What GitViber and everything under it (its terminals' shells and what they run) use: CPU as a
//! share of the whole machine, memory as the OS counts it, and whether the machine is short of
//! memory; on asking, the whole machine's GPU and a volume's free space. Read of the kernel in
//! one pass, with no subprocesses, so a sample every few seconds costs about a millisecond. It
//! blocks: not for the UI thread.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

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

/// What one process has used: CPU time in all, its reaped children's included (so a short-lived
/// compiler still counts, and a long one isn't counted twice), and its memory now.
#[derive(Clone, Copy, Default)]
struct Spent {
    cpu_ns: u64,
    memory: u64,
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
            tight: memory_pressure(),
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

/// The kernel's own warning or critical level, Activity Monitor's yellow and red.
#[cfg(target_os = "macos")]
fn memory_pressure() -> bool {
    let mut level: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is NUL-ended, and `level` has the `len` bytes given.
    let ok = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&mut level as *mut libc::c_int).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    ok == 0 && level >= 2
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

/// Tasks waited on memory for over a tenth of the last ten seconds (pressure stall information).
#[cfg(target_os = "linux")]
fn memory_pressure() -> bool {
    std::fs::read_to_string("/proc/pressure/memory")
        .ok()
        .and_then(|text| stalled(&text))
        .is_some_and(|percent| percent > 10.)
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
fn memory_pressure() -> bool {
    false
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

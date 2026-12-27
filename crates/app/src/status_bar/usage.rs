//! The status bar's resource use: the CPU and memory of GitViber and what runs in its terminals,
//! the tooltip naming the sessions using the most and the whole machine's GPU, then the free
//! space of the open project's disk. One sampler for every window, running only while a window
//! showing it is the active one.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gitviber_core::usage::{Disk, Reading, SUPPORTED, Sampler, Usage};
use gitviber_terminal::session_shells;
use gitviber_ui::memory::Live;
use gitviber_ui::projects::project_name;
use gitviber_ui::{ActiveAppTheme, UiState};
use gpui_kit::{
    AnyElement, App, AppContext as _, BorrowAppContext as _, Context, Entity, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, div,
    prelude::FluentBuilder as _,
};

/// A change draws the whole window again, so the numbers don't follow faster.
const EVERY: Duration = Duration::from_secs(5);
/// The wait for the second reading, which the first has a CPU share against.
const SOON: Duration = Duration::from_secs(1);
/// The CPU turns the alarm color once it has stayed above this for this long.
const HOT: f32 = 80.;
const HOT_FOR: Duration = Duration::from_secs(30);
/// How far a number moves before the bar follows, in percent and bytes: a redraw costs the whole
/// window, and noise around a boundary ("0%", "1%", "0%") would ask for one every round.
const CPU_STEP: u64 = 2;
const MEMORY_STEP: u64 = 50 << 20;
/// How many sessions the tooltip names.
const NAMED: usize = 4;
const DISK_EVERY: Duration = Duration::from_secs(30);
/// Under either, free space is running out: bytes (10 GB, as the OS counts a disk) and a share.
const DISK_LOW: u64 = 10_000_000_000;
const DISK_LOW_SHARE: u64 = 20;
const BAR_WIDTH: f32 = 36.;

/// What the bar says. Items draw again only when this changes.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    /// None until two readings give a share.
    cpu: Option<String>,
    memory: String,
    hot: bool,
    tight: bool,
}

/// A disk as the bar says it.
#[derive(Clone, Debug, PartialEq)]
struct Room {
    free: String,
    total: String,
    /// Percent, for the bar.
    used: u8,
    low: bool,
}

impl Room {
    fn new(d: Disk) -> Self {
        let used = d.total.saturating_sub(d.free) as f64 / d.total.max(1) as f64 * 100.;
        Room {
            free: disk_size(d.free),
            total: disk_size(d.total),
            used: used.round() as u8,
            low: d.free < DISK_LOW || d.free < d.total / DISK_LOW_SHARE,
        }
    }
}

/// "159 GB", in the thousands of millions a disk is sold and shown in; "9.4 GB" below ten.
fn disk_size(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb < 9.95 {
        format!("{gb:.1} GB")
    } else {
        format!("{gb:.0} GB")
    }
}

/// What the right side shows: a window narrow for its interface scale shortens the disk's words,
/// then drops its bar, then the CPU.
#[derive(Debug, PartialEq)]
struct Fit {
    words: bool,
    bar: bool,
    cpu: bool,
}

/// `scale` is the setting itself: a scaled length is rounded to whole pixels, so dividing by one
/// would take 1.5 for 2. A merge or rebase under way takes room of its own.
fn fit(width: f32, scale: f32, operation: bool) -> Fit {
    let room = width / scale - if operation { 160. } else { 0. };
    Fit {
        words: room >= 900.,
        bar: room >= 820.,
        cpu: room >= 720.,
    }
}

/// A session and what it uses, for the tooltip.
struct Session {
    name: String,
    project: String,
    usage: Usage,
}

#[derive(Default)]
struct Monitor {
    shown: Option<Shown>,
    /// The CPU percent and memory bytes `shown` was written from.
    cpu: Option<u64>,
    memory: Option<u64>,
    /// GitViber's own, its terminals' left out.
    own: Usage,
    /// The heaviest first.
    sessions: Vec<Session>,
    hot_since: Option<Instant>,
    /// The whole machine's, read while the pointer is on the item.
    gpu: Option<u8>,
    gpu_read: Option<Task<()>>,
    /// Each shown project folder's disk, and when it was read; None where it can't be.
    disks: HashMap<PathBuf, (Instant, Option<Room>)>,
    items: Vec<WeakEntity<Item>>,
    task: Option<Task<()>>,
}

struct Shared(Entity<Monitor>);

impl Global for Shared {}

impl Monitor {
    fn shared(cx: &mut App) -> Entity<Monitor> {
        if !cx.has_global::<Shared>() {
            let monitor = cx.new(|_| Monitor::default());
            cx.set_global(Shared(monitor));
        }
        cx.update_global::<Shared, _>(|s, _| s.0.clone())
    }

    fn watched(&mut self, cx: &App) -> bool {
        self.items.retain(|i| i.upgrade().is_some());
        self.items
            .iter()
            .any(|i| i.upgrade().is_some_and(|i| i.read(cx).active))
    }

    /// The folders on screen whose disk hasn't been read for a while.
    fn disks_due(&mut self, cx: &App) -> Vec<PathBuf> {
        self.items.retain(|i| i.upgrade().is_some());
        let shown: Vec<PathBuf> = self
            .items
            .iter()
            .filter_map(|i| i.upgrade()?.read(cx).root.clone())
            .collect();
        self.disks.retain(|path, _| shown.contains(path));
        let mut due: Vec<PathBuf> = shown
            .into_iter()
            .filter(|p| {
                self.disks
                    .get(p)
                    .is_none_or(|(at, _)| at.elapsed() >= DISK_EVERY)
            })
            .collect();
        due.sort();
        due.dedup();
        due
    }

    fn take_disks(&mut self, read: Vec<(PathBuf, Option<Disk>)>, cx: &mut Context<Self>) {
        for (path, disk) in read {
            let room = disk.map(Room::new);
            let changed = self.disks.get(&path).is_none_or(|(_, was)| *was != room);
            self.disks.insert(path, (Instant::now(), room));
            if changed {
                cx.notify();
            }
        }
    }

    /// Starts the rounds, unless they run: two readings a second apart, then one every few
    /// seconds for as long as an active window shows them.
    fn wake(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        self.hot_since = None;
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut sampler = Sampler::default();
            loop {
                let Ok((sessions, due)) =
                    this.update(cx, |m, cx| (session_shells(cx), m.disks_due(cx)))
                else {
                    return;
                };
                let pids: Vec<u32> = sessions.iter().map(|s| s.pid).collect();
                let (next, reading, disks) = cx
                    .background_spawn(async move {
                        let reading = sampler.sample(&pids);
                        (sampler, reading, read_disks(due))
                    })
                    .await;
                sampler = next;
                let timed = reading.timed;
                if this
                    .update(cx, |m, cx| {
                        m.take(reading, sessions, cx);
                        m.take_disks(disks, cx);
                    })
                    .is_err()
                {
                    return;
                }
                cx.background_executor()
                    .timer(if timed { EVERY } else { SOON })
                    .await;
                // The first two readings always happen, so the bar has something to show.
                if timed
                    && !this
                        .update(cx, |m, cx| {
                            let watched = m.watched(cx);
                            if !watched {
                                m.task = None;
                            }
                            watched
                        })
                        .unwrap_or(false)
                {
                    return;
                }
            }
        }));
    }

    fn take(
        &mut self,
        reading: Reading,
        sessions: Vec<gitviber_terminal::SessionShell>,
        cx: &mut Context<Self>,
    ) {
        let projects = cx
            .try_global::<UiState>()
            .map_or(&[][..], |s| s.recent_projects.as_slice());
        let mut own = reading.total;
        let mut named: Vec<Session> = sessions
            .into_iter()
            .zip(&reading.roots)
            .map(|(s, &(_, usage))| {
                own.cpu = (own.cpu - usage.cpu).max(0.);
                own.memory = own.memory.saturating_sub(usage.memory);
                // The saved project its folder is in, the innermost of them.
                let project = projects
                    .iter()
                    .filter(|p| s.dir.starts_with(p))
                    .max_by_key(|p| p.len())
                    .map(|p| project_name(p))
                    .unwrap_or_else(|| project_name(s.dir.to_str().unwrap_or_default()));
                Session {
                    project: project.to_string(),
                    name: s.name,
                    usage,
                }
            })
            .collect();
        // By the number shown, so idle ones order by memory rather than by noise.
        named.sort_by_key(|s| std::cmp::Reverse((s.usage.cpu.round() as u32, s.usage.memory)));
        named.truncate(NAMED);
        self.own = own;
        self.sessions = named;
        let hot = reading.timed && reading.total.cpu > HOT;
        self.hot_since = hot.then(|| self.hot_since.unwrap_or_else(Instant::now));
        let memory = steady(self.memory, reading.total.memory, MEMORY_STEP);
        self.memory = Some(memory);
        // The first reading has no share yet; a restart's keeps what was there until the next.
        if reading.timed {
            let percent = reading.total.cpu.round() as u64;
            self.cpu = Some(steady(self.cpu, percent, CPU_STEP));
        }
        let shown = Shown {
            cpu: self.cpu.map(cpu_text),
            memory: memory_text(memory),
            hot: self.hot_since.is_some_and(|at| at.elapsed() >= HOT_FOR),
            tight: reading.tight,
        };
        if self.shown.as_ref() != Some(&shown) {
            self.shown = Some(shown);
            cx.notify();
        }
    }

    fn tooltip(&self) -> String {
        let line = |name: &str, u: Usage| format!("{name}: {:.0}% · {}", u.cpu, bytes(u.memory));
        let mut lines = vec![line("GitViber", self.own)];
        lines.extend(
            self.sessions
                .iter()
                .map(|s| line(&format!("{} ({})", s.name, s.project), s.usage)),
        );
        if let Some(gpu) = self.gpu {
            let machine = if cfg!(target_os = "macos") {
                "Mac"
            } else {
                "system"
            };
            lines.push(format!("GPU: {gpu}% (whole {machine})"));
        }
        lines.join("\n")
    }

    /// Read when the pointer arrives, well before the tooltip shows.
    fn read_gpu(&mut self, cx: &mut Context<Self>) {
        self.gpu_read = Some(cx.spawn(async move |this, cx| {
            let gpu = cx
                .background_spawn(async { gitviber_core::usage::gpu() })
                .await;
            let _ = this.update(cx, |m, _| m.gpu = gpu);
        }));
    }
}

fn read_disks(paths: Vec<PathBuf>) -> Vec<(PathBuf, Option<Disk>)> {
    paths
        .into_iter()
        .map(|p| {
            let disk = gitviber_core::usage::disk(&p);
            (p, disk)
        })
        .collect()
}

/// `new` once it's a `step` from the number shown, else that one.
fn steady(shown: Option<u64>, new: u64, step: u64) -> u64 {
    match shown {
        Some(shown) if shown.abs_diff(new) < step => shown,
        _ => new,
    }
}

/// "CPU 12% ". This and the two below pad after the number, so it stays by its label and a digit
/// more or less shifts nothing.
fn cpu_text(share: u64) -> String {
    format!("CPU {:<4}", format!("{share}%"))
}

/// "RAM 640 MB ", "RAM 1.4 GB ".
fn memory_text(memory: u64) -> String {
    format!("RAM {:<7}", bytes(memory))
}

/// "159 GB free", or "159 GB" where the words don't fit.
fn free_text(free: &str, words: bool) -> String {
    if words {
        format!("{:<11}", format!("{free} free"))
    } else {
        format!("{free:<6}")
    }
}

fn gigabytes(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

/// "640 MB", "1.4 GB".
fn bytes(bytes: u64) -> String {
    if bytes < 1 << 30 {
        format!("{} MB", bytes >> 20)
    } else {
        format!("{:.1} GB", gigabytes(bytes))
    }
}

/// One window's view of the monitor.
struct Item {
    monitor: Entity<Monitor>,
    active: bool,
    /// The open project's folder.
    root: Option<PathBuf>,
    /// A merge or rebase is under way, which takes room on the right.
    operation: bool,
    _read: Task<()>,
    _subs: Vec<Subscription>,
    _live: Live,
}

impl Item {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let monitor = Monitor::shared(cx);
        let me = cx.weak_entity();
        monitor.update(cx, |m, cx| {
            m.items.push(me);
            m.wake(cx);
        });
        let subs = vec![
            cx.observe(&monitor, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |item: &mut Item, window, cx| {
                item.active = window.is_window_active();
                if item.active {
                    item.monitor.update(cx, |m, cx| m.wake(cx));
                }
            }),
        ];
        Item {
            monitor,
            active: window.is_window_active(),
            root: None,
            operation: false,
            _read: Task::ready(()),
            _subs: subs,
            _live: Live::new("StatusUsage"),
        }
    }

    /// The window's project, read at once when it's another: the rounds would leave the last
    /// one's number up for seconds.
    fn look_at(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.root == root {
            return;
        }
        self.root = root.clone();
        let Some(root) = root else {
            return;
        };
        let monitor = self.monitor.downgrade();
        self._read = cx.spawn(async move |_, cx| {
            let read = cx
                .background_spawn(async move { read_disks(vec![root]) })
                .await;
            let _ = monitor.update(cx, |m, cx| m.take_disks(read, cx));
        });
    }

    fn use_and_memory(&self, shown: Shown, cpu: bool, cx: &App) -> impl IntoElement {
        let conflict = cx.app_theme().conflict;
        let part = |text: String, alarm: bool| {
            div()
                .when(alarm, |d| d.text_color(conflict))
                .child(SharedString::from(text))
        };
        let (hovered, weak) = (self.monitor.downgrade(), self.monitor.downgrade());
        div()
            .id("status-usage")
            .debug_selector(|| "status-usage".into())
            .flex()
            .items_center()
            .gap(cx.app_theme().scaled(8.))
            .h_full()
            .px(cx.app_theme().scaled(6.))
            .children(shown.cpu.filter(|_| cpu).map(|text| part(text, shown.hot)))
            .child(part(shown.memory, shown.tight))
            .on_hover(move |&over, _, cx| {
                if over {
                    let _ = hovered.update(cx, |m, cx| m.read_gpu(cx));
                }
            })
            .tooltip(move |window, cx| {
                let text = weak
                    .upgrade()
                    .map(|m| m.read(cx).tooltip())
                    .unwrap_or_default();
                gpui_kit::component::tooltip::Tooltip::new(text).build(window, cx)
            })
    }
}

fn free_space(room: Room, fit: &Fit, cx: &App) -> impl IntoElement {
    let t = cx.app_theme();
    let (fill, text) = if room.low {
        (t.conflict, t.conflict)
    } else {
        (t.muted_foreground, t.muted_foreground)
    };
    let tip = format!("{} free of {}", room.free, room.total);
    div()
        .id("status-disk")
        .debug_selector(|| "status-disk".into())
        .flex()
        .items_center()
        .gap(t.scaled(6.))
        .h_full()
        .px(t.scaled(6.))
        .text_color(text)
        .when(fit.bar, |d| {
            d.child(
                div()
                    .w(t.scaled(BAR_WIDTH))
                    .h(t.scaled(4.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(t.elevated)
                    .child(
                        div()
                            .h_full()
                            .w(gpui_kit::relative(f32::from(room.used) / 100.))
                            .bg(fill),
                    ),
            )
        })
        .child(free_text(&room.free, fit.words))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
}

impl Render for Item {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.app_theme();
        let code = t.fonts.code.clone();
        let width = f32::from(window.viewport_size().width);
        let fit = fit(width, t.ui_scale, self.operation);
        let monitor = self.monitor.read(cx);
        let shown = monitor.shown.clone();
        let room = self
            .root
            .as_ref()
            .and_then(|r| monitor.disks.get(r)?.1.clone());
        div()
            .flex()
            .items_center()
            .h_full()
            .font_family(code)
            .children(shown.map(|s| self.use_and_memory(s, fit.cpu, cx)))
            .children(room.map(|r| free_space(r, &fit, cx)))
    }
}

/// The status bar's item for the window's project at `root`; None where nothing can be read.
pub(super) fn item(
    root: Option<PathBuf>,
    operation: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    SUPPORTED.then(|| {
        let item = window.use_keyed_state("status-usage", cx, Item::new);
        item.update(cx, |i, cx| {
            i.operation = operation;
            i.look_at(root, cx);
        });
        item.into_any_element()
    })
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AnyWindowHandle, TestAppContext, VisualTestContext};

    use super::*;

    #[test]
    fn memory_reads_in_the_unit_that_fits() {
        assert_eq!(bytes(40 << 20), "40 MB");
        assert_eq!(bytes(3 << 29), "1.5 GB");
    }

    #[test]
    fn numbers_keep_their_width_and_stay_by_their_label() {
        assert_eq!(cpu_text(0), "CPU 0%  ");
        assert_eq!(cpu_text(100), "CPU 100%");
        assert_eq!(memory_text(22 << 20), "RAM 22 MB  ");
        assert_eq!(memory_text(1023 << 20), "RAM 1023 MB");
        assert_eq!(memory_text(3 << 29), "RAM 1.5 GB ");
        assert_eq!(memory_text(12 << 30), "RAM 12.0 GB");
        assert_eq!(free_text("74 GB", true), "74 GB free ");
        assert_eq!(free_text("159 GB", true), "159 GB free");
        assert_eq!(free_text("9.4 GB", false), "9.4 GB");
    }

    #[test]
    fn a_number_that_only_jitters_is_held() {
        assert_eq!(steady(None, 1, CPU_STEP), 1);
        assert_eq!(steady(Some(1), 0, CPU_STEP), 1);
        assert_eq!(steady(Some(1), 3, CPU_STEP), 3);
        assert_eq!(steady(Some(3), 1, CPU_STEP), 1);
        let gb = 1u64 << 30;
        assert_eq!(steady(Some(gb), gb + (49 << 20), MEMORY_STEP), gb);
        assert_eq!(
            steady(Some(gb), gb - (50 << 20), MEMORY_STEP),
            gb - (50 << 20)
        );
    }

    #[test]
    fn disk_sizes_are_decimal_with_a_decimal_below_ten() {
        assert_eq!(disk_size(159_400_000_000), "159 GB");
        assert_eq!(disk_size(10_000_000_000), "10 GB");
        assert_eq!(disk_size(9_960_000_000), "10 GB");
        assert_eq!(disk_size(9_440_000_000), "9.4 GB");
        assert_eq!(disk_size(0), "0.0 GB");
    }

    #[test]
    fn a_disk_is_low_below_ten_gigabytes_or_a_twentieth() {
        let low = |free: u64, total: u64| Room::new(Disk { free, total }).low;
        let gb = 1_000_000_000;
        assert!(!low(159 * gb, 460 * gb));
        // Under 10 GB, however big the share.
        assert!(low(9 * gb, 20 * gb));
        assert!(!low(10 * gb, 20 * gb));
        // Under 5%, however many bytes.
        assert!(low(49 * gb, 1000 * gb));
        assert!(!low(50 * gb, 1000 * gb));
        let room = Room::new(Disk {
            free: 115 * gb,
            total: 460 * gb,
        });
        assert_eq!((room.used, room.free.as_str()), (75, "115 GB"));
    }

    #[test]
    fn a_narrowing_window_drops_the_words_then_the_bar_then_the_cpu() {
        let all = |words, bar, cpu| Fit { words, bar, cpu };
        let at_one = |width| fit(width, 1., false);
        assert_eq!(at_one(900.), all(true, true, true));
        assert_eq!(at_one(899.), all(false, true, true));
        assert_eq!(at_one(819.), all(false, false, true));
        assert_eq!(at_one(719.), all(false, false, false));
        // A wide window stays whole at a larger scale, and a narrow one counts it.
        assert_eq!(fit(1400., 1.5, false), all(true, true, true));
        assert_eq!(fit(900., 1.5, false), all(false, false, false));
        assert_eq!(fit(1000., 1., true), all(false, true, true));
    }

    struct Host(PathBuf);
    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().children(item(Some(self.0.clone()), false, window, cx))
        }
    }

    fn open(root: PathBuf, cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.add_window(|window, cx| {
            let host = cx.new(|_| Host(root));
            gpui_kit::base::Root::new(host, window, cx)
        })
        .into()
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn pass(cx: &mut VisualTestContext, seconds: u64) {
        for _ in 0..seconds {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
    }

    /// The sampler reads while an active window shows the item, stops when none does, starts
    /// again, and a closed window's item goes.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui_kit::test]
    fn it_samples_only_while_an_active_window_shows_it(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("app-usage");
        cx.update(gitviber_ui::init);
        let running = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| Monitor::shared(cx).read(cx).task.is_some())
        };
        let root = std::env::temp_dir();
        let window = open(root.clone(), cx);
        let mut vcx = VisualTestContext::from_window(window, cx);
        vcx.update(|window, _| window.activate_window());
        draw(&mut vcx);
        pass(&mut vcx, 2);
        let shown = vcx.update(|_, cx| Monitor::shared(cx).read(cx).shown.clone());
        let shown = shown.expect("two readings in");
        assert!(shown.cpu.is_some(), "{shown:?}");
        let unit = shown.memory.trim_end().rsplit(' ').next();
        assert!(matches!(unit, Some("MB" | "GB")), "{shown:?}");
        assert!(running(&mut vcx));
        draw(&mut vcx);
        assert!(vcx.debug_bounds("status-usage").is_some());
        assert!(vcx.debug_bounds("status-disk").is_some());

        vcx.deactivate_window();
        pass(&mut vcx, EVERY.as_secs() + 1);
        assert!(!running(&mut vcx), "nothing runs behind another window");
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        assert!(running(&mut vcx));

        let snapshot = vcx.update(|_, cx| cx.leak_detector_snapshot());
        for _ in 0..10 {
            let other = open(root.clone(), &mut vcx.cx);
            let _ = vcx
                .cx
                .update_window(other, |_, window, cx| window.draw(cx).clear(cx));
            vcx.run_until_parked();
            let _ = vcx
                .cx
                .update_window(other, |_, window, _| window.remove_window());
            vcx.run_until_parked();
        }
        vcx.update(|_, cx| cx.assert_no_new_leaks(&snapshot));
    }

    /// A folder whose disk can't be read shows no disk; CPU and memory stay.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui_kit::test]
    fn a_disk_that_cant_be_read_is_hidden(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("app-usage-disk");
        cx.update(gitviber_ui::init);
        let window = open(PathBuf::from("/nonexistent-gitviber/volume"), cx);
        let mut vcx = VisualTestContext::from_window(window, cx);
        draw(&mut vcx);
        pass(&mut vcx, 2);
        draw(&mut vcx);
        assert!(vcx.debug_bounds("status-usage").is_some());
        assert!(vcx.debug_bounds("status-disk").is_none());
    }
}

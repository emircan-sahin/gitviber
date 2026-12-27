//! The status bar's resource use: the whole computer's CPU and memory, grey while fine, then the
//! free space of the open project's disk. The tooltip says what is using the most: apps, and the
//! terminals' sessions by name. One meter for every window: it reads every other second while a
//! window showing it is the active one, every fifth while one is only on screen, and not at all
//! while none is. The walk over all processes runs only while the pointer is on the numbers.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gitviber_core::usage::{
    Disk, Eater, Load, Memory, Meter, Pressure, Processes, SUPPORTED, Walk, Who,
};
use gitviber_terminal::{SessionShell, session_shells};
use gitviber_ui::memory::Live;
use gitviber_ui::projects::project_name;
use gitviber_ui::theme::ThemeId;
use gitviber_ui::{ActiveAppTheme, UiState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, App, AppContext as _, BorrowAppContext as _, Context, Entity, Global, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, div,
    prelude::FluentBuilder as _, rems,
};

/// A new number draws the status bar again; the panels are cached and stay as they are.
const EVERY: Duration = Duration::from_secs(2);
/// The wait while the window is only on screen: beside another app, or behind Settings.
const BEHIND: Duration = Duration::from_secs(5);
/// The wait for the second reading, which the first has a CPU share against. No shorter: macOS
/// hands an app that asks for these counts more than a couple of times a second an old copy.
const SOON: Duration = Duration::from_secs(1);
/// How far a percent moves before the bar follows: noise of a point around a boundary would ask
/// for a redraw every round.
const STEP: u64 = 2;
/// Percents where the CPU and memory turn amber and red; memory also follows what the OS says.
const CPU_AMBER: u8 = 80;
const CPU_RED: u8 = 90;
const MEMORY_AMBER: u8 = 90;
const MEMORY_RED: u8 = 95;
/// Under this share of memory in use macOS's warning stays grey: it fills memory on purpose.
const WARNING_COUNTS: u8 = 75;
/// How many readings in a row take the CPU up to a color, and down from it: a short spike doesn't
/// blink.
const RISE: usize = 3;
const FALL: usize = 2;
/// How many eaters the tooltip names, GitViber aside.
const NAMED: usize = 4;
/// From this share of the machine, what couldn't be read gets a line of its own.
const REST: u8 = 3;
const DISK_EVERY: Duration = Duration::from_secs(30);
/// A disk is filling up from this share, and about full from this or under this many bytes.
const DISK_AMBER: u8 = 85;
const DISK_RED: u8 = 90;
const DISK_LOW: u64 = 10_000_000_000;
const BAR_WIDTH: f32 = 36.;
const TIP_WIDTH: f32 = 260.;

/// How a number looks: grey, amber or red.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    #[default]
    Calm,
    Amber,
    Red,
}

impl Level {
    /// The theme's amber or red; None for grey. The Rose Pine themes' "modified" is a rose too
    /// close to their red, so their gold, "conflict", is the amber there.
    fn color(self, cx: &App) -> Option<Hsla> {
        let t = cx.app_theme();
        match self {
            Level::Calm => None,
            Level::Amber if matches!(t.id, ThemeId::RosePine | ThemeId::RosePineDawn) => {
                Some(t.conflict)
            }
            Level::Amber => Some(t.modified),
            Level::Red => Some(t.removed),
        }
    }
}

fn cpu_level(percent: u8) -> Level {
    match percent {
        CPU_RED.. => Level::Red,
        CPU_AMBER.. => Level::Amber,
        _ => Level::Calm,
    }
}

/// `fills`: the OS keeps memory full on purpose (macOS), so its warning counts only with most of
/// it in use.
fn memory_level(percent: u8, pressure: Pressure, fills: bool) -> Level {
    let warned = pressure == Pressure::Warning && (percent >= WARNING_COUNTS || !fills);
    if pressure == Pressure::Critical || percent >= MEMORY_RED {
        Level::Red
    } else if warned || percent >= MEMORY_AMBER {
        Level::Amber
    } else {
        Level::Calm
    }
}

fn disk_level(used: u8, free: u64) -> Level {
    if used >= DISK_RED || free < DISK_LOW {
        Level::Red
    } else if used >= DISK_AMBER {
        Level::Amber
    } else {
        Level::Calm
    }
}

/// The color after the readings in `recent` (the latest last), from `shown`: up to what the last
/// `RISE` all reached, down to the worst of the last `FALL`.
fn settle(shown: Level, recent: &VecDeque<Level>) -> Level {
    let last = |n| recent.iter().rev().take(n).copied();
    let up = last(RISE).min().filter(|_| recent.len() >= RISE);
    let down = last(FALL).max().filter(|_| recent.len() >= FALL);
    match (up, down) {
        (Some(up), _) if up > shown => up,
        (_, Some(down)) if down < shown => down,
        _ => shown,
    }
}

fn percent(memory: Memory) -> u8 {
    (memory.used as f64 / memory.total.max(1) as f64 * 100.).round() as u8
}

/// What the bar says. Items draw again only when this changes.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    /// None until two readings give a share.
    cpu: Option<u8>,
    memory: Option<u8>,
    cpu_level: Level,
    memory_level: Level,
}

/// A disk as the bar says it.
#[derive(Clone, Debug, PartialEq)]
struct Room {
    free: String,
    total: String,
    /// Percent, for the bar.
    used: u8,
    level: Level,
}

impl Room {
    fn new(d: Disk) -> Self {
        let used = d.total.saturating_sub(d.free) as f64 / d.total.max(1) as f64 * 100.;
        let used = used.round() as u8;
        Room {
            free: disk_size(d.free),
            total: disk_size(d.total),
            used,
            level: disk_level(used, d.free),
        }
    }

    fn tip(&self) -> String {
        format!("{} free of {} · {}% used", self.free, self.total, self.used)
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
    let room = width / scale - if operation { 170. } else { 0. };
    Fit {
        words: room >= 900.,
        bar: room >= 820.,
        cpu: room >= 640.,
    }
}

/// A line of the tooltip's list.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    name: String,
    cpu: u8,
    /// None for what couldn't be read, whose CPU share alone is known.
    memory: Option<u64>,
}

/// A walk's eaters as the tooltip lists them: the heaviest by CPU, then memory, and GitViber
/// whether or not it is among them. Last, what the `machine`'s share has beyond all of them:
/// the system's own processes and other users', which can't be read.
fn rows(
    walk: Vec<Eater>,
    machine: Option<f32>,
    sessions: &[SessionShell],
    projects: &[String],
) -> Vec<Row> {
    let label = |e: &Eater| match &e.who {
        Who::Own => "GitViber".to_string(),
        Who::Program(name) => name.clone(),
        Who::Session(pid) => {
            let Some(s) = sessions.iter().find(|s| s.pid == *pid) else {
                return e.name.clone();
            };
            // The saved project its folder is in, the innermost of them.
            let project = projects
                .iter()
                .filter(|p| s.dir.starts_with(p))
                .max_by_key(|p| p.len())
                .map(|p| project_name(p))
                .unwrap_or_else(|| project_name(s.dir.to_str().unwrap_or_default()));
            if s.name == e.name {
                format!("{} ({project})", e.name)
            } else {
                format!("{} ({project}, {})", e.name, s.name)
            }
        }
    };
    let rest = machine.map_or(0, |m| {
        (m - walk.iter().map(|e| e.cpu).sum::<f32>()).round() as u8
    });
    let mut all: Vec<(bool, Row)> = walk
        .iter()
        .map(|e| {
            let row = Row {
                name: label(e),
                cpu: e.cpu.round() as u8,
                memory: Some(e.memory),
            };
            (e.who == Who::Own, row)
        })
        .collect();
    // By the number shown, so idle ones order by memory rather than by noise.
    all.sort_by(|(_, a), (_, b)| {
        (b.cpu, b.memory)
            .cmp(&(a.cpu, a.memory))
            .then_with(|| a.name.cmp(&b.name))
    });
    let rest = (rest >= REST).then(|| Row {
        name: "System and other users".into(),
        cpu: rest,
        memory: None,
    });
    all.into_iter()
        .enumerate()
        .filter(|(i, (own, _))| *i < NAMED || *own)
        .map(|(_, (_, row))| row)
        .chain(rest)
        .collect()
}

#[derive(Default)]
struct Monitor {
    shown: Option<Shown>,
    /// The percents `shown` was written from.
    cpu: Option<u64>,
    memory: Option<u64>,
    /// The last few readings' CPU colors, and the one they settled on.
    recent: VecDeque<Level>,
    cpu_level: Level,
    /// The last reading's memory, for the tooltip's bytes.
    bytes: Option<Memory>,
    /// Each shown project folder's disk, and when it was read; None where it can't be.
    disks: HashMap<PathBuf, (Instant, Option<Room>)>,
    items: Vec<WeakEntity<Item>>,
    meter: Arc<Mutex<Meter>>,
    task: Option<Task<()>>,
    /// The task is in its long wait, which a window coming to the front cuts short.
    behind: bool,
    /// How many readings the rounds took.
    #[cfg(test)]
    read: u32,
    /// The walks over all processes, while the pointer is on the numbers.
    walk: Option<Task<()>>,
    /// The heaviest of the last walk; None until one has CPU shares.
    top: Option<Vec<Row>>,
    gpu: Option<u8>,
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

    /// How long until the next reading; None with no window on screen to show it, minimized and
    /// covered ones not being.
    fn pace(&mut self, cx: &App) -> Option<Duration> {
        self.items.retain(|i| i.upgrade().is_some());
        let mut pace = None;
        for item in self.items.iter().filter_map(WeakEntity::upgrade) {
            let item = item.read(cx);
            if item.active {
                return Some(EVERY);
            }
            if item.visible {
                pace = Some(BEHIND);
            }
        }
        pace
    }

    fn watched(&mut self, cx: &App) -> bool {
        self.pace(cx) == Some(EVERY)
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

    /// Starts the rounds, unless they run.
    fn wake(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        // The color stays with its number; the readings before the pause don't count towards
        // the next one, and neither does the time it lasted.
        self.recent.clear();
        self.meter = Arc::default();
        self.rounds(cx);
    }

    /// A window showing the numbers came to the front: they are read at once if the next
    /// reading was a long wait away.
    fn front(&mut self, cx: &mut Context<Self>) {
        if self.behind {
            self.task = None;
            self.rounds(cx);
        } else {
            self.wake(cx);
        }
    }

    /// Reads, waits as `pace` says and reads again, until no window on screen shows the numbers.
    fn rounds(&mut self, cx: &mut Context<Self>) {
        self.behind = false;
        let meter = self.meter.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut read = 0u32;
            loop {
                let Ok(due) = this.update(cx, |m, cx| m.disks_due(cx)) else {
                    return;
                };
                let meter = meter.clone();
                let (load, disks) = cx
                    .background_spawn(async move {
                        let load = meter.lock().unwrap_or_else(|e| e.into_inner()).read();
                        (load, read_disks(due))
                    })
                    .await;
                read = read.saturating_add(1);
                let Ok(wait) = this.update(cx, |m, cx| {
                    #[cfg(test)]
                    {
                        m.read += 1;
                    }
                    m.take(load, cx);
                    m.take_disks(disks, cx);
                    // The second follows soon where the first had nothing to compare with.
                    let wait = match load.cpu {
                        None if read == 1 => SOON,
                        _ => m.pace(cx).unwrap_or(EVERY),
                    };
                    m.behind = wait == BEHIND;
                    wait
                }) else {
                    return;
                };
                cx.background_executor().timer(wait).await;
                // The first two readings always happen, so the bar has something to show.
                if read > 1
                    && !this
                        .update(cx, |m, cx| {
                            let shown = m.pace(cx).is_some();
                            if !shown {
                                m.task = None;
                            }
                            shown
                        })
                        .unwrap_or(false)
                {
                    return;
                }
            }
        }));
    }

    fn take(&mut self, load: Load, cx: &mut Context<Self>) {
        // The first reading has no share yet; a restart's keeps what was there until the next.
        if let Some(cpu) = load.cpu {
            let cpu = steady(self.cpu, cpu.round() as u64, STEP);
            self.cpu = Some(cpu);
            self.recent.push_back(cpu_level(cpu as u8));
            if self.recent.len() > RISE {
                self.recent.pop_front();
            }
            self.cpu_level = settle(self.cpu_level, &self.recent);
        }
        self.bytes = load.memory;
        self.memory = load
            .memory
            .map(|m| steady(self.memory, u64::from(percent(m)), STEP));
        let shown = Shown {
            cpu: self.cpu.map(|c| c as u8),
            memory: self.memory.map(|m| m as u8),
            cpu_level: self.cpu_level,
            memory_level: self.memory.map_or(Level::Calm, |m| {
                memory_level(m as u8, load.pressure, cfg!(target_os = "macos"))
            }),
        };
        if self.shown.as_ref() != Some(&shown) {
            self.shown = Some(shown);
            cx.notify();
        }
    }

    /// The pointer came to the numbers or left them: the tooltip is about to show, or is gone.
    fn hover(&mut self, over: bool, cx: &mut Context<Self>) {
        if !over {
            self.walk = None;
            self.top = None;
            return;
        }
        if self.walk.is_some() {
            return;
        }
        self.walk = Some(cx.spawn(async move |this, cx| {
            let mut processes = Processes::default();
            let mut walked = 0u32;
            loop {
                let Ok(sessions) = this.update(cx, |_, cx| session_shells(cx)) else {
                    return;
                };
                let pids: Vec<u32> = sessions.iter().map(|s| s.pid).collect();
                let (next, walk, gpu) = cx
                    .background_spawn(async move {
                        let walk = processes.walk(&pids);
                        (processes, walk, gitviber_core::usage::gpu())
                    })
                    .await;
                processes = next;
                walked = walked.saturating_add(1);
                if this
                    .update(cx, |m, cx| m.take_walk(walk, gpu, &sessions, cx))
                    .is_err()
                {
                    return;
                }
                cx.background_executor()
                    .timer(if walked == 1 { SOON } else { EVERY })
                    .await;
                // Behind another window the tooltip keeps what it had, and nothing is walked;
                // the first two walks happen anyway, or it would have no list at all.
                if walked == 1 {
                    continue;
                }
                loop {
                    let Ok((watched, gone)) =
                        this.update(cx, |m, cx| (m.watched(cx), m.items.is_empty()))
                    else {
                        return;
                    };
                    if gone {
                        return;
                    }
                    if watched {
                        break;
                    }
                    cx.background_executor().timer(EVERY).await;
                }
            }
        }));
    }

    fn take_walk(
        &mut self,
        walk: Walk,
        gpu: Option<u8>,
        sessions: &[SessionShell],
        cx: &mut Context<Self>,
    ) {
        let projects = cx
            .try_global::<UiState>()
            .map_or(&[][..], |s| s.recent_projects.as_slice());
        self.top = walk
            .timed
            .then(|| rows(walk.eaters, walk.cpu, sessions, projects));
        self.gpu = gpu;
        cx.notify();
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

/// "12% ". This and the one below pad after the number, so it stays by its label and a digit
/// more or less shifts nothing.
fn share_text(share: u8) -> String {
    format!("{:<4}", format!("{share}%"))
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

/// The tooltip's first line: "CPU 96% · RAM 14.1 of 16 GB · GPU 12%".
fn summary(cpu: Option<u8>, memory: Option<Memory>, gpu: Option<u8>) -> String {
    let cpu = cpu.map(|c| format!("CPU {c}%"));
    let memory = memory.map(|m| {
        let (used, total) = (gigabytes(m.used), gigabytes(m.total));
        format!("RAM {used:.1} of {total:.0} GB")
    });
    let gpu = gpu.map(|g| format!("GPU {g}%"));
    [cpu, memory, gpu]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// What the colors mean, in words: color is not the only sign.
fn warnings(shown: &Shown) -> Vec<(&'static str, Level)> {
    [
        ("The CPU is very busy.", shown.cpu_level),
        ("Memory is running short.", shown.memory_level),
    ]
    .into_iter()
    .filter(|(_, level)| *level != Level::Calm)
    .collect()
}

/// The numbers' tooltip, drawn again with each walk while it shows.
fn tip(monitor: &Monitor, cx: &App) -> AnyElement {
    let t = cx.app_theme();
    let line = |row: &Row| {
        div()
            .flex()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .w(t.scaled(34.))
                    .child(format!("{}%", row.cpu)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .w(t.scaled(54.))
                    .children(row.memory.map(bytes)),
            )
    };
    let shown = monitor.shown.as_ref();
    div()
        .debug_selector(|| "usage-tip".into())
        .flex()
        .flex_col()
        .w(t.scaled(TIP_WIDTH))
        .py_0p5()
        .text_size(rems(0.71875))
        .child(summary(
            shown.and_then(|s| s.cpu),
            monitor.bytes,
            monitor.gpu,
        ))
        .children(
            shown
                .map(warnings)
                .unwrap_or_default()
                .into_iter()
                .map(|(words, level)| {
                    div()
                        .when_some(level.color(cx), |d, c| d.text_color(c))
                        .child(words)
                }),
        )
        .child(
            div()
                .mt_2()
                .text_color(t.muted_foreground)
                .child("Using the most"),
        )
        .map(|d| match &monitor.top {
            Some(top) => d.children(top.iter().map(line)),
            None => d.child(div().text_color(t.muted_foreground).child("Reading…")),
        })
        .into_any_element()
}

/// One window's view of the monitor.
struct Item {
    monitor: Entity<Monitor>,
    active: bool,
    /// The window is on screen: not minimized, hidden or fully covered.
    visible: bool,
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
                    item.monitor.update(cx, |m, cx| m.front(cx));
                }
            }),
            cx.observe_window_visibility(window, |item: &mut Item, visibility, _, cx| {
                item.visible = visibility.is_visible();
                if item.visible {
                    item.monitor.update(cx, |m, cx| m.wake(cx));
                }
            }),
        ];
        Item {
            monitor,
            active: window.is_window_active(),
            visible: window.is_visible(),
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
        let t = cx.app_theme();
        // The label quieter than the number, which is read first; amber or red says look.
        let part = |label: &'static str, value: u8, level: Level| {
            div()
                .flex()
                .items_center()
                .gap(t.scaled(5.))
                .child(div().text_color(t.subtle).child(label))
                .child(
                    div()
                        .text_color(level.color(cx).unwrap_or(t.foreground))
                        .child(SharedString::from(share_text(value))),
                )
        };
        let (hovered, weak) = (self.monitor.downgrade(), self.monitor.downgrade());
        div()
            .id("status-usage")
            .debug_selector(|| "status-usage".into())
            .flex()
            .items_center()
            .gap(t.scaled(8.))
            .h_full()
            .px(t.scaled(6.))
            .children(
                shown
                    .cpu
                    .filter(|_| cpu)
                    .map(|v| part("CPU", v, shown.cpu_level)),
            )
            .children(shown.memory.map(|v| part("RAM", v, shown.memory_level)))
            .on_hover(move |&over, _, cx| {
                let _ = hovered.update(cx, |m, cx| m.hover(over, cx));
            })
            .tooltip(move |window, cx| {
                let weak = weak.clone();
                Tooltip::element(move |_, cx| match weak.upgrade() {
                    Some(m) => tip(m.read(cx), cx),
                    None => div().into_any_element(),
                })
                .build(window, cx)
            })
    }
}

fn free_space(room: Room, fit: &Fit, cx: &App) -> impl IntoElement {
    let t = cx.app_theme();
    let level = room.level.color(cx);
    let fill = level.unwrap_or(t.muted_foreground);
    let tip = room.tip();
    let filling = room.level != Level::Calm;
    div()
        .id("status-disk")
        .debug_selector(|| "status-disk".into())
        .flex()
        .items_center()
        .gap(t.scaled(6.))
        .h_full()
        .px(t.scaled(6.))
        .text_color(level.unwrap_or(t.foreground))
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
            let text = if filling {
                format!("{tip}\nDisk is filling up.")
            } else {
                tip.clone()
            };
            Tooltip::new(text).build(window, cx)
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

/// The status bar's item for the window's project at `root`, and whether it has anything to say
/// yet; None where nothing can be read.
pub(super) fn item(
    root: Option<PathBuf>,
    operation: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<(AnyElement, bool)> {
    SUPPORTED.then(|| {
        let item = window.use_keyed_state("status-usage", cx, Item::new);
        item.update(cx, |i, cx| {
            i.operation = operation;
            i.look_at(root, cx);
        });
        let filled = {
            let item = item.read(cx);
            let monitor = item.monitor.read(cx);
            let disk = |root| monitor.disks.get(root)?.1.as_ref();
            monitor.shown.is_some() || item.root.as_ref().and_then(disk).is_some()
        };
        (item.into_any_element(), filled)
    })
}

/// A reading as if taken: what the bar does with a new number.
#[cfg(test)]
pub(crate) fn take_for_test(cpu: f32, cx: &mut App) {
    let load = Load {
        cpu: Some(cpu),
        memory: Some(Memory {
            used: 1 << 30,
            total: 2 << 30,
        }),
        pressure: Pressure::Normal,
    };
    Monitor::shared(cx).update(cx, |m, cx| m.take(load, cx));
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        AnyWindowHandle, Modifiers, TestAppContext, VisualTestContext, WindowVisibility, px,
    };

    use super::*;

    #[test]
    fn memory_reads_in_the_unit_that_fits() {
        assert_eq!(bytes(40 << 20), "40 MB");
        assert_eq!(bytes(3 << 29), "1.5 GB");
        let all = Memory {
            used: (14 << 30) + (1 << 27),
            total: 16 << 30,
        };
        assert_eq!(percent(all), 88);
        assert_eq!(
            summary(Some(96), Some(all), Some(12)),
            "CPU 96% · RAM 14.1 of 16 GB · GPU 12%"
        );
        assert_eq!(summary(None, Some(all), None), "RAM 14.1 of 16 GB");
    }

    #[test]
    fn numbers_keep_their_width_and_stay_by_their_label() {
        assert_eq!(share_text(0), "0%  ");
        assert_eq!(share_text(100), "100%");
        assert_eq!(free_text("74 GB", true), "74 GB free ");
        assert_eq!(free_text("159 GB", true), "159 GB free");
        assert_eq!(free_text("9.4 GB", false), "9.4 GB");
    }

    #[test]
    fn a_number_that_only_jitters_is_held() {
        assert_eq!(steady(None, 1, STEP), 1);
        assert_eq!(steady(Some(1), 0, STEP), 1);
        assert_eq!(steady(Some(1), 3, STEP), 3);
        assert_eq!(steady(Some(3), 1, STEP), 1);
        assert_eq!(steady(Some(99), 100, STEP), 99);
    }

    #[test]
    fn cpu_turns_amber_at_80_and_red_at_90() {
        let at = [79, 80, 89, 90, 100].map(cpu_level);
        use Level::{Amber, Calm, Red};
        assert_eq!(at, [Calm, Amber, Amber, Red, Red]);
    }

    /// The color after each of `readings`, from grey.
    fn colors(readings: &[u8]) -> Vec<Level> {
        let (mut shown, mut recent) = (Level::Calm, VecDeque::new());
        readings
            .iter()
            .map(|&r| {
                recent.push_back(cpu_level(r));
                if recent.len() > RISE {
                    recent.pop_front();
                }
                shown = settle(shown, &recent);
                shown
            })
            .collect()
    }

    #[test]
    fn a_color_comes_after_three_readings_and_goes_after_two() {
        use Level::{Amber, Calm, Red};
        // A spike of two readings doesn't blink.
        assert_eq!(colors(&[100, 100, 10, 100, 100]), [Calm; 5]);
        assert_eq!(colors(&[100, 100, 100]), [Calm, Calm, Red]);
        // Three readings only two of which were red are all at least amber.
        assert_eq!(colors(&[85, 95, 95, 95]), [Calm, Calm, Amber, Red]);
        // One reading below keeps it; two take it down to the worse of them.
        assert_eq!(
            colors(&[95, 95, 95, 10, 95, 10, 85, 10, 10]),
            [Calm, Calm, Red, Red, Red, Red, Amber, Amber, Calm]
        );
    }

    #[test]
    fn memory_follows_the_os_and_how_full_it_is() {
        use Level::{Amber, Calm, Red};
        use Pressure::{Critical, Normal, Warning};
        let mac = |p, o| memory_level(p, o, true);
        assert_eq!(mac(89, Normal), Calm);
        assert_eq!(mac(90, Normal), Amber);
        assert_eq!(mac(94, Normal), Amber);
        assert_eq!(mac(95, Normal), Red);
        // macOS's warning with little in use stays grey; its critical never does.
        assert_eq!(mac(74, Warning), Calm);
        assert_eq!(mac(75, Warning), Amber);
        assert_eq!(mac(10, Critical), Red);
        // Linux's stall is a stall however much is free.
        assert_eq!(memory_level(10, Warning, false), Amber);
    }

    #[test]
    fn a_disk_turns_amber_at_85_percent_and_red_at_90_or_under_10_gb() {
        use Level::{Amber, Calm, Red};
        let gb = 1_000_000_000;
        let level = |free: u64, total: u64| Room::new(Disk { free, total }).level;
        assert_eq!(level(160 * gb, 1000 * gb), Calm);
        assert_eq!(level(156 * gb, 1000 * gb), Calm, "84%");
        assert_eq!(level(150 * gb, 1000 * gb), Amber, "85%");
        assert_eq!(level(106 * gb, 1000 * gb), Amber, "89%");
        assert_eq!(level(100 * gb, 1000 * gb), Red, "90%");
        assert_eq!(level(10 * gb, 40 * gb), Calm, "75%, 10 GB");
        assert_eq!(level(9 * gb, 40 * gb), Red, "under 10 GB");
        let room = Room::new(Disk {
            free: 71 * gb,
            total: 460 * gb,
        });
        assert_eq!(room.tip(), "71 GB free of 460 GB · 85% used");
    }

    #[test]
    fn warnings_are_said_in_words_and_only_when_colored() {
        let shown = |cpu_level, memory_level| Shown {
            cpu: Some(1),
            memory: Some(1),
            cpu_level,
            memory_level,
        };
        assert!(warnings(&shown(Level::Calm, Level::Calm)).is_empty());
        assert_eq!(
            warnings(&shown(Level::Calm, Level::Amber)),
            [("Memory is running short.", Level::Amber)]
        );
        assert_eq!(warnings(&shown(Level::Red, Level::Red)).len(), 2);
    }

    #[test]
    fn the_list_is_the_four_heaviest_and_gitviber_named_as_sessions_are() {
        let eater = |who: Who, name: &str, cpu: f32, memory: u64| Eater {
            who,
            name: name.into(),
            cpu,
            memory,
        };
        let program = |n: &str, cpu, memory| eater(Who::Program(n.into()), n, cpu, memory);
        let sessions = [SessionShell {
            pid: 7,
            name: "Terminal 3".into(),
            dir: "/w/git_viber/crates".into(),
        }];
        let projects = ["/w/git_viber".to_string()];
        let walk = vec![
            eater(Who::Own, "gitviber", 1., 180),
            program("Google Chrome", 9.4, 3000),
            program("idle big", 0.2, 900),
            program("idle small", 0.4, 100),
            program("WindowServer", 9.4, 500),
            eater(Who::Session(7), "cargo", 71.2, 2000),
        ];
        let listed = rows(walk, None, &sessions, &projects);
        let names: Vec<&str> = listed.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "cargo (git_viber, Terminal 3)",
                "Google Chrome",
                "WindowServer",
                // 0.2% and 0.4% are both the 0% shown: the bigger comes first. 1% is above them,
                // so GitViber is the fourth here.
                "GitViber",
            ]
        );
        assert_eq!(listed[0].cpu, 71);

        // Not among the four, it's still listed, after them.
        let walk = (0..6)
            .map(|i| program(&format!("p{i}"), 10., i))
            .chain([eater(Who::Own, "gitviber", 0., 1)])
            .collect();
        let listed = rows(walk, None, &[], &[]);
        let names: Vec<&str> = listed.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["p5", "p4", "p3", "p2", "GitViber"]);
        // A session whose program is its name isn't said twice.
        let walk = vec![eater(Who::Session(7), "Terminal 3", 1., 1)];
        assert_eq!(
            rows(walk, None, &sessions, &projects)[0].name,
            "Terminal 3 (git_viber)"
        );
    }

    #[test]
    fn what_cannot_be_read_has_a_line_of_its_own_from_3_percent() {
        let walk = || {
            (0..6)
                .map(|i| Eater {
                    who: Who::Program(format!("p{i}")),
                    name: format!("p{i}"),
                    cpu: 2.,
                    memory: i,
                })
                .collect::<Vec<_>>()
        };
        // All six are taken off the machine's share, not the four listed alone, and the line is
        // beyond the four.
        let listed = rows(walk(), Some(95.), &[], &[]);
        assert_eq!(listed.len(), NAMED + 1);
        let rest = &listed[NAMED];
        assert_eq!(rest.name, "System and other users");
        assert_eq!((rest.cpu, rest.memory), (83, None));
        assert_eq!(rows(walk(), Some(15.), &[], &[]).len(), NAMED + 1, "3%");
        assert_eq!(rows(walk(), Some(14.), &[], &[]).len(), NAMED, "2%");
        // A share under the sum, the two readings not being one instant's, is nothing.
        assert_eq!(rows(walk(), Some(5.), &[], &[]).len(), NAMED);
        assert_eq!(rows(walk(), None, &[], &[]).len(), NAMED);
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
    fn a_narrowing_window_drops_the_words_then_the_bar_then_the_cpu() {
        let all = |words, bar, cpu| Fit { words, bar, cpu };
        let at_one = |width| fit(width, 1., false);
        assert_eq!(at_one(900.), all(true, true, true));
        assert_eq!(at_one(899.), all(false, true, true));
        assert_eq!(at_one(819.), all(false, false, true));
        assert_eq!(at_one(700.), all(false, false, true));
        assert_eq!(at_one(639.), all(false, false, false));
        // A wide window stays whole at a larger scale, and a narrow one counts it.
        assert_eq!(fit(1400., 1.5, false), all(true, true, true));
        assert_eq!(fit(900., 1.5, false), all(false, false, false));
        assert_eq!(fit(1000., 1., true), all(false, true, true));
    }

    struct Host(PathBuf);
    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().children(item(Some(self.0.clone()), false, window, cx).map(|i| i.0))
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

    /// The sampler reads every other second while an active window shows the item, every fifth
    /// while one is only on screen, not at all while none is; and a closed window's item goes.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui_kit::test]
    fn it_samples_as_often_as_its_window_is_looked_at(cx: &mut TestAppContext) {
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
        // The ticks and their cache go by the machine's own clock: a round or two more, until
        // one counted something.
        let shown = (0..10)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(300));
                pass(&mut vcx, 2);
                let shown = vcx.update(|_, cx| Monitor::shared(cx).read(cx).shown.clone());
                shown.filter(|s| s.cpu.is_some())
            })
            .expect("two readings in");
        assert!(shown.memory.is_some_and(|m| m > 0 && m <= 100), "{shown:?}");
        assert!(running(&mut vcx));
        draw(&mut vcx);
        assert!(vcx.debug_bounds("status-usage").is_some());
        assert!(vcx.debug_bounds("status-disk").is_some());

        let read =
            |cx: &mut VisualTestContext| cx.update(|_, cx| Monitor::shared(cx).read(cx).read);
        // The readings in ten seconds, once the wait already under way is over.
        let in_ten = |cx: &mut VisualTestContext| {
            pass(cx, BEHIND.as_secs() + 1);
            let before = read(cx);
            pass(cx, 10);
            read(cx) - before
        };
        assert_eq!(in_ten(&mut vcx), 5);
        vcx.deactivate_window();
        assert_eq!(in_ten(&mut vcx), 2, "beside another app");
        // Back in front, one at once, whatever was left of the wait.
        let before = read(&mut vcx);
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        assert_eq!(read(&mut vcx) - before, 1);
        assert_eq!(in_ten(&mut vcx), 5);

        vcx.deactivate_window();
        vcx.simulate_visibility_change(WindowVisibility::Hidden);
        assert_eq!(in_ten(&mut vcx), 0, "minimized or covered");
        assert!(!running(&mut vcx));
        vcx.simulate_visibility_change(WindowVisibility::Visible);
        vcx.run_until_parked();
        assert!(running(&mut vcx), "uncovered, not yet in front");
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();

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

    /// A look away doesn't turn a busy CPU's number grey.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui_kit::test]
    fn a_red_cpu_is_still_red_when_the_window_comes_back(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("app-usage-red");
        cx.update(gitviber_ui::init);
        let window = open(std::env::temp_dir(), cx);
        let mut vcx = VisualTestContext::from_window(window, cx);
        vcx.update(|window, _| window.activate_window());
        draw(&mut vcx);
        pass(&mut vcx, 3);
        vcx.deactivate_window();
        vcx.simulate_visibility_change(WindowVisibility::Hidden);
        pass(&mut vcx, BEHIND.as_secs() + 1);
        for _ in 0..RISE {
            vcx.update(|_, cx| take_for_test(97., cx));
        }
        let level = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                Monitor::shared(cx)
                    .read(cx)
                    .shown
                    .as_ref()
                    .unwrap()
                    .cpu_level
            })
        };
        assert_eq!(level(&mut vcx), Level::Red);
        vcx.simulate_visibility_change(WindowVisibility::Visible);
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        assert_eq!(level(&mut vcx), Level::Red);
    }

    /// Every process is walked only while the pointer is on the numbers: then the tooltip lists
    /// them, drawn again with each walk.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui_kit::test]
    fn processes_are_walked_only_under_the_pointer(cx: &mut TestAppContext) {
        gitviber_ui::test_support::config_dir("app-usage-walk");
        cx.update(gitviber_ui::init);
        let window = open(std::env::temp_dir(), cx);
        let mut vcx = VisualTestContext::from_window(window, cx);
        vcx.update(|window, _| window.activate_window());
        draw(&mut vcx);
        pass(&mut vcx, 3);
        // The pointer starts on the item, which this little window puts in its corner.
        let away = gpui_kit::point(px(500.), px(400.));
        vcx.simulate_mouse_move(away, None, Modifiers::default());
        draw(&mut vcx);
        let walking = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| Monitor::shared(cx).read(cx).walk.is_some())
        };
        let listed = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| Monitor::shared(cx).read(cx).top.clone())
        };
        assert!(!walking(&mut vcx));
        let numbers = vcx.debug_bounds("status-usage").unwrap().center();
        vcx.simulate_mouse_move(numbers, None, Modifiers::default());
        draw(&mut vcx);
        assert!(walking(&mut vcx));
        assert_eq!(listed(&mut vcx), None, "no shares from one walk");
        // The walks' own clock is real; the wait between them the test's.
        std::thread::sleep(Duration::from_millis(100));
        pass(&mut vcx, 2);
        draw(&mut vcx);
        let top = listed(&mut vcx).expect("a second walk");
        assert!(top.iter().any(|r| r.name == "GitViber"), "{top:?}");
        assert!(vcx.debug_bounds("usage-tip").is_some(), "the tooltip is up");

        vcx.simulate_mouse_move(away, None, Modifiers::default());
        draw(&mut vcx);
        assert!(!walking(&mut vcx));
        assert_eq!(listed(&mut vcx), None);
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

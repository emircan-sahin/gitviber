use super::*;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::Mutex;

/// How late a run may start and still count as on time: the check is every 30 s.
const LATE: u64 = 90;
/// Of a task's answer kept across a quit.
const MAX_KEPT: usize = 64 * 1024;

// Only app-owned files can authorize a recurring request. Editing a shared role invalidates it.
#[derive(serde::Serialize, serde::Deserialize)]
struct Plan {
    role: String,
    schedule: Schedule,
    last: u64,
    /// When the last scheduled run started.
    #[serde(default)]
    ran: u64,
    /// When the run it stood in for was due, if it was missed; 0 when on time.
    #[serde(default)]
    missed: u64,
}

/// What the app knows of a skill's schedule beside the schedule itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Timing {
    /// The newest period claimed.
    pub last: u64,
    pub ran: u64,
    pub missed: u64,
    /// The file changed since the schedule was saved, so it no longer runs.
    pub paused: bool,
}

/// Whether a period is this process's to run.
#[derive(Debug, PartialEq)]
pub(super) enum Claim {
    Run,
    /// Already claimed, by this window, another or an earlier launch.
    Taken,
    /// The role or its schedule isn't the one that was saved.
    Changed,
}

impl Schedule {
    fn period(&self) -> u64 {
        u64::from(self.minutes) * 60
    }

    pub(super) fn on(&self) -> bool {
        self.minutes != 0 && !self.task.trim().is_empty() && self.start != 0
    }

    /// The newest period that has come due, which runs once however late: periods missed
    /// before it aren't replayed.
    pub(super) fn slot(&self, now: u64) -> Option<(u64, u64)> {
        if !self.on() {
            return None;
        }
        let n = now.checked_sub(self.start)? / self.period();
        (n > 0).then_some((self.start, n))
    }

    pub(super) fn due(&self, n: u64) -> u64 {
        self.start + n * self.period()
    }

    /// When the next period comes due.
    pub(super) fn next(&self, now: u64) -> u64 {
        self.due(now.saturating_sub(self.start) / self.period().max(1) + 1)
    }

    /// When the period still to run was due, if it's overdue.
    pub(super) fn overdue(&self, last: u64, now: u64) -> Option<u64> {
        let (_, n) = self.slot(now)?;
        (n > last && now > self.due(n) + LATE).then(|| self.due(n))
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Kept {
    pub ok: bool,
    pub text: String,
    pub ended: f64,
    pub scheduled: bool,
    pub unread: bool,
}

fn private_file(name: &str, ext: &str) -> PathBuf {
    store::config_dir()
        .join("agent-schedules")
        .join(format!("{name}.{ext}"))
}

fn result_file(name: &str) -> PathBuf {
    store::config_dir()
        .join("agent-results")
        .join(format!("{name}.json"))
}

/// The last answer of a skill's task, to show after a restart. `turn` orders them: one older than
/// what was written already is dropped, and so is one of a skill deleted meanwhile.
pub(super) fn keep_result(name: &str, turn: u64, mut kept: Kept) -> io::Result<()> {
    static WRITTEN: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
    if kept.text.len() > MAX_KEPT {
        let mut end = MAX_KEPT;
        while !kept.text.is_char_boundary(end) {
            end -= 1;
        }
        kept.text.truncate(end);
        kept.text
            .push_str("\n\n[Cut: only the start is kept after a restart.]");
    }
    // Holds deleting off too.
    let _guard = lock(name)?;
    let skill = store::config_dir().join("agents").join(name);
    let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if written.get(name).is_some_and(|last| *last > turn) || !skill.join("SKILL.md").is_file() {
        return Ok(());
    }
    store::write_atomic(&result_file(name), &serde_json::to_string(&kept)?)?;
    written.insert(name.to_string(), turn);
    Ok(())
}

pub(super) fn kept_result(name: &str) -> Option<Kept> {
    let path = result_file(name);
    // Every answer it wrote is well under this, escapes and all.
    if path.metadata().ok()?.len() > 8 * MAX_KEPT as u64 {
        return None;
    }
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn lock(name: &str) -> io::Result<fs::File> {
    let path = private_file(name, "lock");
    fs::create_dir_all(path.parent().unwrap())?;
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

fn read_plan(name: &str) -> io::Result<Option<Plan>> {
    match fs::read_to_string(private_file(name, "json")) {
        Ok(raw) => Ok(Some(serde_json::from_str(&raw)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn write_plan(name: &str, plan: Option<&Plan>) -> io::Result<()> {
    let path = private_file(name, "json");
    match plan {
        Some(p) => store::write_atomic(&path, &serde_json::to_string(p)?),
        None => gone(fs::remove_file(path)),
    }
}

impl Skill {
    pub(super) fn load(path: &Path) -> Option<Self> {
        Self::inspect(path)?.ok().map(|(skill, _)| skill)
    }

    /// The skill in `path` and its schedule's timing, or why it can't be used. None for a path
    /// with no skill file at all.
    pub(super) fn inspect(path: &Path) -> Option<Result<(Self, Timing), String>> {
        let file = path.symlink_metadata().ok()?;
        let folder = path.parent()?.symlink_metadata().ok()?;
        if !folder.is_dir() || !file.is_file() {
            return Some(Err(
                "It's a link: GitViber only loads files of its own.".into()
            ));
        }
        Some(Self::read(path))
    }

    fn read(path: &Path) -> Result<(Self, Timing), String> {
        let raw = fs::read_to_string(path).map_err(|e| format!("Can't read it: {e}"))?;
        let mut skill = Self::parse(&raw)?;
        let mut timing = Timing::default();
        if let Ok(Some(plan)) = read_plan(&skill.name) {
            if plan.role == raw {
                skill.schedule = plan.schedule;
                timing = Timing {
                    last: plan.last,
                    ran: plan.ran,
                    missed: plan.missed,
                    paused: false,
                };
            } else {
                timing.paused = true;
            }
        }
        skill.validate()?;
        Ok((skill, timing))
    }

    pub(super) fn save(&self, original: Option<&Skill>) -> Result<(), String> {
        self.validate()?;
        self.persist(original).map_err(|e| e.to_string())
    }
    fn persist(&self, original: Option<&Skill>) -> io::Result<()> {
        let path = self.path();
        let _guard = lock(&self.name)?;
        if let Some(old) = original {
            if Self::load(&path).as_ref() != Some(old) {
                return Err(io::Error::other(
                    "Agent changed on disk. Reload before saving.",
                ));
            }
        } else if path.parent().unwrap().symlink_metadata().is_ok() {
            return Err(io::Error::other(
                "An agent folder with this name already exists.",
            ));
        }
        let home = gitviber_core::paths::own_home(std::env::home_dir())
            .ok_or_else(|| io::Error::other("No home directory"))?;
        if self.global && is_temporary(&path) {
            return Err(io::Error::other(
                "Other CLIs need a persistent profile. Use a permanent configuration folder or turn that off.",
            ));
        }
        let old = read_plan(&self.name)?;
        let role = self.encode();
        let next = (self.schedule.minutes != 0).then(|| {
            let same = old.as_ref().filter(|p| p.schedule == self.schedule);
            Plan {
                role: role.clone(),
                schedule: self.schedule.clone(),
                last: same.map_or(0, |p| p.last),
                ran: same.map_or(0, |p| p.ran),
                missed: same.map_or(0, |p| p.missed),
            }
        });
        if next.is_some() || old.is_some() {
            write_plan(&self.name, next.as_ref())?
        }
        let saved = if self.global || original.is_some_and(|s| s.global) {
            self.sync_links(&home, &path)
        } else {
            store::write_atomic(&path, &role)
        };
        if saved.is_err() && (next.is_some() || old.is_some()) {
            write_plan(&self.name, old.as_ref())?
        }
        saved
    }

    /// Removes the skill: the links into other CLIs that point at it, its file, its private
    /// schedule and its kept answer. Anything else in its folder stays.
    pub(super) fn delete(&self) -> Result<(), String> {
        let home =
            gitviber_core::paths::own_home(std::env::home_dir()).ok_or("No home directory")?;
        self.delete_from(&home, &self.path())
            .map_err(|e| format!("Couldn't delete the agent: {e}"))
    }

    fn delete_from(&self, home: &Path, path: &Path) -> io::Result<()> {
        let folder = path.parent().unwrap();
        let _guard = lock(&self.name)?;
        if !folder.symlink_metadata()?.is_dir() {
            return Err(io::Error::other(
                "Its folder is a link, so it was left as is.",
            ));
        }
        for dir in [".agents/skills", ".claude/skills"] {
            let link = home.join(dir).join(&self.name);
            if fs::read_link(&link).is_ok_and(|dest| dest == folder) {
                fs::remove_file(link)?;
            }
        }
        write_plan(&self.name, None)?;
        gone(fs::remove_file(path))?;
        // Fails, rightly, when the user put files of their own in it.
        let _ = fs::remove_dir(folder);
        // The lock file stays: another process may be waiting on it, and one made anew would
        // lock nobody out.
        gone(fs::remove_file(result_file(&self.name)))
    }

    // Reserve before starting the CLI. A crash may skip one run but cannot bill the same slot twice.
    pub(super) fn claim(&self, slot: (u64, u64), now: u64) -> io::Result<Claim> {
        let _guard = lock(&self.name)?;
        let Some(mut plan) = read_plan(&self.name)? else {
            return Ok(Claim::Changed);
        };
        if self.schedule != plan.schedule
            || slot.0 != plan.schedule.start
            || Self::load(&self.path()).as_ref() != Some(self)
        {
            return Ok(Claim::Changed);
        }
        if slot.1 <= plan.last {
            return Ok(Claim::Taken);
        }
        let due = self.schedule.due(slot.1);
        plan.missed = if now > due + LATE {
            due
        } else if slot.1 > plan.last + 1 {
            self.schedule.due(slot.1 - 1)
        } else {
            0
        };
        plan.last = slot.1;
        plan.ran = now;
        write_plan(&self.name, Some(&plan))?;
        Ok(Claim::Run)
    }
}

fn is_temporary(path: &Path) -> bool {
    !path.is_absolute()
        || ["/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp"]
            .iter()
            .any(|d| path.starts_with(d))
        || path.starts_with(std::env::temp_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scheduled() -> Skill {
        let mut s = super::super::tests::translator();
        s.global = false;
        s.provider.clear();
        s.model = "private/model".into();
        s.schedule = Schedule {
            minutes: 15,
            start: 100,
            task: "Private request".into(),
        };
        s
    }
    fn answer(text: &str) -> Kept {
        Kept {
            ok: true,
            text: text.into(),
            ended: 1.,
            scheduled: true,
            unread: true,
        }
    }
    /// Each write is a task of its own, and an older one may run last.
    #[test]
    fn an_older_answer_never_replaces_a_newer_one() {
        gitviber_ui::test_support::config_dir("answer-order");
        let s = scheduled();
        s.save(None).unwrap();
        let mut viewed = answer("done");
        viewed.unread = false;
        keep_result(&s.name, 6, viewed).unwrap();
        keep_result(&s.name, 5, answer("done")).unwrap();
        assert!(!kept_result(&s.name).unwrap().unread);
        keep_result(&s.name, 7, answer("next")).unwrap();
        assert_eq!(kept_result(&s.name).unwrap().text, "next");
    }
    #[test]
    fn private_schedule_is_claimed_once_even_after_reload() {
        gitviber_ui::test_support::config_dir("private-schedule");
        let s = scheduled();
        s.save(None).unwrap();
        let role = fs::read_to_string(s.path()).unwrap();
        assert!(!role.contains("Private request"));
        assert_eq!(Skill::load(&s.path()).unwrap(), s);
        assert_eq!(s.claim((100, 1), 1000).unwrap(), Claim::Run);
        assert_eq!(
            Skill::load(&s.path())
                .unwrap()
                .claim((100, 1), 1000)
                .unwrap(),
            Claim::Taken
        );
        let gate = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let attempts: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        gate.wait();
                        s.claim((100, 2), 1900).unwrap()
                    })
                })
                .collect();
            assert_eq!(
                attempts
                    .into_iter()
                    .map(|t| t.join().unwrap())
                    .filter(|won| *won == Claim::Run)
                    .count(),
                1
            );
        });
        let mut off = s.clone();
        off.schedule = Schedule::default();
        off.save(Some(&s)).unwrap();
        assert_eq!(s.claim((100, 3), 2800).unwrap(), Claim::Changed);
        assert!(read_plan(&s.name).unwrap().is_none());
    }
    #[test]
    fn a_missed_stretch_runs_once_and_is_told() {
        gitviber_ui::test_support::config_dir("missed-schedule");
        let s = scheduled();
        s.save(None).unwrap();
        let timing = || Skill::inspect(&s.path()).unwrap().unwrap().1;
        assert_eq!(timing(), Timing::default());
        // Asleep from before the first period until well into the eleventh.
        let now = 100 + 11 * 900 + 300;
        assert_eq!(s.schedule.overdue(0, now), Some(s.schedule.due(11)));
        let slot = s.schedule.slot(now).unwrap();
        assert_eq!(slot, (100, 11));
        assert_eq!(s.claim(slot, now).unwrap(), Claim::Run);
        assert_eq!(
            timing(),
            Timing {
                last: 11,
                ran: now,
                missed: s.schedule.due(11),
                paused: false
            }
        );
        assert_eq!(s.schedule.overdue(11, now), None);
        assert_eq!(s.schedule.next(now), s.schedule.due(12));
        // The next one on time clears the note.
        let next = s.schedule.due(12) + 20;
        assert_eq!(s.claim((100, 12), next).unwrap(), Claim::Run);
        assert_eq!((timing().missed, timing().ran), (0, next));
        // Missed periods with the newest on time still say so.
        let later = s.schedule.due(20) + 5;
        assert_eq!(s.claim((100, 20), later).unwrap(), Claim::Run);
        assert_eq!(timing().missed, s.schedule.due(19));
        // Saving other text keeps what has run; a new task starts over.
        let mut edited = s.clone();
        edited.body = "Other".into();
        edited.save(Some(&s)).unwrap();
        assert_eq!(timing().last, 20);
        let mut again = edited.clone();
        again.schedule.task = "Another".into();
        again.save(Some(&edited)).unwrap();
        assert_eq!(timing().last, 0);
    }
    #[test]
    fn external_role_changes_stop_scheduled_work_and_stale_saves() {
        gitviber_ui::test_support::config_dir("stale-schedule");
        let s = scheduled();
        s.save(None).unwrap();
        fs::write(s.path(), format!("{} changed", s.encode())).unwrap();
        assert_eq!(s.claim((100, 1), 1000).unwrap(), Claim::Changed);
        assert!(s.save(Some(&s)).is_err());
        let (loaded, timing) = Skill::inspect(&s.path()).unwrap().unwrap();
        assert_eq!(loaded.schedule.minutes, 0);
        assert!(timing.paused);
    }
    #[test]
    fn a_file_that_cant_be_used_says_why() {
        let dir = gitviber_ui::test_support::config_dir("broken-agents");
        let why = |name: &str, text: &str| {
            let path = dir.join("agents").join(name).join("SKILL.md");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            Skill::inspect(&path).unwrap().err()
        };
        assert!(
            why("plain", "# My own skill\n")
                .unwrap()
                .contains("GitViber")
        );
        let mut s = super::super::tests::translator();
        s.model = "model; command".into();
        assert!(why("odd", &s.encode()).unwrap().contains("model"));
        // A first-preview file names no provider: its model does.
        let old = "---\nmetadata: {\"name\":\"old\",\"model\":\"gemini-4-neon-low\",\"avatar\":1}\n---\nHi";
        assert_eq!(why("old", old), None);
        let unknown = old.replace("gemini-4-neon-low", "gemini-9");
        assert!(why("unknown", &unknown).unwrap().contains("gemini-9"));
        assert!(Skill::inspect(&dir.join("agents/none/SKILL.md")).is_none());
    }
    #[test]
    fn delete_takes_its_schedule_answer_and_only_its_own_links() {
        let dir = gitviber_ui::test_support::config_dir("delete-agent");
        let s = scheduled();
        s.save(None).unwrap();
        keep_result(&s.name, 1, answer(&"x".repeat(MAX_KEPT + 10))).unwrap();
        assert!(kept_result(&s.name).unwrap().text.len() < MAX_KEPT + 100);
        let home = dir.join("home");
        let owned = home.join(".claude/skills").join(&s.name);
        let others = home.join(".agents/skills").join(&s.name);
        fs::create_dir_all(owned.parent().unwrap()).unwrap();
        fs::create_dir_all(&others).unwrap();
        std::os::unix::fs::symlink(s.path().parent().unwrap(), &owned).unwrap();
        s.delete_from(&home, &s.path()).unwrap();
        assert!(owned.symlink_metadata().is_err());
        assert!(others.is_dir(), "a skill of the user's own stays");
        assert!(!s.path().exists() && !s.path().parent().unwrap().exists());
        assert!(!private_file(&s.name, "json").exists());
        assert!(private_file(&s.name, "lock").exists());
        assert!(kept_result(&s.name).is_none());
        // An answer still on its way to the disk doesn't come back after that.
        keep_result(&s.name, u64::MAX, answer("late")).unwrap();
        assert!(kept_result(&s.name).is_none());
    }
    #[test]
    fn temporary_profile_cannot_publish_global_links() {
        gitviber_ui::test_support::config_dir("no-global");
        let mut s = scheduled();
        s.global = true;
        assert!(s.save(None).unwrap_err().contains("persistent profile"));
    }
}

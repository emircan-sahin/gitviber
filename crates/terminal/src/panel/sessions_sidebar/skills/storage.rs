use super::*;
use std::io;
use std::path::Path;

// Only app-owned files can authorize a recurring request. Editing a shared role invalidates it.
#[derive(serde::Serialize, serde::Deserialize)]
struct Plan {
    role: String,
    schedule: Schedule,
    last: u64,
}

fn private_file(name: &str, ext: &str) -> PathBuf {
    store::config_dir()
        .join("agent-schedules")
        .join(format!("{name}.{ext}"))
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

fn write_plan(name: &str, plan: Option<&Plan>) -> io::Result<()> {
    let path = private_file(name, "json");
    match plan {
        Some(p) => store::write_atomic(&path, &serde_json::to_string(p)?),
        None => match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
    }
}

impl Skill {
    pub(super) fn load(path: &Path) -> Option<Self> {
        if !path.parent()?.symlink_metadata().ok()?.is_dir()
            || !path.symlink_metadata().ok()?.is_file()
        {
            return None;
        }
        let raw = fs::read_to_string(path).ok()?;
        let mut skill = Self::decode(&raw)?;
        if let Ok(Some(plan)) = read_plan(&skill.name)
            && plan.role == raw
        {
            skill.schedule = plan.schedule;
        }
        skill.validate().ok()?;
        Some(skill)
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
                "Global skills need a persistent profile. Use a permanent configuration folder or turn Global off.",
            ));
        }
        let old = read_plan(&self.name)?;
        let role = self.encode();
        let next = (self.schedule.minutes != 0).then(|| Plan {
            role: role.clone(),
            schedule: self.schedule.clone(),
            last: old
                .as_ref()
                .filter(|p| p.schedule == self.schedule)
                .map_or(0, |p| p.last),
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
    // Reserve before starting the CLI. A crash may skip one run but cannot bill the same slot twice.
    pub(super) fn claim(&self, slot: (u64, u64)) -> io::Result<bool> {
        let _guard = lock(&self.name)?;
        let Some(mut plan) = read_plan(&self.name)? else {
            return Ok(false);
        };
        if self.schedule != plan.schedule
            || slot.0 != plan.schedule.start
            || slot.1 <= plan.last
            || Self::load(&self.path()).as_ref() != Some(self)
        {
            return Ok(false);
        }
        plan.last = slot.1;
        write_plan(&self.name, Some(&plan))?;
        Ok(true)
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
    #[test]
    fn private_schedule_is_claimed_once_even_after_reload() {
        gitviber_ui::test_support::config_dir("private-schedule");
        let s = scheduled();
        s.save(None).unwrap();
        let role = fs::read_to_string(s.path()).unwrap();
        assert!(!role.contains("Private request"));
        assert_eq!(Skill::load(&s.path()).unwrap(), s);
        assert!(s.claim((100, 1)).unwrap());
        assert!(!Skill::load(&s.path()).unwrap().claim((100, 1)).unwrap());
        let gate = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let attempts: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        gate.wait();
                        s.claim((100, 2)).unwrap()
                    })
                })
                .collect();
            assert_eq!(
                attempts
                    .into_iter()
                    .map(|t| t.join().unwrap())
                    .filter(|won| *won)
                    .count(),
                1
            );
        });
        let mut off = s.clone();
        off.schedule = Schedule::default();
        off.save(Some(&s)).unwrap();
        assert!(!s.claim((100, 3)).unwrap());
        assert!(read_plan(&s.name).unwrap().is_none());
    }
    #[test]
    fn external_role_changes_stop_scheduled_work_and_stale_saves() {
        gitviber_ui::test_support::config_dir("stale-schedule");
        let s = scheduled();
        s.save(None).unwrap();
        fs::write(s.path(), format!("{} changed", s.encode())).unwrap();
        assert!(!s.claim((100, 1)).unwrap());
        assert!(s.save(Some(&s)).is_err());
        assert_eq!(Skill::load(&s.path()).unwrap().schedule.minutes, 0);
    }
    #[test]
    fn temporary_profile_cannot_publish_global_links() {
        gitviber_ui::test_support::config_dir("no-global");
        let mut s = scheduled();
        s.global = true;
        assert!(s.save(None).unwrap_err().contains("persistent profile"));
    }
}

//! System memory pressure on Linux: hidden tabs park at once, rather than waiting for their
//! timers, mirroring macos/memory.rs. Reads `/proc/meminfo` (MemAvailable / MemTotal) and
//! `/proc/pressure/memory` (Linux PSI, where present). A warning parks agents' sleeping tabs
//! and the user's hidden ones except the last they left; once it's critical, that one goes too.

use super::{agent, begin_park, registry};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::PoisonError;
use std::time::Duration;

/// How often the watcher checks system memory while hidden tabs exist.
const POLL: Duration = Duration::from_secs(10);

/// Available/total fraction below which memory is under warning or critical pressure.
const WARN_AVAILABLE: f64 = 0.15;
const CRITICAL_AVAILABLE: f64 = 0.08;

/// Linux PSI avg10 percentages above which memory is under warning or critical pressure.
const WARN_PSI_SOME: f64 = 20.0;
const CRITICAL_PSI_FULL: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pressure {
    Normal,
    Warn,
    Critical,
}

static WATCHING: AtomicBool = AtomicBool::new(false);

/// Starts the periodic memory pressure watcher while hidden tabs exist; stops itself as soon
/// as no hidden tabs remain so an idle browser has zero periodic timer wakeups.
pub(super) fn watch() {
    let has_hidden = !registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .hidden()
        .is_empty();
    if !has_hidden || WATCHING.swap(true, Ordering::AcqRel) {
        return;
    }
    super::engine::run(|_| {
        glib::timeout_add_local(POLL, || {
            let has_hidden = !registry()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .hidden()
                .is_empty();
            if !has_hidden {
                WATCHING.store(false, Ordering::Release);
                // Re-check after clearing so a hide racing with shutdown re-arms cleanly.
                let raced = !registry()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .hidden()
                    .is_empty();
                if raced {
                    watch();
                }
                return glib::ControlFlow::Break;
            }
            let level = current_pressure();
            if level != Pressure::Normal {
                let critical = level == Pressure::Critical;
                if let Some(app) = crate::installed() {
                    let _ = app.run_on_main_thread(move || {
                        let hidden = registry()
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .hidden();
                        for (id, since) in to_park(hidden, critical, agent::routed) {
                            begin_park(&id, since);
                        }
                    });
                }
            }
            glib::ControlFlow::Continue
        });
    });
}

/// Whether system memory is currently pressed (Warn or Critical): a page that just crashed
/// isn't held back from parking under pressure.
pub(super) fn pressed() -> bool {
    current_pressure() != Pressure::Normal
}

fn current_pressure() -> Pressure {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok();
    let psi = std::fs::read_to_string("/proc/pressure/memory").ok();
    classify(meminfo.as_deref(), psi.as_deref())
}

fn classify(meminfo: Option<&str>, psi: Option<&str>) -> Pressure {
    let by_mem = meminfo
        .and_then(parse_meminfo)
        .map_or(Pressure::Normal, |(avail, total)| {
            if total == 0 {
                return Pressure::Normal;
            }
            let ratio = avail as f64 / total as f64;
            if ratio < CRITICAL_AVAILABLE {
                Pressure::Critical
            } else if ratio < WARN_AVAILABLE {
                Pressure::Warn
            } else {
                Pressure::Normal
            }
        });
    let by_psi = psi
        .and_then(parse_psi)
        .map_or(Pressure::Normal, |(some, full)| {
            if full >= CRITICAL_PSI_FULL {
                Pressure::Critical
            } else if some >= WARN_PSI_SOME {
                Pressure::Warn
            } else {
                Pressure::Normal
            }
        });
    match (by_mem, by_psi) {
        (Pressure::Critical, _) | (_, Pressure::Critical) => Pressure::Critical,
        (Pressure::Warn, _) | (_, Pressure::Warn) => Pressure::Warn,
        _ => Pressure::Normal,
    }
}

/// Parses `(MemAvailable, MemTotal)` in kB from `/proc/meminfo`.
fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let mut total = None;
    let mut avail = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        }
        if total.is_some() && avail.is_some() {
            break;
        }
    }
    Some((avail?, total?))
}

/// Parses `(some avg10, full avg10)` from `/proc/pressure/memory`.
fn parse_psi(text: &str) -> Option<(f64, f64)> {
    let avg10 = |line: &str| {
        line.split_whitespace().find_map(|tok| {
            tok.strip_prefix("avg10=")?
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
        })
    };
    let mut some = 0.0;
    let mut full = 0.0;
    let mut found = false;
    for line in text.lines() {
        if line.starts_with("some ") {
            if let Some(v) = avg10(line) {
                some = v;
                found = true;
            }
        } else if line.starts_with("full ") {
            if let Some(v) = avg10(line) {
                full = v;
                found = true;
            }
        }
    }
    found.then_some((some, full))
}

/// The hidden views (id, hide number) a pressure parks. A user's tab hidden 10 minutes waited
/// for its timer even as one page held 2 GB; the one they left last stays on a warning, as they
/// are the likeliest to go back to it.
fn to_park(
    hidden: Vec<(String, u64)>,
    critical: bool,
    routed: impl Fn(&str) -> bool,
) -> Vec<(String, u64)> {
    let last = hidden
        .iter()
        .filter(|(id, _)| !routed(id))
        .map(|(_, since)| *since)
        .max();
    hidden
        .into_iter()
        .filter(|(id, since)| critical || routed(id) || Some(*since) != last)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warning_parks_all_hidden_tabs_but_the_users_last_and_critical_parks_that_too() {
        let hidden = || {
            vec![
                ("u1".to_string(), 3),
                ("a1".to_string(), 9),
                ("u2".to_string(), 7),
            ]
        };
        let agent = |id: &str| id.starts_with('a');
        let ids = |v: Vec<(String, u64)>| v.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(to_park(hidden(), false, agent)), ["u1", "a1"]);
        assert_eq!(ids(to_park(hidden(), true, agent)), ["u1", "a1", "u2"]);
        assert!(to_park(vec![], false, agent).is_empty());
    }

    #[test]
    fn meminfo_and_psi_classify_pressure_levels() {
        let ok = "MemTotal:       16000000 kB\nMemAvailable:    8000000 kB\n";
        let warn = "MemTotal:       16000000 kB\nMemAvailable:    2000000 kB\n";
        let crit = "MemTotal:       16000000 kB\nMemAvailable:    1000000 kB\n";
        assert_eq!(classify(Some(ok), None), Pressure::Normal);
        assert_eq!(classify(Some(warn), None), Pressure::Warn);
        assert_eq!(classify(Some(crit), None), Pressure::Critical);

        let psi_warn = "some avg10=25.50 avg60=10.00 avg300=5.00 total=100\nfull avg10=1.00 avg60=0.00 avg300=0.00 total=10\n";
        let psi_crit = "some avg10=40.00 avg60=20.00 avg300=5.00 total=100\nfull avg10=12.00 avg60=5.00 avg300=1.00 total=10\n";
        assert_eq!(classify(Some(ok), Some(psi_warn)), Pressure::Warn);
        assert_eq!(classify(Some(ok), Some(psi_crit)), Pressure::Critical);
    }

    #[test]
    fn meminfo_and_psi_handle_malformed_zero_and_missing_inputs() {
        assert_eq!(classify(None, None), Pressure::Normal);
        assert_eq!(
            classify(Some("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None),
            Pressure::Normal
        );
        assert_eq!(
            classify(Some("MemTotal: 1000 kB\n"), None),
            Pressure::Normal
        );
        assert_eq!(
            classify(None, Some("some avg10=NaN\nfull avg10=-5.0\n")),
            Pressure::Normal
        );
        // PSI alone without meminfo still triggers Warn/Critical.
        assert_eq!(
            classify(None, Some("some avg10=20.0 full\nfull avg10=0.0\n")),
            Pressure::Warn
        );
        assert_eq!(
            classify(None, Some("some avg10=5.0\nfull avg10=10.0\n")),
            Pressure::Critical
        );
        // Single hidden user tab stays on Warn, parks on Critical.
        let one_user = vec![("u1".to_string(), 1)];
        assert!(to_park(one_user.clone(), false, |_| false).is_empty());
        assert_eq!(to_park(one_user, true, |_| false).len(), 1);
    }
}

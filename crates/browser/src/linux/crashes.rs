//! A page whose WebContent process ended (crashes.rs): loaded again, its agent told in the
//! pane's next reply, and neither parked nor closed while that reload runs.

use super::{agent, begin_park, memory, page_state, pages, with_page_id};
use crate::crashes::{self, Ended};
use crate::notes;
use gitviber_core::Res;
use std::time::{Duration, Instant};

/// How soon a park held for a reload is tried again.
const RETRY: Duration = Duration::from_secs(2);

/// Maps WPE's `WebKitWebProcessTerminationReason` to the shared reason codes in `crate::crashes`.
pub(super) fn reason_code(reason: u32) -> Option<isize> {
    match reason {
        super::wpe::WEB_PROCESS_CRASHED => Some(3),
        super::wpe::WEB_PROCESS_EXCEEDED_MEMORY_LIMIT => Some(0),
        super::wpe::WEB_PROCESS_TERMINATED_BY_API => Some(2),
        _ => None,
    }
}

/// The web process for page `id` ended: reloaded once, else left stopped on its error.
pub(super) fn ended(id: &str, reason: u32) {
    let why = crashes::reason(reason_code(reason));
    let (num, url, action, app) = {
        let mut list = pages().lock().unwrap();
        let Some(page) = list.get_mut(id) else {
            return;
        };
        let action = page.crashes.ended(why, Instant::now());
        if action == Ended::Nothing {
            return;
        }
        // The page that saw keys go down is gone: release any held keys so later presses aren't
        // refused as already held once the page is back.
        page.held.release_all();
        let url = page.state.url.clone();
        if action == Ended::Stop {
            page.state.failed = Some(crate::Failed {
                url: url.clone(),
                message: crashes::keeps_crashing(why),
            });
            page.state.loading = false;
        }
        (page.num, url, action, crate::installed().cloned())
    };
    let note = match action {
        Ended::Nothing => return,
        Ended::Reload => {
            super::engine::go(num, super::engine::Nav::Reload);
            crashes::reloaded(why)
        }
        Ended::Stop => {
            if let Some(app) = app {
                let state = pages().lock().unwrap().get(id).map(|p| p.state.clone());
                if let Some(state) = state {
                    app.emit("browser-state", state);
                } else {
                    let mut st = page_state(id, super::engine::State::default());
                    st.failed = Some(crate::Failed {
                        url,
                        message: crashes::keeps_crashing(why),
                    });
                    app.emit("browser-state", st);
                }
            }
            crashes::stopped(why)
        }
    };
    if let Some((pty, name)) = agent::pane_of(id) {
        notes::note(pty, Some((id, &name)), note);
    }
}

/// Whether the page's reload after its process ended is still running.
pub(super) fn recovering(id: &str) -> bool {
    pages()
        .lock()
        .unwrap()
        .get(id)
        .is_some_and(|p| p.crashes.recovering(Instant::now(), p.state.loading))
}

/// A park of a page mid-recovery waits for it, tried again shortly: true when held. Not while
/// memory is short, when a page that just ended of it is the one to let go.
pub(super) fn hold_park(id: &str, since: u64) -> bool {
    if !recovering(id) || memory::pressed() {
        return false;
    }
    let id = id.to_string();
    super::engine::after(RETRY, move || {
        if let Some(app) = crate::installed() {
            let _ = app.run_on_main_thread(move || begin_park(&id, since));
        }
    });
    true
}

/// An agent's command on a page left stopped says why, rather than finding nothing.
pub(super) fn check(id: &str) -> Res<()> {
    let stopped = with_page_id(id, |p| p.crashes.stopped().map(str::to_string));
    match stopped.flatten() {
        Some(why) => Err(crashes::try_again(&why)),
        None => Ok(()),
    }
}

/// The user or agent sent the page somewhere: ending after this reloads it again.
pub(super) fn sent(id: &str) {
    if let Some(page) = pages().lock().unwrap().get_mut(id) {
        page.crashes.sent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpe_termination_reasons_map_to_shared_codes() {
        assert_eq!(
            crashes::reason(reason_code(super::super::wpe::WEB_PROCESS_CRASHED)),
            "crashed"
        );
        assert_eq!(
            crashes::reason(reason_code(
                super::super::wpe::WEB_PROCESS_EXCEEDED_MEMORY_LIMIT
            )),
            "out of memory"
        );
        assert_eq!(
            crashes::reason(reason_code(
                super::super::wpe::WEB_PROCESS_TERMINATED_BY_API
            )),
            "ended by the app"
        );
        assert_eq!(
            crashes::reason(reason_code(99)),
            "crashed, or memory ran short"
        );
    }
}

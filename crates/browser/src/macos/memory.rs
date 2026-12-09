//! The system's memory pressure: hidden views park at once, rather than when their timers say.
//! Each is a WebContent process, and a parked one loads again when its tab shows. A warning
//! parks agents' sleeping tabs and the user's hidden ones but the last they left; once it's
//! critical, that one goes too.

use super::{agent, begin_park, VIEWS};
use block2::{DynBlock, RcBlock};
use std::cell::Cell;

/// A dispatch object of libdispatch's, which only its C interface names.
#[repr(C)]
struct Dispatch {
    _private: [u8; 0],
}

/// DISPATCH_MEMORYPRESSURE_WARN and _CRITICAL: not NORMAL, which says it's over.
const WARN: usize = 0x2;
const CRITICAL: usize = 0x4;

extern "C" {
    static _dispatch_main_q: Dispatch;
    static _dispatch_source_type_memorypressure: Dispatch;
    fn dispatch_source_create(
        kind: *const Dispatch,
        handle: usize,
        mask: usize,
        queue: *const Dispatch,
    ) -> *mut Dispatch;
    fn dispatch_source_set_event_handler(source: *mut Dispatch, handler: &DynBlock<dyn Fn()>);
    fn dispatch_resume(object: *mut Dispatch);
    fn dispatch_source_get_data(source: *mut Dispatch) -> usize;
}

thread_local! {
    /// The source, once made: it lives as long as the app.
    static SOURCE: Cell<*mut Dispatch> = const { Cell::new(std::ptr::null_mut()) };
}

/// From the first view on, for the life of the app: on the main queue, where the views are.
pub(super) fn watch() {
    if !SOURCE.get().is_null() {
        return;
    }
    let park = RcBlock::new(|| {
        let critical = unsafe { dispatch_source_get_data(SOURCE.get()) } & CRITICAL != 0;
        let hidden = VIEWS.with_borrow(|r| r.hidden());
        for (id, since) in to_park(hidden, critical, agent::routed) {
            begin_park(&id, since);
        }
    });
    unsafe {
        let source = dispatch_source_create(
            &raw const _dispatch_source_type_memorypressure,
            0,
            WARN | CRITICAL,
            &raw const _dispatch_main_q,
        );
        if source.is_null() {
            return;
        }
        SOURCE.set(source);
        // libdispatch copies the block, and the source lives as long as the app.
        dispatch_source_set_event_handler(source, &park);
        dispatch_resume(source);
    }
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
    use super::to_park;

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
        // Single hidden user tab stays on Warn, parks on Critical; all-agent tabs park on Warn.
        let one_user = vec![("u1".to_string(), 1)];
        assert!(to_park(one_user.clone(), false, agent).is_empty());
        assert_eq!(ids(to_park(one_user, true, agent)), ["u1"]);
        let only_agents = vec![("a1".to_string(), 1), ("a2".to_string(), 2)];
        assert_eq!(ids(to_park(only_agents, false, agent)), ["a1", "a2"]);
    }
}

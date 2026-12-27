//! GitViber: AppKit asking the app to end by itself (Dock → Quit, a log out, a restart, another
//! app's quit event), answered by the app rather than with a flat yes. See PATCH.md, 9.

use std::cell::{Cell, RefCell};

use cocoa::{
    base::{id, nil},
    foundation::NSUInteger,
};
use objc::{
    class, msg_send,
    runtime::{BOOL, NO, Object, Sel, YES},
    sel, sel_impl,
};

const NS_TERMINATE_NOW: NSUInteger = 1;
const NS_TERMINATE_LATER: NSUInteger = 2;

/// Where a termination stands. Main thread only, as AppKit's calls are.
#[derive(Default)]
struct Termination {
    asked: RefCell<Option<Box<dyn FnMut()>>>,
    /// AppKit was told "later" and waits for an answer.
    waiting: Cell<bool>,
    /// The app itself quits: nothing left to ask.
    quitting: Cell<bool>,
}

#[derive(Debug, PartialEq, Eq)]
enum Quit {
    /// Answer the termination that waits.
    Reply,
    Terminate,
}

impl Termination {
    fn should_terminate(&self) -> NSUInteger {
        if self.quitting.get() {
            return NS_TERMINATE_NOW;
        }
        // Taken while it runs, so that it can set another.
        let Some(mut asked) = self.asked.take() else {
            return NS_TERMINATE_NOW;
        };
        // A second request while one waits is the same question.
        if !self.waiting.replace(true) {
            asked();
        }
        self.asked.borrow_mut().get_or_insert(asked);
        NS_TERMINATE_LATER
    }

    fn quit(&self) -> Quit {
        self.quitting.set(true);
        if self.waiting.replace(false) {
            Quit::Reply
        } else {
            Quit::Terminate
        }
    }

    /// Whether AppKit has to be told no.
    fn stay(&self) -> bool {
        self.waiting.replace(false)
    }
}

thread_local! {
    static TERMINATION: Termination = Termination::default();
}

/// Sets what runs when AppKit asks the app to end. AppKit then waits, its log out too, until the
/// app quits (`Platform::quit`) or `stay` is called, so one of the two must follow soon. It runs
/// inside AppKit's call: it must not touch the app's state there and then.
pub fn on_should_terminate(asked: impl FnMut() + 'static) {
    TERMINATION.with(|t| *t.asked.borrow_mut() = Some(Box::new(asked)));
}

/// Answers no to a termination that waits, which calls off a log out; nothing without one.
pub fn stay() {
    if TERMINATION.with(Termination::stay) {
        reply(NO);
    }
}

fn reply(go: BOOL) {
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, replyToApplicationShouldTerminate: go];
    }
}

/// `Platform::quit`, off any borrow of the app: AppKit calls `applicationWillTerminate:` in it.
pub(crate) fn quit() {
    match TERMINATION.with(Termination::quit) {
        Quit::Reply => reply(YES),
        Quit::Terminate => unsafe {
            let app: id = msg_send![class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, terminate: nil];
        },
    }
}

pub(crate) extern "C" fn should_terminate(_: &mut Object, _: Sel, _: id) -> NSUInteger {
    TERMINATION.with(Termination::should_terminate)
}

#[cfg(test)]
mod gitviber_tests {
    use super::*;
    use std::rc::Rc;

    fn asked(t: &Termination) -> Rc<Cell<u32>> {
        let count = Rc::new(Cell::new(0));
        let c = count.clone();
        *t.asked.borrow_mut() = Some(Box::new(move || c.set(c.get() + 1)));
        count
    }

    #[test]
    fn appkit_waits_until_the_app_quits_or_stays() {
        let t = Termination::default();
        let count = asked(&t);
        assert_eq!(t.should_terminate(), NS_TERMINATE_LATER);
        assert_eq!(t.should_terminate(), NS_TERMINATE_LATER);
        assert_eq!(count.get(), 1, "one question while it waits");
        assert!(t.stay());
        assert!(!t.stay(), "answered once");
        // Asked again later, it's a new question.
        assert_eq!(t.should_terminate(), NS_TERMINATE_LATER);
        assert_eq!(count.get(), 2);
        assert_eq!(t.quit(), Quit::Reply);
        assert_eq!(t.should_terminate(), NS_TERMINATE_NOW);
    }

    #[test]
    fn the_apps_own_quit_ends_it_at_once() {
        let t = Termination::default();
        let count = asked(&t);
        assert_eq!(t.quit(), Quit::Terminate);
        assert_eq!(t.should_terminate(), NS_TERMINATE_NOW);
        assert_eq!(count.get(), 0);
        // Nobody to ask: as AppKit does by itself.
        assert_eq!(Termination::default().should_terminate(), NS_TERMINATE_NOW);
    }
}

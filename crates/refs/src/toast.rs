//! Toasts with a button (Undo, Pull, Remove lock) and errors explained: gpui-component's
//! notifications in the window an action started from. The workspace's own `Toast` has no
//! buttons; this is for the ones that need one.

use std::rc::Rc;

use gitviber_ui::keymap::{git, requests, view};
use gitviber_ui::workspace::{Toast, UNDO_FOR, bound_to_project};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, IntoElement as _, ParentElement as _, SharedString, Styled as _, Window,
    div,
};

use crate::errors::{GitFix, SIGNING_HELP, explain_git_error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Info,
    Success,
    Error,
}

pub type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// A toast's button.
#[derive(Clone)]
pub struct Action {
    pub label: SharedString,
    pub run: Run,
}

impl Action {
    pub fn new(
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Action {
            label: label.into(),
            run: Rc::new(run),
        }
    }
}

pub struct Note {
    pub kind: Kind,
    pub title: SharedString,
    pub detail: Option<SharedString>,
    pub action: Option<Action>,
    /// A second way out, smaller, under the detail.
    pub also: Option<Action>,
    /// Its buttons act on the open project (`Toast::of_project`).
    pub of_project: bool,
}

impl Note {
    pub fn new(kind: Kind, title: impl Into<SharedString>) -> Self {
        Note {
            kind,
            title: title.into(),
            detail: None,
            action: None,
            also: None,
            of_project: false,
        }
    }
    pub fn info(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Info, title)
    }
    pub fn success(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Success, title)
    }
    pub fn error(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Error, title)
    }
    /// Why an action didn't run, in one sentence; at most one button, the one that fixes it.
    pub fn not_run(verb: &str, reason: impl Into<SharedString>) -> Self {
        Self::info(format!("{verb} not run")).detail(reason)
    }
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    pub fn maybe_detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into);
        self
    }
    pub fn action(mut self, action: Option<Action>) -> Self {
        self.action = action;
        self
    }
    pub fn also(mut self, also: Option<Action>) -> Self {
        self.also = also;
        self
    }

    pub fn show(self, window: &mut Window, cx: &mut App) {
        let message = self.detail.clone().unwrap_or_default();
        let note = match self.kind {
            Kind::Info => Notification::info(message),
            Kind::Success => Notification::success(message),
            Kind::Error => Notification::error(message),
        }
        .title(self.title);
        let undo = self.action.as_ref().is_some_and(|a| a.label == "Undo");
        let note = match self.action {
            None => note,
            Some(a) => note.action(move |_, _, cx| {
                let run = a.run.clone();
                Button::new("toast-action")
                    .small()
                    .primary()
                    .label(a.label.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        run(window, cx);
                        this.dismiss(window, cx);
                    }))
            }),
        };
        let note = match self.also {
            None => note,
            Some(a) => note.content(move |_, _, cx| {
                let run = a.run.clone();
                div()
                    .mt_1p5()
                    .flex()
                    .child(
                        Button::new("toast-also")
                            .xsmall()
                            .outline()
                            .label(a.label.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                run(window, cx);
                                this.dismiss(window, cx);
                            })),
                    )
                    .into_any_element()
            }),
        };
        // Errors stay until dismissed: they carry git's output, which takes a while to read, and
        // their button (Retry, Remove lock) is the way forward. The rest go, buttons and all: an
        // Undo is on ⌘Z too, and a "not run" fix is in the top bar.
        let note = note.autohide(self.kind != Kind::Error);
        let note = if self.kind != Kind::Error && undo {
            note.hide_after(UNDO_FOR)
        } else {
            note
        };
        let note = if self.of_project {
            bound_to_project(note)
        } else {
            note
        };
        window.push_notification(note, cx);
    }

    /// In the window `handle` names, if it's still open.
    pub fn show_in(self, handle: AnyWindowHandle, cx: &mut App) {
        let _ = handle.update(cx, |_, window, cx| self.show(window, cx));
    }
}

/// The buttons a caller adds for a way out only it can take (a pull after a refused push).
pub type Fixes = Vec<(GitFix, Action)>;

/// The ways out that fit wherever the failure happens; `target` is what git's words named.
fn always(fix: GitFix, target: Option<&str>) -> Option<Action> {
    match fix {
        GitFix::Conflicted => Some(Action::new("Open Changes", |window, cx| {
            window.dispatch_action(Box::new(view::Changes), cx)
        })),
        GitFix::Identity => Some(Action::new("Set name and email", |window, cx| {
            window.dispatch_action(Box::new(requests::AskGitIdentity), cx)
        })),
        GitFix::Signing => Some(Action::new("Signing guide", |_, cx| {
            cx.open_url(SIGNING_HELP)
        })),
        GitFix::IndexLock => {
            let lock = target?.to_string();
            Some(Action::new("Remove lock", move |window, cx| {
                let (core, lock) = (gitviber_ui::core(cx), lock.clone());
                let handle = window.window_handle();
                let task = cx.background_executor().spawn(async move {
                    gitviber_core::api::changes::remove_index_lock(&core, lock)
                });
                cx.spawn(async move |cx| {
                    let note = match task.await {
                        Ok(()) => Note::success("Index lock removed").detail("Try again now."),
                        Err(e) => Note::error("Could not remove the lock").detail(e),
                    };
                    cx.update(|cx| note.show_in(handle, cx));
                })
                .detach();
            }))
        }
        GitFix::Protected => Some(Action::new("New branch…", |window, cx| {
            window.dispatch_action(Box::new(git::NewBranch), cx)
        })),
        GitFix::SignIn => Some(Action::new("Sign in…", |window, cx| {
            window.dispatch_action(Box::new(view::Pulls), cx)
        })),
        GitFix::Secret => {
            let url = target?.to_string();
            Some(Action::new("Open on GitHub", move |_, cx| {
                cx.open_url(&url)
            }))
        }
        _ => None,
    }
}

/// The error toast for a failed git action: git's own words, or for a failure `errors` knows,
/// what it means and the way out, with git's words after.
pub fn git_failed(title: impl Into<SharedString>, message: &str, fixes: &Fixes) -> Note {
    let Some(help) = explain_git_error(message) else {
        return Note::error(title).detail(message.to_string());
    };
    let caller = help.fix.and_then(|fix| {
        fixes
            .iter()
            .find(|(f, _)| *f == fix)
            .map(|(_, a)| a.clone())
    });
    let always = help.fix.and_then(|fix| always(fix, help.target.as_deref()));
    // The caller's way out first; the one that always fits stays, a size down.
    let (action, also) = match caller {
        Some(c) => (Some(c), always),
        None => (always, None),
    };
    let said = match help.explanation {
        "" => help.title.to_string(),
        why => format!("{}\n{why}", help.title),
    };
    // A login core couldn't use has no words of git's, only core's own marker.
    let detail = match help.fix {
        Some(GitFix::SignIn) => said,
        _ => format!("{said}\n\n{}", message.trim()),
    };
    Note::error(title).detail(detail).action(action).also(also)
}

/// `git_failed` as a workspace toast: what a failure git's words name means, with git's words
/// under Details; the rest shows them as they are.
pub fn git_toast(title: impl Into<SharedString>, e: &str, fixes: &Fixes) -> Toast {
    let title = title.into();
    let toast = match explain_git_error(e) {
        Some(help) if help.fix == Some(GitFix::SignIn) => Toast::error(help.title),
        Some(help) => Toast::error(format!("{}. {}", help.title, help.explanation))
            .detail(e.trim().to_string()),
        None => Toast::error(e.trim().to_string()),
    }
    .title(title.clone());
    match git_failed(title, e, fixes).action {
        Some(a) => toast.action(a.label, move |window, cx| (a.run)(window, cx)),
        None => toast,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFUSED: &str =
        "remote: error: GH013: Repository rule violations found for refs/heads/main.
remote:     - Push cannot contain secrets
remote:          - commit: 8728dbe67d1a1c4b3a0b1a2c3d4e5f6a7b8c9d0e
remote:        https://github.com/owner/repo/security/secret-scanning/unblock-secret/2abcDEF";

    fn labels(n: &Note) -> (Option<SharedString>, Option<SharedString>) {
        (
            n.action.as_ref().map(|a| a.label.clone()),
            n.also.as_ref().map(|a| a.label.clone()),
        )
    }

    #[test]
    fn a_callers_way_out_comes_first_and_githubs_page_stays() {
        let undo = Action::new("Undo last commit", |_, _| {});
        let note = git_failed("Push failed", REFUSED, &vec![(GitFix::Secret, undo)]);
        assert_eq!(
            labels(&note),
            (
                Some("Undo last commit".into()),
                Some("Open on GitHub".into())
            )
        );
        // An earlier commit has it too: GitHub's page alone.
        let note = git_failed("Push failed", REFUSED, &Fixes::new());
        assert_eq!(labels(&note), (Some("Open on GitHub".into()), None));
    }

    #[test]
    fn a_held_index_lock_is_explained_with_a_way_out() {
        let e = "fatal: Unable to create '/tmp/r/.git/index.lock': File exists.\n\nAnother git process seems to be running in this repository.";
        let t = git_toast("Stage failed", e, &Fixes::new());
        assert_eq!(t.title.as_deref(), Some("Stage failed"));
        assert!(
            t.message
                .starts_with("Another git command holds the index lock."),
            "{}",
            t.message
        );
        assert_eq!(t.detail.as_deref(), Some(e));
        assert_eq!(t.action.map(|a| a.label), Some("Remove lock".into()));
        // What git doesn't explain shows as it said it.
        let t = git_toast(
            "Stage failed",
            "fatal: pathspec 'x' did not match any files\n",
            &Fixes::new(),
        );
        assert_eq!(
            t.message.as_ref(),
            "fatal: pathspec 'x' did not match any files"
        );
        assert!(t.action.is_none() && t.detail.is_none());
    }

    /// A GitHub call with no usable login says so in words, never core's marker, and offers
    /// to sign in.
    #[test]
    fn a_login_core_couldnt_use_says_sign_in() {
        let t = git_toast(
            "Sync fork failed",
            gitviber_core::github::EXPIRED,
            &Fixes::new(),
        );
        assert!(t.message.contains("expired or revoked"), "{}", t.message);
        assert!(t.detail.is_none());
        assert_eq!(t.action.map(|a| a.label), Some("Sign in…".into()));
        let note = git_failed(
            "Sync fork failed",
            gitviber_core::github::NOT_CONNECTED,
            &Fixes::new(),
        );
        assert_eq!(note.detail.as_deref(), Some("You're signed out of GitHub."));
    }
}

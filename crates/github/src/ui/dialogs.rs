//! The GitHub dialogs: asking before a write, a review, a new pull request (with the agent's
//! suggestion for its title and description), a new issue, and adding the 'origin' remote.

use std::rc::Rc;

use gitviber_core::api;
use gitviber_core::github::Pull;
use gitviber_refs::toast::{Fixes, git_failed};
use gitviber_review::model::agent::is_unknown_option;
use gitviber_ui::memory::Live;
use gitviber_ui::workspace::{Toast, Workspace};
use gitviber_ui::{AppTheme, Settings};
use gpui_kit::assets::IconName;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, WeakEntity, Window, div, prelude::FluentBuilder as _, px, rems,
};

use crate::cache::Cache;
use crate::logic::actions::{ReviewEvent, branch_title};
use crate::logic::issue_work::with_closing;
use crate::logic::suggest::{PULL_PROMPT, command_line, parse_suggestion, program_of};
use crate::model::{Access, IssueItem, PullItem, Target};
use crate::store::Store;
use crate::ui::comment_box::posts_on_key;
use crate::ui::common::{github_failure, theme};
use crate::ui::markdown_input::MarkdownInput;
use crate::ui::pull_view::PullView;
use crate::ui::pulls_panel::BranchStatus;

/// Asks before a write; `on_ok` runs on OK.
pub fn confirm(
    title: &'static str,
    message: String,
    ok: &'static str,
    window: &mut Window,
    cx: &mut App,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_ok = Rc::new(on_ok);
    let message: SharedString = message.into();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let f = on_ok.clone();
        alert
            .title(title)
            .description(message.clone())
            .show_cancel(true)
            .ok_text(ok)
            .on_ok(move |_, window, cx| {
                f(window, cx);
                true
            })
    });
}

fn field_label(text: &'static str, t: &AppTheme) -> impl IntoElement {
    div()
        .text_size(rems(0.72))
        .font_weight(t.medium())
        .child(text)
}

fn toast_in(ws: &WeakEntity<Workspace>, toast: Toast, cx: &mut App) {
    ws.update(cx, |ws, cx| ws.toast(toast, cx)).ok();
}

/// GitHub's "Review changes": a verdict and a note, which GitHub requires unless approving. The
/// text is the PR tab's: Esc or a click outside keeps it, and the dialog closes once the review
/// lands; a refused one keeps it for another try.
pub struct ReviewDialog {
    pull: WeakEntity<PullView>,
    body: Entity<MarkdownInput>,
    pick: ReviewEvent,
    /// Your own PR: GitHub refuses approving it or requesting changes.
    own: bool,
    /// Write access: anyone may review, but only a writer's verdict counts toward merging.
    counts: bool,
    _subs: Vec<Subscription>,
    _live: Live,
}

impl ReviewDialog {
    /// From `pull`'s own update, which can't be read meanwhile: `done` is its reviews_done.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        pull: Entity<PullView>,
        done: u64,
        body: Entity<MarkdownInput>,
        pick: Option<ReviewEvent>,
        own: bool,
        counts: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let input = body.read(cx).input().clone();
        let view = cx.new(|cx| {
            let subs = vec![
                cx.observe_in(&pull, window, move |_, pull, window, cx| {
                    if pull.read(cx).reviews_done() != done {
                        window.close_dialog(cx);
                    } else {
                        cx.notify();
                    }
                }),
                cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify()),
            ];
            let pick = pick
                .filter(|p| !own || *p == ReviewEvent::Comment)
                .unwrap_or(if own {
                    ReviewEvent::Comment
                } else {
                    ReviewEvent::Approve
                });
            ReviewDialog {
                pull: pull.downgrade(),
                body: body.clone(),
                pick,
                own,
                counts,
                _subs: subs,
                _live: Live::new("ReviewDialog"),
            }
        });
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let body = view.read(cx).body.clone();
                body.update(cx, |b, cx| b.focus(window, cx));
            }
            dialog
                .title("Review changes")
                .w(px(400.))
                .child(view.clone())
                .on_ok(gitviber_ui::widgets::form_enter)
        });
    }
}

impl ReviewDialog {
    fn busy(&self, cx: &App) -> bool {
        self.pull.upgrade().is_some_and(|p| p.read(cx).is_busy())
    }

    /// Not while one is on its way, nor without the note GitHub requires unless approving.
    fn ready(&self, cx: &App) -> bool {
        !self.busy(cx)
            && (!self.pick.needs_body() || !self.body.read(cx).value(cx).trim().is_empty())
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if !self.ready(cx) {
            return;
        }
        let event = self.pick;
        self.pull
            .update(cx, |p, cx| p.submit_review(event, cx))
            .ok();
    }
}

impl Render for ReviewDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let busy = self.busy(cx);
        let ready = self.ready(cx);
        let choices: Vec<AnyElement> = ReviewEvent::ALL
            .into_iter()
            .map(|e| {
                let off = self.own && e != ReviewEvent::Comment;
                let note = if off {
                    "Not available on your own pull request.".to_string()
                } else if !self.counts && e != ReviewEvent::Comment {
                    format!(
                        "{} Without write access it won't count toward merging.",
                        e.note()
                    )
                } else {
                    e.note().to_string()
                };
                let on = self.pick == e;
                div()
                    .id(e.as_str())
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .py(px(3.))
                    .when(off, |d| d.opacity(0.5))
                    .when(!off, |d| {
                        d.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pick = e;
                                cx.notify();
                            }))
                    })
                    .child(
                        Icon::new(if on {
                            IconName::CircleDot
                        } else {
                            IconName::Circle
                        })
                        .xsmall()
                        .text_color(if on { t.primary } else { t.subtle }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(rems(0.75))
                                    .font_weight(t.medium())
                                    .child(e.label()),
                            )
                            .child(
                                div()
                                    .text_size(rems(0.69))
                                    .text_color(t.muted_foreground)
                                    .child(note),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        posts_on_key(div(), Self::submit, cx)
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(self.body.clone())
            .children(choices)
            .child(
                div().flex().justify_end().child(
                    Button::new("submit-review")
                        .primary()
                        .small()
                        .label(if busy {
                            "Submitting…"
                        } else {
                            "Submit review"
                        })
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                ),
            )
    }
}

/// Where the branch stands now, read again: what Create and "Push to origin" decide on, since
/// an agent may have committed while the dialog was open.
fn read_status(core: &gitviber_core::Core) -> Result<BranchStatus, String> {
    let s = api::changes::status(core)?;
    Ok(BranchStatus::read(
        s.branch.clone(),
        s.follows.clone(),
        s.push.as_ref(),
    ))
}

/// "New pull request": into origin or a fork's original, from the current branch, which is
/// pushed first when GitHub doesn't have it as it is.
pub struct CreatePullDialog {
    ws: WeakEntity<Workspace>,
    target: Access,
    origin: Access,
    head: String,
    status: BranchStatus,
    title: Entity<InputState>,
    body: Entity<MarkdownInput>,
    /// Once typed in, the fields are the user's; the draft and a suggestion stop filling them.
    typed: (bool, bool),
    bases: Vec<String>,
    base: String,
    /// The base as a remote-tracking ref, once its remote is known: what the draft and a
    /// suggestion compare with.
    base_ref: Option<String>,
    draft: bool,
    maintainer_edits: bool,
    issue_url: Option<String>,
    /// The commits HEAD has beyond the base, once counted: none makes no pull request.
    commits: Option<u32>,
    /// What Create is doing: pushing the branch, then creating.
    busy: Option<&'static str>,
    suggesting: bool,
    _draft: Task<()>,
    _branches: Task<()>,
    _status: Task<()>,
    _suggest: Task<()>,
    _subs: Vec<Subscription>,
    _live: Live,
}

/// Why a pull request wasn't made: the branch's push failed (git's words), or anything else.
enum NotMade {
    Push(String),
    Other(String),
}

impl CreatePullDialog {
    pub fn open(
        ws: WeakEntity<Workspace>,
        target: Access,
        origin: Access,
        head: String,
        status: BranchStatus,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = cx.new(|cx| CreatePullDialog::new(ws, target, origin, head, status, window, cx));
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let title = view.read(cx).title.clone();
                title.update(cx, |t, cx| t.focus(window, cx));
            }
            dialog
                .title("New pull request")
                .w(px(560.))
                .child(view.clone())
                .on_ok(gitviber_ui::widgets::form_enter)
                .on_close({
                    let view = view.downgrade();
                    move |_, _, cx| {
                        // A suggestion still running describes nothing anyone will use.
                        if view.upgrade().is_some_and(|v| v.read(cx).suggesting) {
                            api::changes::suggest_cancel(
                                &crate::core(cx),
                                gitviber_core::suggest::Kind::Pull,
                            );
                        }
                    }
                })
        });
    }

    fn upstream(&self) -> bool {
        self.target.full_name() != self.origin.full_name()
    }

    fn new(
        ws: WeakEntity<Workspace>,
        target: Access,
        origin: Access,
        head: String,
        status: BranchStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Title")
                .default_value(head.clone())
        });
        let repo = format!("https://github.com/{}", target.full_name());
        let body = cx.new(|cx| {
            MarkdownInput::new(repo.clone(), repo, window, cx, |t| {
                t.rows(8).placeholder("Description (markdown)")
            })
        });
        let input = body.read(cx).input().clone();
        let subs = vec![
            cx.subscribe_in(
                &title,
                window,
                |this: &mut Self, _, ev, window, cx| match ev {
                    InputEvent::Change => {
                        this.typed.0 = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    _ => {}
                },
            ),
            cx.subscribe(&input, |this: &mut Self, _, ev: &InputEvent, _| {
                if matches!(ev, InputEvent::Change) {
                    this.typed.1 = true;
                }
            }),
        ];
        // A branch started from an issue closes it, as the body says where it can be seen.
        let issue_url = Store::get(cx).branch_issue(&origin.full_name(), &head);
        let base = target
            .default_branch
            .clone()
            .unwrap_or_else(|| "main".into());
        let mut view = CreatePullDialog {
            ws,
            bases: vec![base.clone()],
            base,
            base_ref: None,
            target,
            origin,
            head,
            status,
            title,
            body,
            typed: (false, false),
            draft: false,
            maintainer_edits: true,
            issue_url,
            commits: None,
            busy: None,
            suggesting: false,
            _draft: Task::ready(()),
            _branches: Task::ready(()),
            _status: Task::ready(()),
            _suggest: Task::ready(()),
            _subs: subs,
            _live: Live::new("CreatePullDialog"),
        };
        let closing = view.closing("");
        view.body
            .update(cx, |b, cx| b.set_value(&closing, window, cx));
        view.read_bases(cx);
        view.read_draft(window, cx);
        view
    }

    fn closing(&self, text: &str) -> String {
        with_closing(text, self.issue_url.as_deref(), &self.target.full_name())
    }

    /// The repo's default branch is always offered, even if not fetched. origin/* says nothing
    /// about the parent's branches: into the original, only its default is offered.
    fn read_bases(&mut self, cx: &mut Context<Self>) {
        if self.upstream() {
            return;
        }
        let core = crate::core(cx);
        self._branches = cx.spawn(async move |this, cx| {
            let Ok(branches) = cx
                .background_spawn(async move { api::branches::branches(&core) })
                .await
            else {
                return;
            };
            this.update(cx, |this, cx| {
                let mut bases = vec![this.base.clone()];
                for b in branches.iter().filter(|b| b.remote) {
                    if let Some(name) = b.name.strip_prefix("origin/")
                        && name != "HEAD"
                        && name != this.head
                        && !bases.iter().any(|x| x == name)
                    {
                        bases.push(name.to_string());
                    }
                }
                this.bases = bases;
                cx.notify();
            })
            .ok();
        });
    }

    /// GitHub's defaults: one commit titles the PR with its subject and fills the body; more take
    /// the branch name. Counted against the chosen base in the repository the PR goes to.
    fn read_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.base_ref = None;
        self.commits = None;
        let (core, upstream, original, base, head) = (
            crate::core(cx),
            self.upstream(),
            self.target.full_name(),
            self.base.clone(),
            self.head.clone(),
        );
        self._draft = cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let remote = if upstream {
                        api::github::gh_original_remote(
                            &core,
                            original,
                            false,
                            "pr-draft".into(),
                            |_| {},
                        )?
                    } else {
                        Some("origin".into())
                    };
                    let Some(remote) = remote else {
                        return Ok(None);
                    };
                    let base_ref = format!("refs/remotes/{remote}/{base}");
                    let draft = api::github::pull_draft(&core, base_ref.clone())?;
                    Ok::<_, String>(Some((base_ref, draft)))
                })
                .await;
            let Ok(Some((base_ref, draft))) = found else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.base_ref = Some(base_ref);
                this.commits = Some(draft.commits);
                let one = (draft.commits == 1).then_some(draft.subject).flatten();
                if !this.typed.0 {
                    let title = one.clone().unwrap_or_else(|| branch_title(&head));
                    this.title
                        .update(cx, |t, cx| t.set_value(title, window, cx));
                }
                if !this.typed.1 {
                    let body = this.closing(&if one.is_some() {
                        draft.body.unwrap_or_default()
                    } else {
                        String::new()
                    });
                    this.body.update(cx, |b, cx| b.set_value(&body, window, cx));
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn pick_base(&mut self, base: String, window: &mut Window, cx: &mut Context<Self>) {
        if base == self.base {
            return;
        }
        self.base = base;
        // One on its way was asked against the old base.
        if self.suggesting {
            api::changes::suggest_cancel(&crate::core(cx), gitviber_core::suggest::Kind::Pull);
        }
        self.read_draft(window, cx);
        cx.notify();
    }

    fn suggest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(base_ref) = self.base_ref.clone() else {
            return;
        };
        let s = Settings::get(cx);
        let command = command_line(&s.suggest_command, &s.suggest_models, &s.suggest_efforts);
        let plain = gitviber_ui::settings::command_line(
            &s.suggest_command,
            &s.suggest_models,
            &s.suggest_efforts,
            false,
            false,
        );
        let program = program_of(&s.suggest_command).to_string();
        let core = crate::core(cx);
        self.suggesting = true;
        self._suggest = cx.spawn_in(window, async move |this, cx| {
            let out = cx
                .background_spawn(async move {
                    lean_or_plain(command, plain, |line| {
                        api::changes::suggest_pull(
                            &core,
                            line,
                            PULL_PROMPT.into(),
                            base_ref.clone(),
                        )
                    })
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.suggesting = false;
                match out.map(|o| parse_suggestion(&o)) {
                    Ok(Some((title, body))) => {
                        // A field typed into keeps its text; cleared, it's free again.
                        let mine = (
                            this.typed.0 && !this.title.read(cx).value().trim().is_empty(),
                            this.typed.1 && !this.body.read(cx).value(cx).trim().is_empty(),
                        );
                        if !mine.0 {
                            this.title
                                .update(cx, |t, cx| t.set_value(title, window, cx));
                        }
                        if !mine.1 {
                            let body = this.closing(&body);
                            this.body.update(cx, |b, cx| b.set_value(&body, window, cx));
                        }
                    }
                    Ok(None) => toast_in(
                        &this.ws,
                        Toast::error(format!("{program} printed nothing."))
                            .title("No description suggested"),
                        cx,
                    ),
                    Err(e) if e == gitviber_core::suggest::CANCELLED => {}
                    Err(e) => toast_in(
                        &this.ws,
                        Toast::error(e).title("Couldn't suggest a description"),
                        cx,
                    ),
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Pushes go to origin from now on; what the branch stands at is read again after.
    fn push_to_origin(&mut self, cx: &mut Context<Self>) {
        let core = crate::core(cx);
        self._status = cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    api::branches::set_push_default(&core, "origin".into())?;
                    read_status(&core)
                })
                .await;
            this.update(cx, |this, cx| {
                match read {
                    Ok(status) => this.status = status,
                    Err(e) => toast_in(
                        &this.ws,
                        Toast::error(e).title("Could not change where branches push"),
                        cx,
                    ),
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// Creates it. The push is decided on the branch as it is now, not as the dialog opened; the
    /// request is the window's, so a dialog closed meanwhile still gets its PR opened.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_string();
        if title.is_empty()
            || self.busy.is_some()
            || self.status.push_elsewhere.is_some()
            || self.empty().is_some()
        {
            return;
        }
        self.busy = Some(if self.status.needs_push() {
            "Pushing branch…"
        } else {
            "Creating…"
        });
        let body = self.body.read(cx).value(cx).to_string();
        let target: Target = self.upstream().then(|| self.target.full_name());
        let (core, head, base, draft, edits) = (
            crate::core(cx),
            self.head.clone(),
            self.base.clone(),
            self.draft,
            self.maintainer_edits,
        );
        let (ws, me) = (self.ws.clone(), cx.weak_entity());
        let push_core = core.clone();
        let (branch, pushing) = (head.clone(), head.clone());
        window
            .spawn(cx, async move |cx| {
                let pushed = cx
                    .background_spawn(async move {
                        let core = push_core;
                        let now = read_status(&core).map_err(NotMade::Other)?;
                        if now.branch.as_deref() != Some(branch.as_str()) {
                            return Err(NotMade::Other(format!(
                                "{branch} isn't checked out any more."
                            )));
                        }
                        if let Some(remote) = now.push_elsewhere {
                            return Err(NotMade::Other(format!(
                                "{branch} pushes to {remote}, but a pull request needs it on origin."
                            )));
                        }
                        // GitHub can only open a PR from a branch it has: publish or push the latest first.
                        if now.needs_push() {
                            api::sync::push(&core, None, None, None, "pr-create-push".into(), |_| {})
                                .map_err(NotMade::Push)?;
                        }
                        Ok(())
                    })
                    .await;
                let made = match pushed {
                    Ok(()) => {
                        cx.update(|_, cx| {
                            me.update(cx, |this, cx| {
                                this.busy = Some("Creating…");
                                cx.notify();
                            })
                        })
                        .ok();
                        cx.background_spawn(async move {
                            api::github::pr_create(&core, target, title, body, head, base, draft, edits)
                                .map_err(NotMade::Other)
                        })
                        .await
                    }
                    Err(e) => Err(e),
                };
                cx.update(|window, cx| {
                    let open = me.update(cx, |this, cx| {
                        this.busy = None;
                        cx.notify();
                    });
                    match made {
                        Ok(p) => {
                            toast_in(&ws, Toast::success("Pull request created"), cx);
                            Cache::pulls_changed(cx);
                            if open.is_ok() {
                                window.close_dialog(cx);
                            }
                            crate::ui::open_pull(
                                &ws,
                                PullItem::from(&p as &Pull),
                                false,
                                window,
                                cx,
                            );
                        }
                        Err(NotMade::Push(e)) => {
                            git_failed(format!("Pushing {pushing} failed"), &e, &Fixes::new())
                                .show(window, cx)
                        }
                        Err(NotMade::Other(e)) => toast_in(
                            &ws,
                            github_failure(&e).toast("Could not create pull request", None),
                            cx,
                        ),
                    }
                })
                .ok();
            })
            .detach();
        cx.notify();
    }

    /// "No commits between main and fix": GitHub would refuse it, after the push.
    fn empty(&self) -> Option<String> {
        (self.commits == Some(0))
            .then(|| format!("No commits between {} and {}", self.base, self.head))
    }
}

impl Render for CreatePullDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let upstream = self.upstream();
        let head = if upstream {
            format!("{}:{}", self.origin.owner, self.head)
        } else {
            self.head.clone()
        };
        let base_name = if upstream {
            format!("{}:{}", self.target.full_name(), self.base)
        } else {
            self.base.clone()
        };
        let pushes = if self.status.push_elsewhere.is_none() && self.status.needs_push() {
            " · the branch will be pushed to origin first"
        } else {
            ""
        };
        let title_empty = self.title.read(cx).value().trim().is_empty();
        let can_suggest = Settings::get(cx).suggest_enabled;
        let mine_both = self.typed.0 && self.typed.1;
        let empty = self.empty();
        let bases = self.bases.clone();
        let weak = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(rems(0.75)).text_color(t.muted_foreground).font_family(t.fonts.code.clone()).child(format!("{head} → {base_name}{pushes}")))
            .when_some(empty.clone(), |d, empty| d.child(div().text_size(rems(0.75)).text_color(t.removed).child(empty)))
            .when_some(self.status.push_elsewhere.clone(), |d, remote| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(3.))
                        .bg(t.removed.opacity(0.1))
                        .px(px(8.))
                        .py(px(6.))
                        .text_size(rems(0.72))
                        .text_color(t.removed)
                        .child(div().flex_1().min_w_0().child(format!(
                            "{} pushes to {remote}, but a pull request needs it on origin. Pulling can stay with {remote}; only pushes move.",
                            self.head
                        )))
                        .child(Button::new("push-origin").small().label("Push to origin from now on").on_click(cx.listener(|this, _, _, cx| this.push_to_origin(cx)))),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.title)))
                    .when(can_suggest, |d| {
                        d.child(
                            Button::new("suggest")
                                .ghost()
                                .small()
                                .icon(IconName::Sparkles)
                                .loading(self.suggesting)
                                .tooltip(if self.suggesting { "Cancel the suggestion" } else { "Suggest a title and description" })
                                .disabled(!self.suggesting && (self.base_ref.is_none() || mine_both))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.suggesting {
                                        api::changes::suggest_cancel(&crate::core(cx), gitviber_core::suggest::Kind::Pull);
                                    } else {
                                        this.suggest(window, cx);
                                    }
                                })),
                        )
                    }),
            )
            .child(self.body.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(rems(0.75))
                    .child(field_label("Base", &t))
                    .child(Button::new("base").small().label(self.base.clone()).dropdown_caret(true).dropdown_menu(move |menu, _, _| {
                        let mut menu = menu.scrollable(true).max_h(px(320.));
                        for b in bases.clone() {
                            let weak = weak.clone();
                            menu = menu.item(PopupMenuItem::new(b.clone()).on_click(move |_, window, cx| {
                                weak.update(cx, |this, cx| this.pick_base(b.clone(), window, cx)).ok();
                            }));
                        }
                        menu
                    }))
                    .child(div().flex_1())
                    .when(upstream, |d| {
                        d.child(
                            Checkbox::new("maintainer-edits")
                                .label("Maintainer edits")
                                .tooltip("Lets the original's maintainers push to your branch, as GitHub offers")
                                .checked(self.maintainer_edits)
                                .on_click(cx.listener(|this, on: &bool, _, cx| {
                                    this.maintainer_edits = *on;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(Checkbox::new("draft").label("Draft").checked(self.draft).on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.draft = *on;
                        cx.notify();
                    })))
                    .child(
                        Button::new("create-pull")
                            .primary()
                            .small()
                            .label(self.busy.unwrap_or("Create"))
                            .disabled(self.busy.is_some() || title_empty || empty.is_some() || self.status.push_elsewhere.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

/// "New issue", on origin (`target` None) or a fork's original.
pub struct CreateIssueDialog {
    ws: WeakEntity<Workspace>,
    target: Target,
    repo: String,
    title: Entity<InputState>,
    body: Entity<MarkdownInput>,
    busy: bool,
    _sub: Subscription,
    _live: Live,
}

impl CreateIssueDialog {
    pub fn open(
        ws: WeakEntity<Workspace>,
        target: Target,
        repo: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = cx.new(|cx| {
            let title = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
            let sub = cx.subscribe_in(
                &title,
                window,
                |this: &mut Self, _, ev, window, cx| match ev {
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    _ => cx.notify(),
                },
            );
            let web = format!("https://github.com/{repo}");
            let body = cx.new(|cx| {
                MarkdownInput::new(web.clone(), web, window, cx, |t| {
                    t.rows(8).placeholder("Description (markdown)")
                })
            });
            CreateIssueDialog {
                ws,
                target,
                repo,
                title,
                body,
                busy: false,
                _sub: sub,
                _live: Live::new("CreateIssueDialog"),
            }
        });
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let title = view.read(cx).title.clone();
                title.update(cx, |t, cx| t.focus(window, cx));
            }
            dialog
                .title("New issue")
                .w(px(520.))
                .child(view.clone())
                .on_ok(gitviber_ui::widgets::form_enter)
        });
    }

    /// The request is the window's: a dialog closed meanwhile still gets its issue opened, so
    /// nobody makes it twice.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_string();
        if title.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        let (core, target, body) = (
            crate::core(cx),
            self.target.clone(),
            self.body.read(cx).value(cx).to_string(),
        );
        let (ws, me) = (self.ws.clone(), cx.weak_entity());
        window
            .spawn(cx, async move |cx| {
                let made = cx
                    .background_spawn(async move {
                        api::github::issue_create(&core, target, title, body)
                    })
                    .await;
                cx.update(|window, cx| {
                    let open = me.update(cx, |this, cx| {
                        this.busy = false;
                        cx.notify();
                    });
                    match made {
                        Ok(i) => {
                            toast_in(&ws, Toast::success("Issue created"), cx);
                            Cache::issues_changed(cx);
                            if open.is_ok() {
                                window.close_dialog(cx);
                            }
                            crate::ui::open_issue(&ws, IssueItem::from(&i), false, window, cx);
                        }
                        Err(e) => toast_in(
                            &ws,
                            github_failure(&e).toast("Could not create issue", None),
                            cx,
                        ),
                    }
                })
                .ok();
            })
            .detach();
        cx.notify();
    }
}

impl Render for CreateIssueDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let empty = self.title.read(cx).value().trim().is_empty();
        let place = if self.target.is_some() {
            format!("Opened on {}.", self.repo)
        } else {
            "Opened on the repository's GitHub page.".into()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(rems(0.75))
                    .text_color(t.muted_foreground)
                    .child(place),
            )
            .child(Input::new(&self.title))
            .child(self.body.clone())
            .child(
                div().flex().justify_end().child(
                    Button::new("create-issue")
                        .primary()
                        .small()
                        .label(if self.busy { "Creating…" } else { "Create" })
                        .disabled(self.busy || empty)
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                ),
            )
    }
}

/// Adds the 'origin' remote, which the PR and issue lists read from GitHub. Only git's config
/// changes; nothing is sent anywhere.
pub struct AddRemoteDialog {
    ws: WeakEntity<Workspace>,
    url: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    _sub: Subscription,
    _live: Live,
}

impl AddRemoteDialog {
    pub fn open(ws: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
        let view = cx.new(|cx| {
            let url = cx.new(|cx| {
                InputState::new(window, cx).placeholder("https://github.com/owner/name.git")
            });
            let sub = cx.subscribe_in(
                &url,
                window,
                |this: &mut Self, _, ev, window, cx| match ev {
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    _ => cx.notify(),
                },
            );
            AddRemoteDialog {
                ws,
                url,
                busy: false,
                error: None,
                _sub: sub,
                _live: Live::new("AddRemoteDialog"),
            }
        });
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let url = view.read(cx).url.clone();
                url.update(cx, |t, cx| t.focus(window, cx));
            }
            dialog
                .title("Add remote")
                .w(px(440.))
                .child(view.clone())
                .on_ok(gitviber_ui::widgets::form_enter)
        });
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url.read(cx).value().trim().to_string();
        if url.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let core = crate::core(cx);
        let (ws, me) = (self.ws.clone(), cx.weak_entity());
        window
            .spawn(cx, async move |cx| {
                let added = cx
                    .background_spawn(async move {
                        api::repo::remote_edit(&core, "add".into(), "origin".into(), Some(url))
                    })
                    .await;
                cx.update(|window, cx| {
                    let open = me.update(cx, |this, cx| {
                        this.busy = false;
                        this.error = added.as_ref().err().cloned();
                        cx.notify();
                    });
                    if let Err(e) = added {
                        // Closed meanwhile: the error has nowhere else to show.
                        if open.is_err() {
                            toast_in(&ws, Toast::error(e).title("Couldn't add the remote"), cx);
                        }
                        return;
                    }
                    if open.is_ok() {
                        window.close_dialog(cx);
                    }
                    // The top bar's Publish and these lists read the new remote at once.
                    Cache::refetch_all(cx);
                    let project = ws.upgrade().and_then(|w| w.read(cx).project().cloned());
                    if let Some(project) = project {
                        project.update(cx, |p, cx| p.repo_changed(cx));
                    }
                    toast_in(&ws, Toast::success("Added origin"), cx);
                })
                .ok();
            })
            .detach();
        cx.notify();
    }
}

impl Render for AddRemoteDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let empty = self.url.read(cx).value().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(rems(0.75))
                    .text_color(t.muted_foreground)
                    .child(
                        "Pull requests and issues come from the 'origin' remote's repository on \
                         GitHub. Paste its URL (HTTPS or SSH).",
                    ),
            )
            .child(field_label("URL for 'origin'", &t))
            .child(Input::new(&self.url))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_size(rems(0.72)).text_color(t.removed).child(e))
            })
            .child(
                div().flex().justify_end().child(
                    Button::new("add-remote")
                        .primary()
                        .small()
                        .label(if self.busy { "Adding…" } else { "Add" })
                        .disabled(self.busy || empty)
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                ),
            )
    }
}

/// Asks with `line`; a Claude Code older than the lean flags refuses them, and is asked once more
/// with `plain`, the line without them, as a guided review does.
fn lean_or_plain(
    line: String,
    plain: String,
    ask: impl Fn(String) -> Result<String, String>,
) -> Result<String, String> {
    match ask(line.clone()) {
        Err(e) if plain != line && is_unknown_option(&e) => ask(plain),
        out => out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::pulls_panel::BranchStatus;
    use gpui_kit::TestAppContext;
    use std::cell::RefCell;

    fn access() -> Access {
        Access {
            owner: "o".into(),
            name: "r".into(),
            default_branch: Some("main".into()),
            push: true,
            triage: false,
            admin: false,
            issues: true,
            allow_merge_commit: None,
            allow_squash_merge: None,
            allow_rebase_merge: None,
        }
    }

    #[gpui_kit::test]
    fn create_says_it_pushes_first_and_refuses_a_branch_with_no_commits(cx: &mut TestAppContext) {
        crate::leak_tests::setup(cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ws = cx.new(Workspace::new);
            let status = BranchStatus {
                branch: Some("fix".into()),
                follows: None,
                push_elsewhere: None,
                pushed: false,
            };
            CreatePullDialog::new(
                ws.downgrade(),
                access(),
                access(),
                "fix".into(),
                status,
                window,
                cx,
            )
        });
        cx.run_until_parked();
        // Nothing beyond the base: said, and Create does nothing.
        view.update_in(cx, |v, window, cx| {
            v.commits = Some(0);
            v.submit(window, cx);
        });
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.empty().as_deref(),
                Some("No commits between main and fix")
            );
            assert_eq!(v.busy, None);
        });
        // An unpushed branch is pushed first, and the button says so.
        view.update_in(cx, |v, window, cx| {
            v.commits = Some(2);
            v.submit(window, cx);
        });
        assert_eq!(view.read_with(cx, |v, _| v.busy), Some("Pushing branch…"));
        // The push found no repository: the button is back for another try.
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.busy), None);
    }

    #[test]
    fn an_old_claude_is_asked_again_without_the_lean_flags() {
        let asked = RefCell::new(vec![]);
        let ask = |line: String| {
            asked.borrow_mut().push(line.clone());
            if line.contains("--strict-mcp-config") {
                Err("error: unknown option '--strict-mcp-config'".to_string())
            } else {
                Ok("Title".to_string())
            }
        };
        let lean = "claude -p --strict-mcp-config --model sonnet";
        let out = lean_or_plain(lean.into(), "claude -p --model sonnet".into(), ask);
        assert_eq!(out.as_deref(), Ok("Title"));
        assert_eq!(asked.borrow().len(), 2);
        // Any other failure, or a line with nothing to drop, is said as it is.
        let out = lean_or_plain("codex exec".into(), "codex exec".into(), |_| {
            Err("error: unknown option '--x'".to_string())
        });
        assert!(out.is_err());
        let out = lean_or_plain(lean.into(), "claude -p".into(), |_| {
            Err("offline".to_string())
        });
        assert_eq!(out, Err("offline".to_string()));
    }
}

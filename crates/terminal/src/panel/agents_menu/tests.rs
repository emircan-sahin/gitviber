use super::*;
use crate::agent::{AgentEntry, PaneAgent, by_tab};
use gpui::TestAppContext;

#[test]
fn arrows_step_through_the_rows_without_wrapping() {
    let order = [7, 3, 9];
    let key = |k: &str| gpui::Keystroke::parse(k).unwrap();
    assert_eq!(step(&order, None, &key("down")), Some(7));
    assert_eq!(step(&order, None, &key("up")), Some(9));
    assert_eq!(step(&order, Some(3), &key("down")), Some(9));
    assert_eq!(step(&order, Some(9), &key("down")), Some(9));
    assert_eq!(step(&order, Some(7), &key("up")), Some(7));
    assert_eq!(step(&order, Some(9), &key("home")), Some(7));
    assert_eq!(step::<u64>(&[], None, &key("down")), None);
}

#[gpui::test]
fn inbox_opens_only_the_chosen_task_and_preserves_other_unread_results(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        gitviber_ui::test_support::install_theme(cx);
        crate::init(cx);
        cx.set_global(Jobs::inbox_fixture());
        let list = rows(cx);
        assert_eq!(
            list.iter().map(|r| r.group).collect::<Vec<_>>(),
            [Group::Failed, Group::Working, Group::Finished]
        );
        assert_eq!(list[0].source, "Scheduled task");
        assert_eq!(list[0].look, Some(Look::Needs));
        assert_eq!(list[1].since, 20.);
        assert_eq!(list[2].look, Some(Look::Unread));
    });
    let (button, cx) = cx.add_window_view(AgentsButton::new);
    button.update(cx, |b, cx| {
        b.open = true;
        cx.notify();
    });
    cx.update(|w, cx| w.draw(cx).clear(cx));
    let row = cx
        .debug_bounds("agent-task-reviewer")
        .expect("failed job visible");
    cx.simulate_click(row.center(), Default::default());
    cx.update(|w, cx| w.draw(cx).clear(cx));
    assert!(cx.debug_bounds("agent-answer").is_some());
    button.read_with(cx, |b, cx| {
        assert_eq!(b.detail.as_deref(), Some("reviewer"));
        let jobs = cx.global::<Jobs>();
        assert!(!jobs.get("reviewer").unwrap().unread());
        assert!(jobs.get("translator").unwrap().unread());
        assert_eq!(rows(cx)[0].look, Some(Look::Done));
    });
    button.update_in(cx, |b, w, cx| {
        b.detail = None;
        w.focus(&b.focus, cx);
        cx.notify();
    });
    cx.update(|w, cx| w.draw(cx).clear(cx));
    cx.simulate_keystrokes("end enter");
    cx.update(|w, cx| w.draw(cx).clear(cx));
    button.read_with(cx, |b, cx| {
        assert_eq!(b.detail.as_deref(), Some("translator"));
        assert!(!cx.global::<Jobs>().get("translator").unwrap().unread());
    });
    cx.update(|w, _| w.remove_window());
    cx.run_until_parked();
}

/// Two windows' panels, each with an agent in its first tab: two tabs in the menu, each row
/// going to its own panel. Each panel used to count from 1, so both were "tab 1, pane 1".
#[gpui::test]
fn two_windows_agents_stay_apart(cx: &mut TestAppContext) {
    // Real terminal I/O wakes the test executor from another thread.
    cx.executor().allow_parking();
    cx.executor().forbid_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        gitviber_ui::test_support::install_theme(cx);
        crate::init(cx);
    });
    let core = Arc::new(Core::new(Arc::new(|_| {})));
    let dir = std::env::temp_dir();
    let new_panel = |window: &mut Window, cx: &mut Context<TerminalPanel>| {
        TerminalPanel::new(
            core.clone(),
            dir.clone(),
            TerminalConfig::default(),
            TerminalTheme::dark(),
            window,
            cx,
        )
    };
    let mut panels = vec![];
    for state in [None, Some(crate::agent::AgentState::Waiting)] {
        let (panel, window_cx) = cx.add_window_view(new_panel);
        panel.update_in(window_cx, |p, window, cx| {
            p.open_terminal(dir.clone(), None, window, cx);
            p.panes.values_mut().next().expect("a pane").agent = Some(PaneAgent {
                name: "Claude Code".into(),
                command: None,
                session: None,
                cwd: None,
                state,
            });
            p.open_terminal(dir.clone(), None, window, cx);
        });
        let weak = panel.downgrade();
        window_cx
            .update(|window, cx| LivePanels::register(weak, window.window_handle(), false, cx));
        panels.push(panel);
    }
    let (button, cx) = cx.add_window_view(AgentsButton::new);
    let agents = cx.update(|_, cx| all_agents(cx));
    let list: Vec<AgentEntry> = agents.iter().map(|(_, e)| e.clone()).collect();
    assert_eq!(by_tab(&list).len(), 2, "{list:?}");
    let rows = cx.update(|_, cx| rows(cx));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].group, Group::Waiting);
    assert_eq!(rows[1].group, Group::Working);
    assert_ne!(rows[0].key, rows[1].key);
    for row in &rows {
        let Key::Pane(ref pane) = row.key else {
            panic!("expected a pane")
        };
        let panel = row.panel.as_ref().unwrap().upgrade().expect("its panel");
        assert!(panel.read_with(cx, |p, _| p.panes.contains_key(pane)));
    }
    cx.update(|w, cx| pick(&button.downgrade(), &rows[0], w, cx));
    for (idx, panel) in panels.iter().enumerate() {
        panel.read_with(cx, |p, _| {
            let current = p.active_group().unwrap().focused;
            assert_eq!(p.panes[&current].agent.is_some(), idx == 1);
        });
        let handle = panel.read_with(cx, |p, _| p.own_window);
        panel.update(cx, |p, cx| p.close_all(cx));
        cx.update(|_, cx| handle.update(cx, |_, w, _| w.remove_window()).unwrap());
    }
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

/// The button's badge from its agents' states (seen or not): it pulses only while one works,
/// and finished agents already looked at leave no badge at all.
#[test]
fn badge_shows_and_pulses_only_when_it_has_news() {
    use super::super::attention::pulses;
    use crate::agent::{Shown, look_of};
    let badge = |agents: &[(Shown, bool)]| {
        badge_look(most_urgent(
            agents.iter().map(|&(s, u)| look_of(Some(s), u)),
        ))
    };
    let pulsing = |agents: &[(Shown, bool)]| badge(agents).is_some_and(pulses);
    assert_eq!(badge(&[]), None);
    assert_eq!(badge(&[(Shown::Finished, false)]), None);
    assert_eq!(badge(&[(Shown::Finished, true)]), Some(Look::Unread));
    assert!(!pulsing(&[(Shown::Finished, true)]));
    assert_eq!(badge(&[(Shown::Working, false)]), Some(Look::Working));
    assert!(pulsing(&[
        (Shown::Working, false),
        (Shown::Finished, false)
    ]));
    // One asking outranks one at work: the badge says so, still.
    let both = [(Shown::Working, false), (Shown::Waiting, false)];
    assert_eq!(badge(&both), Some(Look::Needs));
    assert!(!pulsing(&both));
    assert!(
        Look::ALL
            .iter()
            .filter(|l| pulses(**l))
            .eq([&Look::Working])
    );
}

#[test]
fn durations_at_a_glance() {
    assert_eq!(short_duration(-5.), "<1m");
    assert_eq!(short_duration(59.), "<1m");
    assert_eq!(short_duration(42. * 60. + 30.), "42m");
    assert_eq!(short_duration(3. * 3600. + 5. * 60.), "3h 5m");
    assert_eq!(short_duration(23. * 3600. + 59. * 60.), "23h 59m");
    assert_eq!(short_duration(50. * 3600.), "2d");
}

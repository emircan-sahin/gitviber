//! The views against a vault in a temporary folder, listed in an obsidian.json under a temporary
//! $HOME: closing a note or a canvas tab gives everything it built back, a change core reports
//! is shown, ⌘S keeps the note's line endings, and the explorer's vault section lists the vault
//! as Obsidian would, holding nothing while closed.

use std::path::{Path, PathBuf};

use gitviber_core::Event;
use gitviber_core::obsidian::VaultChanged;
use gitviber_files::code::OnDisk;
use gitviber_ui::workspace::{PanelContext, TabItem, Workspace};
use gitviber_ui::{CoreEvents, memory};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AnyView, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, WeakEntity, Window,
    div,
};

use crate::panel::{OPENING_WAIT, VaultSection};
use crate::vaults::Vaults;
use crate::view::{Mode, VaultTab};

struct Host(Option<AnyView>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The app's root context: the global commands' bindings (⌘F) ask for it.
        div()
            .size_full()
            .key_context(gitviber_ui::keymap::ROOT_CONTEXT)
            .children(self.0.clone())
    }
}

const HOME: &str = "---\ntags: [a, b]\n---\n# Home\n\nSee [[Plan#Goals]], [[Missing]] and ==this== #tag.\n\n![[Plan#Goals]]\n\n![[pic.png|40]]\n\n> [!tip] Tip\n> In a [[Plan|callout]].\n\n## Later\n\nEnd ^end\n";
const PLAN: &str = "# Plan\n\n## Goals\n\n- one\n- two ^b2\n\n## Later\n\n![[Home]]\n";
const BOARD: &str = r##"{"nodes":[
 {"id":"g","type":"group","x":-20,"y":-20,"width":700,"height":300,"label":"G"},
 {"id":"t","type":"text","x":0,"y":0,"width":250,"height":120,"text":"# Card\n[[Plan]] ==hi=="},
 {"id":"f","type":"file","x":300,"y":0,"width":250,"height":200,"file":"Plan.md","subpath":"#Goals"},
 {"id":"i","type":"file","x":0,"y":150,"width":120,"height":80,"file":"pic.png"},
 {"id":"l","type":"link","x":600,"y":0,"width":200,"height":60,"url":"https://example.com"}],
 "edges":[{"id":"e","fromNode":"t","toNode":"f","label":"x"},{"id":"e2","fromNode":"f","toNode":"l","fromEnd":"arrow"}]}"##;

/// A 2×2 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xfd, 0xd4, 0x9a,
    0x73, 0x00, 0x00, 0x00, 0x16, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xc0,
    0xf0, 0x9f, 0x81, 0x81, 0x01, 0x48, 0x31, 0x30, 0x00, 0x00, 0x2a, 0xec, 0x05, 0xfb, 0x8b, 0x6a,
    0x12, 0x66, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// A vault Obsidian lists (through $HOME), its config and state in temporary folders.
fn setup(name: &str, cx: &mut TestAppContext) -> String {
    let root = gitviber_ui::test_support::temp_dir(&format!("obsidian-{name}"));
    let vault = root.join("Vault");
    let write = |rel: &str, bytes: &[u8]| {
        let p = vault.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    };
    write("Home.md", HOME.as_bytes());
    write("Plan.md", PLAN.as_bytes());
    write("Board.canvas", BOARD.as_bytes());
    write("assets/pic.png", PNG);
    write("Folder/Deep.md", b"deep");
    write(".obsidian/app.json", b"{}");
    let vault = vault.canonicalize().unwrap().to_string_lossy().into_owned();
    // Where Obsidian keeps its list under this $HOME. XDG_CONFIG_HOME would win on Linux, so it
    // points there too.
    let home = root.join("home");
    let config = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/obsidian")
    } else {
        home.join(".config/obsidian")
    };
    std::fs::create_dir_all(&config).unwrap();
    let list = serde_json::json!({ "vaults": { "a": { "path": vault, "ts": 1 } } });
    std::fs::write(config.join("obsidian.json"), list.to_string()).unwrap();
    // SAFETY: each test runs in its own process (nextest), and only these tests read them.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("GITVIBER_CONFIG_DIR", root.join("config"));
    }
    cx.update(|cx| {
        gitviber_ui::init(cx);
        gitviber_ui::install_core(cx);
        gitviber_files::init(cx);
        crate::init(cx);
        Vaults::global(cx);
    });
    cx.run_until_parked();
    vault
}

fn tab(vault: &str, path: &str, window: &mut Window, cx: &mut gpui_kit::App) -> Entity<VaultTab> {
    cx.new(|cx| {
        VaultTab::new(
            WeakEntity::<Workspace>::new_invalid(),
            vault.into(),
            path.into(),
            window,
            cx,
        )
    })
}

fn show(host: &Entity<Host>, view: Option<AnyView>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        host.update(cx, |h, cx| {
            h.0 = view;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

fn live(kind: &str) -> usize {
    memory::live_counts()
        .into_iter()
        .find(|(k, _)| *k == kind)
        .map_or(0, |(_, n)| n)
}

#[gpui_kit::test]
fn closing_note_and_canvas_tabs_gives_their_entities_back(cx: &mut TestAppContext) {
    let vault = setup("leak", cx);
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let snapshot = cx.update(|_, cx| cx.leak_detector_snapshot());
    for round in 0..6 {
        let path = if round % 2 == 0 {
            "Home.md"
        } else {
            "Board.canvas"
        };
        let view = cx.update(|window, cx| tab(&vault, path, window, cx));
        show(&host, Some(view.clone().into()), cx);
        // It drew what it shows: the note's parts and embeds, the canvas's cards.
        cx.update(|_, cx| {
            let t = view.read(cx);
            if round % 2 == 0 {
                let note = t.note().expect("the note");
                assert!(note.read(cx).doc().built_count() >= 3);
                assert!(live("EmbedView") >= 1, "{:?}", memory::live_counts());
            } else {
                assert!(t.canvas().expect("the canvas").read(cx).built_cards() >= 2);
            }
        });
        drop(view);
        show(&host, None, cx);
        for kind in [
            "VaultTab",
            "NoteView",
            "CanvasView",
            "EmbedView",
            "MarkdownView",
            "BoundedImageCache",
        ] {
            assert_eq!(
                live(kind),
                0,
                "{kind} left after round {round}: {:?}",
                memory::live_counts()
            );
        }
    }
    cx.update(|_, cx| cx.assert_no_new_leaks(&snapshot));
}

/// Writes `text` to `path` in the vault and says so as core's watcher would.
fn change(vault: &str, path: &str, text: &str, cx: &mut VisualTestContext) {
    std::fs::write(Path::new(vault).join(path), text).unwrap();
    cx.update(|_, cx| {
        let change = VaultChanged {
            vault: vault.to_string(),
            files: false,
            paths: vec![path.to_string()],
        };
        CoreEvents::global(cx).update(cx, |_, cx| cx.emit(Event::VaultChanged(change)));
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn an_open_note_follows_the_vaults_changes(cx: &mut TestAppContext) {
    let vault = setup("follow", cx);
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Plan.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    let source = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| view.read(cx).note().unwrap().read(cx).source().to_string())
    };
    assert_eq!(source(cx), PLAN);
    // Another file's change isn't this one's.
    change(&vault, "Home.md", "other", cx);
    assert_eq!(source(cx), PLAN);
    change(&vault, "Plan.md", "# Plan\n\nNew text\n", cx);
    assert_eq!(source(cx), "# Plan\n\nNew text\n");
    show(&host, Some(view.clone().into()), cx);
}

#[gpui_kit::test]
fn saving_a_note_keeps_its_line_endings(cx: &mut TestAppContext) {
    let vault = setup("save", cx);
    std::fs::write(Path::new(&vault).join("Crlf.md"), "one\r\ntwo\r\n").unwrap();
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Crlf.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    cx.update(|window, cx| view.update(cx, |t, cx| t.set_mode(Mode::Code, window, cx)));
    show(&host, Some(view.clone().into()), cx);
    let editor = cx.update(|_, cx| view.read(cx).editor().expect("the code view"));
    // Typed, as the keyboard types: select all, then the new text.
    cx.update(|window, cx| {
        let focus = editor.read(cx).editor_focus(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("one\nthree\n");
    assert!(cx.update(|_, cx| editor.read(cx).is_dirty()));
    cx.update(|window, cx| editor.update(cx, |e, cx| e.save(window, cx)));
    cx.run_until_parked();
    let file: PathBuf = Path::new(&vault).join("Crlf.md");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\r\nthree\r\n");
    assert!(!cx.update(|_, cx| editor.read(cx).is_dirty()));
    // Back to the rendered note: it shows what was saved.
    cx.update(|window, cx| view.update(cx, |t, cx| t.set_mode(Mode::Preview, window, cx)));
    show(&host, Some(view.clone().into()), cx);
    let shown = cx.update(|_, cx| view.read(cx).note().unwrap().read(cx).source().to_string());
    assert_eq!(shown, "one\r\nthree\r\n");
}

#[gpui_kit::test]
fn the_section_lists_the_vault_as_obsidian_does(cx: &mut TestAppContext) {
    setup("panel", cx);
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let ctx = PanelContext {
        workspace: WeakEntity::new_invalid(),
        project: None,
    };
    let room = std::rc::Rc::new(std::cell::Cell::new(gpui_kit::px(400.)));
    let panel =
        cx.update(|window, cx| cx.new(|cx| VaultSection::new(&ctx, room.clone(), window, cx)));
    show(&host, Some(panel.clone().into()), cx);
    let rows = cx.update(|_, cx| panel.read(cx).row_paths());
    // Folders first, nothing hidden.
    assert_eq!(
        rows,
        ["assets", "Folder", "Board.canvas", "Home.md", "Plan.md"]
    );
    let holds = |cx: &mut VisualTestContext| cx.update(|_, cx| Vaults::global(cx).read(cx).holds());
    assert_eq!(holds(cx), 1, "open, its vault is watched");
    cx.update(|_, cx| panel.update(cx, |p, cx| p.open_folder("Folder", cx)));
    show(&host, Some(panel.clone().into()), cx);
    assert!(
        cx.update(|_, cx| panel.read(cx).row_paths())
            .contains(&"Folder/Deep.md".into())
    );
    // Closed: a header only, nothing listed or watched; the choice is kept.
    cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(cx)));
    show(&host, Some(panel.clone().into()), cx);
    assert!(cx.update(|_, cx| panel.read(cx).row_paths()).is_empty());
    assert_eq!(holds(cx), 0, "closed, nothing holds the vault");
    cx.update(|_, cx| gitviber_ui::store::flush(cx));
    let saved =
        gitviber_ui::store::read_object(&gitviber_ui::store::config_dir().join("vaults.json"))
            .unwrap();
    assert_eq!(saved.get("collapsed"), Some(&serde_json::Value::Bool(true)));
    // Open again: the folder it had open still is.
    cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(cx)));
    show(&host, Some(panel.clone().into()), cx);
    assert!(
        cx.update(|_, cx| panel.read(cx).row_paths())
            .contains(&"Folder/Deep.md".into())
    );
    assert_eq!(holds(cx), 1);
    // A vault turned off in Settings isn't shown, nor watched.
    cx.update(|_, cx| {
        let vaults: Vec<String> = Vaults::global(cx)
            .read(cx)
            .vaults(cx)
            .into_iter()
            .map(|v| v.path)
            .collect();
        gitviber_ui::Settings::update(cx, |s| s.hidden_vaults = vaults);
    });
    show(&host, Some(panel.clone().into()), cx);
    assert!(cx.update(|_, cx| panel.read(cx).row_paths()).is_empty());
    drop(panel);
    show(&host, None, cx);
    assert_eq!(live("VaultSection"), 0);
}

#[gpui_kit::test]
fn the_section_sits_under_the_explorers_files_and_the_arrows_cross_into_it(
    cx: &mut TestAppContext,
) {
    setup("explorer", cx);
    let repo = gitviber_ui::test_support::temp_dir("obsidian-explorer-repo");
    std::fs::write(repo.join("README.md"), "hi").unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .output()
        .unwrap();
    cx.update(|cx| Vaults::global(cx).update(cx, |m, cx| m.set_collapsed(true, cx)));
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let ws = cx.update(|window, cx| {
        let ws = cx.new(Workspace::new);
        Workspace::register_window(&ws, window, cx);
        ws.update(cx, |ws, cx| ws.open_project(repo.clone(), window, cx));
        ws
    });
    cx.run_until_parked();
    let explorer = cx
        .update(|window, cx| {
            Workspace::ensure_panel(&ws, gitviber_files::explorer::PANEL_ID, window, cx)
        })
        .unwrap();
    show(&host, Some(explorer.view()), cx);
    let explorer = explorer
        .view()
        .downcast::<gitviber_files::ExplorerPanel>()
        .unwrap();
    let section = cx.update(|_, cx| {
        explorer
            .read(cx)
            .section()
            .unwrap()
            .view()
            .downcast::<VaultSection>()
            .unwrap()
    });
    assert!(cx.update(|_, cx| !section.read(cx).is_open()));
    // Where the Obsidian panel's tab was: the explorer, its section opened and focused.
    assert!(cx.update(|window, cx| crate::show_vault(&ws, window, cx)));
    show(&host, Some(explorer.clone().into()), cx);
    let in_section = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let f = gitviber_ui::workspace::Panel::panel_focus(section.read(cx), cx);
            f.is_some_and(|f| f.contains_focused(window, cx))
        })
    };
    assert!(cx.update(|_, cx| section.read(cx).is_open()));
    assert!(in_section(cx));
    assert!(!cx.update(|_, cx| section.read(cx).row_paths()).is_empty());
    // ↑ from its first row goes up into the files; ↓ past their last row comes back.
    let in_files = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let f = gitviber_ui::workspace::Panel::panel_focus(explorer.read(cx), cx);
            f.is_some_and(|f| f.is_focused(window))
        })
    };
    cx.simulate_keystrokes("up");
    assert!(in_files(cx) && !in_section(cx));
    cx.simulate_keystrokes("down");
    assert!(in_files(cx), "the files' first row");
    cx.simulate_keystrokes("down");
    assert!(in_section(cx));
}

/// A window whose root is gpui-kit's (it draws dialogs) showing a code view of `note`.
fn code_view<'a>(
    vault: &str,
    note: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<VaultTab>, &'a mut VisualTestContext) {
    let mut view = None;
    let handle = cx.add_window(|window, cx| {
        let v = tab(vault, note, window, cx);
        view = Some(v.clone());
        gpui_kit::base::Root::new(v, window, cx)
    });
    let cx = VisualTestContext::from_window(*handle, cx).into_mut();
    let view = view.unwrap();
    cx.run_until_parked();
    cx.update(|window, cx| view.update(cx, |t, cx| t.set_mode(Mode::Code, window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (view, cx)
}

/// Types over the whole text, as the keyboard would.
fn type_all(view: &Entity<VaultTab>, text: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let focus = view
            .read(cx)
            .editor()
            .expect("the code view")
            .read(cx)
            .editor_focus(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input(text);
}

fn dirty(view: &Entity<VaultTab>, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| gitviber_ui::workspace::TabItem::is_dirty(view.read(cx), cx))
}

fn save(view: &Entity<VaultTab>, cx: &mut VisualTestContext) {
    let editor = cx.update(|_, cx| view.read(cx).editor().unwrap());
    cx.update(|window, cx| editor.update(cx, |e, cx| e.save(window, cx)));
}

#[gpui_kit::test]
fn a_lossy_note_stays_read_only_whichever_way_it_gets_to_code(cx: &mut TestAppContext) {
    let vault = setup("lossy", cx);
    let file = Path::new(&vault).join("Latin.md");
    // Latin-1: not UTF-8, so what's shown isn't the file's own bytes.
    std::fs::write(&file, b"caf\xe9 au lait\n").unwrap();
    let (view, cx) = code_view(&vault, "Latin.md", cx);
    let readonly = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| view.read(cx).editor().unwrap().read(cx).is_readonly())
    };
    assert!(readonly(cx));
    // Preview, then Code again: the editor is made again from the rendered note's text.
    for mode in [Mode::Preview, Mode::Code] {
        cx.update(|window, cx| view.update(cx, |t, cx| t.set_mode(mode, window, cx)));
        cx.run_until_parked();
    }
    assert!(readonly(cx));
    type_all(&view, "mine\n", cx);
    save(&view, cx);
    cx.run_until_parked();
    assert_eq!(std::fs::read(&file).unwrap(), b"caf\xe9 au lait\n");
    // The tab can't save it, so the ask before closing offers only to drop it.
    assert!(!cx.update(|_, cx| TabItem::can_save(view.read(cx), cx)));
    assert!(cx.update(|window, cx| view.update(cx, |t, cx| {
        gitviber_ui::workspace::TabItem::save(t, window, cx).is_none()
    })));
}

#[gpui_kit::test]
fn an_unsaved_note_asks_and_dont_save_puts_it_back(cx: &mut TestAppContext) {
    let vault = setup("discard", cx);
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Plan.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    let mode = |m: Mode, cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |t, cx| t.set_mode(m, window, cx)));
        show(&host, Some(view.clone().into()), cx);
    };
    let shown = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| view.read(cx).note().unwrap().read(cx).source().to_string())
    };
    mode(Mode::Code, cx);
    assert!(!dirty(&view, cx));
    type_all(&view, "typed\n", cx);
    // The close and quit guards ask about it, and may offer Save.
    assert!(dirty(&view, cx));
    assert!(cx.update(|_, cx| TabItem::can_save(view.read(cx), cx)));
    mode(Mode::Preview, cx);
    assert_eq!(shown(cx), "typed\n");
    // Don't Save: clean, the note as the file has it, nothing kept for next time.
    cx.update(|_, cx| view.update(cx, TabItem::discard));
    assert!(!dirty(&view, cx));
    assert_eq!(shown(cx), PLAN);
    drop(view);
    show(&host, None, cx);
    let view = cx.update(|window, cx| tab(&vault, "Plan.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    assert!(!dirty(&view, cx));
    let source = cx.update(|_, cx| view.read(cx).note().unwrap().read(cx).source().to_string());
    assert_eq!(source, PLAN);
    assert_eq!(
        std::fs::read_to_string(Path::new(&vault).join("Plan.md")).unwrap(),
        PLAN
    );
}

#[gpui_kit::test]
fn saving_over_a_change_made_on_disk_asks_first(cx: &mut TestAppContext) {
    let vault = setup("outside", cx);
    let file = Path::new(&vault).join("Plan.md");
    let (view, cx) = code_view(&vault, "Plan.md", cx);
    type_all(&view, "mine\n", cx);
    // Obsidian (or a sync) writes the note meanwhile; no watcher tells this window.
    std::fs::write(&file, "theirs\n").unwrap();
    save(&view, cx);
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "theirs\n");
    assert!(
        cx.update(|window, cx| window.has_active_dialog(cx)),
        "it asks before overwriting"
    );
    assert!(dirty(&view, cx));
}

#[gpui_kit::test]
fn typing_undone_is_clean_and_a_second_save_waits_for_the_first(cx: &mut TestAppContext) {
    let vault = setup("undo", cx);
    let file = Path::new(&vault).join("Plan.md");
    let (view, cx) = code_view(&vault, "Plan.md", cx);
    type_all(&view, &format!("{PLAN}x"), cx);
    assert!(dirty(&view, cx));
    cx.simulate_keystrokes("backspace");
    assert!(!dirty(&view, cx), "back to the file's text is no edit");
    // ⌘S, typing and ⌘S again before the first write lands: the second waits for it and then goes,
    // so the older text can't be written last and the newer isn't left out.
    let editor = cx.update(|_, cx| view.read(cx).editor().unwrap());
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.type_now("first\n", window, cx);
            e.save(window, cx);
            e.type_now("second\n", window, cx);
            e.save(window, cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "second\n");
    assert!(!dirty(&view, cx));
}

#[gpui_kit::test]
fn unsaved_typing_outlives_its_tab(cx: &mut TestAppContext) {
    let vault = setup("keep", cx);
    let file = Path::new(&vault).join("Plan.md");
    let edits_file = gitviber_ui::store::config_dir().join("vault-edits.json");
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Plan.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    cx.update(|window, cx| view.update(cx, |t, cx| t.set_mode(Mode::Code, window, cx)));
    show(&host, Some(view.clone().into()), cx);
    type_all(&view, "kept\n", cx);
    // The tab goes (closed, a repo switch, a quit): its view with it.
    drop(view);
    show(&host, None, cx);
    assert_eq!(live("NoteEditor"), 0);
    cx.update(|_, cx| gitviber_ui::store::flush(cx));
    let stored = std::fs::read_to_string(&edits_file).unwrap();
    assert!(stored.contains("kept"), "{stored}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        PLAN,
        "nothing was written to the note"
    );
    // Opened again (in Code, as the last note was left): dirty, the typing back in the editor
    // and in the rendered note.
    let view = cx.update(|window, cx| tab(&vault, "Plan.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    assert!(dirty(&view, cx));
    let typed = cx.update(|_, cx| view.read(cx).editor().unwrap().read(cx).content(cx));
    assert_eq!(typed, "kept\n");
    cx.update(|window, cx| view.update(cx, |t, cx| t.set_mode(Mode::Preview, window, cx)));
    show(&host, Some(view.clone().into()), cx);
    let shown = cx.update(|_, cx| view.read(cx).note().unwrap().read(cx).source().to_string());
    assert_eq!(shown, "kept\n");
    assert!(dirty(&view, cx), "the typing stays in Preview");
    // Don't Save drops it for good.
    cx.update(|_, cx| view.update(cx, gitviber_ui::workspace::TabItem::discard));
    assert!(!dirty(&view, cx));
    drop(view);
    show(&host, None, cx);
    cx.update(|_, cx| gitviber_ui::store::flush(cx));
    let stored = std::fs::read_to_string(&edits_file).unwrap();
    assert!(!stored.contains("kept"), "{stored}");
}

#[gpui_kit::test]
fn find_in_a_rendered_note(cx: &mut TestAppContext) {
    let vault = setup("find", cx);
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Home.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    let note = cx.update(|_, cx| view.read(cx).note().expect("the note"));
    let hits = |cx: &mut VisualTestContext| cx.update(|_, cx| note.read(cx).find_hits());
    // The built parts' marks: (part, (current, count)).
    let marks = |cx: &mut VisualTestContext| cx.update(|_, cx| note.read(cx).doc().marks(cx));
    let current = |cx: &mut VisualTestContext| {
        let marks = marks(cx);
        marks.iter().filter(|(_, (at, _))| at.is_some()).count()
    };
    let focus = |cx: &mut VisualTestContext, handle: FocusHandle| {
        cx.update(|window, cx| window.focus(&handle, cx));
        cx.run_until_parked();
    };
    // ⌘F where the workspace puts focus on showing the tab.
    let shown = cx.update(|_, cx| TabItem::tab_focus(view.read(cx), cx).unwrap());
    focus(cx, shown);
    cx.simulate_keystrokes("secondary-f");
    assert_eq!(hits(cx), Some((0, 0)));
    // As it reads: "[[Plan#Goals]]" shows "Plan > Goals", "## Later" shows "Later".
    cx.simulate_input("goals");
    assert_eq!(hits(cx), Some((0, 1)));
    // The box's toggles on their keys: Match Case finds no "goals" in "Goals".
    let case = if cfg!(target_os = "macos") {
        "alt-cmd-c"
    } else {
        "alt-c"
    };
    cx.simulate_keystrokes(case);
    assert_eq!(hits(cx), Some((0, 0)));
    cx.simulate_keystrokes(case);
    assert_eq!(hits(cx), Some((0, 1)));
    // Washed where it reads, as the current match.
    assert!(
        marks(cx).iter().any(|(_, m)| *m == (Some(0), 1)),
        "{:?}",
        marks(cx)
    );
    // ⌘F again selects the query, so what's typed next replaces it.
    cx.simulate_keystrokes("secondary-f");
    cx.simulate_input("e");
    let (_, n) = hits(cx).unwrap();
    assert!(n > 3, "{n}");
    cx.simulate_keystrokes("enter");
    assert_eq!(hits(cx), Some((1, n)));
    assert_eq!(current(cx), 1, "{:?}", marks(cx));
    cx.simulate_keystrokes("shift-enter shift-enter");
    assert_eq!(hits(cx), Some((n - 1, n)), "round to the last");
    cx.simulate_keystrokes("escape");
    assert_eq!(hits(cx), None);
    assert!(
        marks(cx).iter().all(|(_, m)| *m == (None, 0)),
        "{:?}",
        marks(cx)
    );
    // The tab's own focus (its header clicked) finds in the note too.
    let own = cx.update(|_, cx| view.read(cx).own_focus());
    focus(cx, own);
    cx.simulate_keystrokes("secondary-f");
    assert_eq!(
        hits(cx),
        Some((n - 1, n)),
        "the query and its match are kept"
    );
}

#[gpui_kit::test]
fn a_link_to_a_block_scrolls_to_the_block(cx: &mut TestAppContext) {
    let vault = setup("block", cx);
    // No headings: the whole note is one part, its block near the end.
    let long = format!("{}para ^b1\n", "line\n\n".repeat(300));
    std::fs::write(Path::new(&vault).join("Long.md"), long).unwrap();
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Long.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    let note = cx.update(|_, cx| view.read(cx).note().expect("the note"));
    cx.update(|_, cx| note.update(cx, |n, cx| n.reveal("^b1", cx)));
    show(&host, Some(view.clone().into()), cx);
    let top = cx.update(|_, cx| note.read(cx).list().logical_scroll_top());
    assert_eq!(top.item_ix, 0);
    assert!(top.offset_in_item > gpui_kit::px(1000.), "{top:?}");
}

/// The zoom keys in a note size its text, not the code font, and its parts are measured again
/// at the new size.
#[gpui_kit::test]
fn the_zoom_keys_size_a_notes_text(cx: &mut TestAppContext) {
    let vault = setup("zoom", cx);
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Home.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    let note = cx.update(|_, cx| view.read(cx).note().expect("the note"));
    let shown = cx.update(|_, cx| TabItem::tab_focus(view.read(cx), cx).unwrap());
    cx.update(|window, cx| window.focus(&shown, cx));
    let state = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let list = note.read(cx).list();
            let height: gpui_kit::Pixels = (0..list.item_count())
                .filter_map(|ix| list.bounds_for_item(ix))
                .map(|b| b.size.height)
                .sum();
            let s = gitviber_ui::Settings::get(cx);
            ((s.code_font_size, s.reading_font_size), f32::from(height))
        })
    };
    let (size, height) = state(cx);
    assert_eq!(size, (13.5, 18.0));
    cx.simulate_keystrokes("secondary-= secondary-=");
    show(&host, Some(view.clone().into()), cx);
    let (bigger, taller) = state(cx);
    assert_eq!(bigger, (13.5, 20.0));
    assert!(taller > height, "{taller} after {height}");
    cx.simulate_keystrokes("secondary-0");
    assert_eq!(state(cx).0, (13.5, 18.0));
}

#[gpui_kit::test]
fn an_svgs_preview_shows_what_was_typed(cx: &mut TestAppContext) {
    let vault = setup("svg", cx);
    let on_disk = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>"#;
    std::fs::write(Path::new(&vault).join("Pic.svg"), on_disk).unwrap();
    let (view, cx) = code_view(&vault, "Pic.svg", cx);
    let typed = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><circle r="5" cx="5" cy="5"/></svg>"#;
    type_all(&view, typed, cx);
    cx.update(|window, cx| view.update(cx, |t, cx| t.set_mode(Mode::Preview, window, cx)));
    cx.run_until_parked();
    let svg = cx.update(|_, cx| view.read(cx).svg().expect("the SVG preview"));
    assert_eq!(cx.update(|_, cx| svg.read(cx).source().to_string()), typed);
    assert!(dirty(&view, cx), "the typing is still unsaved");
    assert_eq!(
        std::fs::read_to_string(Path::new(&vault).join("Pic.svg")).unwrap(),
        on_disk
    );
}

#[gpui_kit::test]
fn media_embedded_in_a_note_plays_in_place_and_goes_with_it(cx: &mut TestAppContext) {
    let vault = setup("media", cx);
    std::fs::write(Path::new(&vault).join("clip.mp4"), b"not really a video").unwrap();
    std::fs::write(Path::new(&vault).join("doc.pdf"), b"%PDF-1.1\n").unwrap();
    std::fs::write(
        Path::new(&vault).join("Media.md"),
        "# Media\n\n![[clip.mp4|320x180]]\n\n![[doc.pdf]]\n",
    )
    .unwrap();
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Media.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    assert_eq!(live("MediaView"), 2, "{:?}", memory::live_counts());
    drop(view);
    show(&host, None, cx);
    assert_eq!(live("MediaView"), 0);
}

#[gpui_kit::test]
fn an_embedded_pdf_or_video_is_made_again_only_when_its_file_is_overwritten(
    cx: &mut TestAppContext,
) {
    let vault = setup("media-reload", cx);
    std::fs::write(Path::new(&vault).join("clip.mp4"), b"not really a video").unwrap();
    std::fs::write(Path::new(&vault).join("doc.pdf"), b"%PDF-1.1\n").unwrap();
    std::fs::write(
        Path::new(&vault).join("Media.md"),
        "# Media\n\n![[clip.mp4|320x180]]\n\n![[doc.pdf]]\n",
    )
    .unwrap();
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Media.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    let shown = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let note = view.read(cx).note().expect("the note");
            note.read(cx)
                .doc()
                .embeds()
                .iter()
                .map(|e| e.read(cx).media().map(|m| m.entity_id()))
                .collect::<Vec<_>>()
        })
    };
    let first = shown(cx);
    assert!(
        first.len() == 2 && first.iter().all(Option::is_some),
        "{first:?}"
    );
    // Another file changed, then the vault read again whole with nothing new: both play on.
    change(&vault, "Home.md", "other", cx);
    cx.update(|_, cx| {
        let change = VaultChanged {
            vault: vault.clone(),
            files: true,
            paths: vec![],
        };
        CoreEvents::global(cx).update(cx, |_, cx| cx.emit(Event::VaultChanged(change)));
    });
    show(&host, Some(view.clone().into()), cx);
    assert_eq!(shown(cx), first);
    // The PDF overwritten: its viewer is made again, the video's left playing.
    change(&vault, "doc.pdf", "%PDF-1.4\n% a longer one\n", cx);
    show(&host, Some(view.clone().into()), cx);
    let now = shown(cx);
    assert_eq!(now[0], first[0]);
    assert!(now[1].is_some() && now[1] != first[1], "{now:?} {first:?}");
    assert_eq!(live("MediaView"), 2, "{:?}", memory::live_counts());
}

#[gpui_kit::test]
fn cmd_g_steps_through_a_notes_matches_and_goes_on_without_its_box(cx: &mut TestAppContext) {
    use gitviber_ui::keymap::find;
    use std::cell::Cell;
    use std::rc::Rc;
    let vault = setup("find-next", cx);
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Home.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    let note = cx.update(|_, cx| view.read(cx).note().expect("the note"));
    let hits = |cx: &mut VisualTestContext| cx.update(|_, cx| note.read(cx).find_hits());
    // What a key gone on reaches: the app's own handler.
    let went_on = Rc::new(Cell::new(0));
    let (next_seen, prev_seen) = (went_on.clone(), went_on.clone());
    cx.update(|_, cx| {
        cx.on_action(move |_: &find::Next, _| next_seen.set(next_seen.get() + 1));
        cx.on_action(move |_: &find::Prev, _| prev_seen.set(prev_seen.get() + 1));
    });
    let shown = cx.update(|_, cx| TabItem::tab_focus(view.read(cx), cx).unwrap());
    cx.update(|window, cx| window.focus(&shown, cx));
    cx.simulate_keystrokes("secondary-f");
    cx.simulate_input("e");
    let (_, n) = hits(cx).unwrap();
    assert!(n > 3, "{n}");
    // From the box, and from the note itself.
    let (next, prev) = if cfg!(target_os = "macos") {
        ("cmd-g", "shift-cmd-g")
    } else {
        ("f3", "shift-f3")
    };
    cx.simulate_keystrokes(next);
    assert_eq!(hits(cx), Some((1, n)));
    let own = cx.update(|_, cx| note.read(cx).focus_handle().clone());
    cx.update(|window, cx| window.focus(&own, cx));
    cx.simulate_keystrokes(next);
    assert_eq!(hits(cx), Some((2, n)));
    cx.simulate_keystrokes(prev);
    cx.simulate_keystrokes(prev);
    cx.simulate_keystrokes(prev);
    assert_eq!(hits(cx), Some((n - 1, n)), "round to the last");
    assert_eq!(went_on.get(), 0, "the box took them");
    // Closed, the keys go on (⇧⌘G to the Git panel).
    cx.update(|window, cx| window.focus(&own, cx));
    cx.simulate_keystrokes("secondary-f escape");
    assert_eq!(hits(cx), None);
    cx.simulate_keystrokes(next);
    cx.simulate_keystrokes(prev);
    assert_eq!(went_on.get(), 2);
}

#[gpui_kit::test]
fn a_long_note_scrolls_from_the_keyboard_but_not_from_its_find_box(cx: &mut TestAppContext) {
    use gitviber_ui::keymap::scroll;
    let vault = setup("scroll-keys", cx);
    // A part a heading, the ones far down not measured until they come near.
    let long: String = (1..=12)
        .map(|i| {
            format!(
                "## Part {i}\n\n{}",
                "A paragraph of words to read.\n\n".repeat(15)
            )
        })
        .collect();
    std::fs::write(Path::new(&vault).join("Long.md"), long).unwrap();
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let view = cx.update(|window, cx| tab(&vault, "Long.md", window, cx));
    show(&host, Some(view.clone().into()), cx);
    let note = cx.update(|_, cx| view.read(cx).note().expect("the note"));
    let shown = cx.update(|_, cx| TabItem::tab_focus(view.read(cx), cx).unwrap());
    cx.update(|window, cx| window.focus(&shown, cx));
    // How far it's scrolled, how far it can be, the view's height, and the last part in view.
    let scrolled = |cx: &mut VisualTestContext| {
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        note.read_with(cx, |n, _| {
            let list = n.list();
            let view = list.viewport_bounds();
            let last = list
                .bounds_for_item(n.doc().len() - 1)
                .is_some_and(|b| b.intersects(&view));
            (
                f32::from(-list.scroll_px_offset_for_scrollbar().y),
                f32::from(list.max_offset_for_scrollbar().y),
                f32::from(view.size.height),
                last,
            )
        })
    };
    let (_, _, height, _) = scrolled(cx);
    assert!(height > 100., "{height}");
    cx.simulate_keystrokes("pagedown");
    let (top, ..) = scrolled(cx);
    assert!((top - height * scroll::PAGE).abs() < 0.5, "{top} {height}");
    cx.simulate_keystrokes("end");
    let (top, max, _, last) = scrolled(cx);
    assert!(
        last && top > height && (top - max).abs() < 0.5,
        "{top} of {max}"
    );
    // In the find box, they stay there.
    cx.simulate_keystrokes("secondary-f home pageup up");
    assert_eq!(scrolled(cx).0, top);
    cx.update(|window, cx| window.focus(&shown, cx));
    cx.simulate_keystrokes("home");
    assert_eq!(scrolled(cx).0, 0.);
}

/// An open vault section in a window, its vault's path.
fn section<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (
    String,
    Entity<Host>,
    Entity<VaultSection>,
    &'a mut VisualTestContext,
) {
    let vault = setup(name, cx);
    let (host, cx) = cx.add_window_view(|_, _| Host(None));
    let ctx = PanelContext {
        workspace: WeakEntity::new_invalid(),
        project: None,
    };
    let room = std::rc::Rc::new(std::cell::Cell::new(gpui_kit::px(400.)));
    let panel = cx.update(|window, cx| cx.new(|cx| VaultSection::new(&ctx, room, window, cx)));
    show(&host, Some(panel.clone().into()), cx);
    (vault, host, panel, cx)
}

fn rows(panel: &Entity<VaultSection>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| panel.read(cx).row_paths())
}

/// Closes the section and opens it again, with `Folder` and `assets` open in it, and runs what
/// needs no time to pass: the row counts it went through.
fn reopen(
    host: &Entity<Host>,
    panel: &Entity<VaultSection>,
    between: impl FnOnce(&mut VaultSection),
    cx: &mut VisualTestContext,
) -> Vec<usize> {
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.open_folder("Folder", cx);
            p.open_folder("assets", cx);
        })
    });
    show(host, Some(panel.clone().into()), cx);
    cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(cx)));
    show(host, Some(panel.clone().into()), cx);
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            between(p);
            p.toggle(cx)
        })
    });
    let mut seen = vec![rows(panel, cx).len()];
    while cx.executor().tick() {
        seen.push(rows(panel, cx).len());
    }
    seen.dedup();
    seen
}

const WHOLE: [&str; 7] = [
    "assets",
    "assets/pic.png",
    "Folder",
    "Folder/Deep.md",
    "Board.canvas",
    "Home.md",
    "Plan.md",
];

#[gpui_kit::test]
fn the_sections_rows_span_its_width_and_open_whole(cx: &mut TestAppContext) {
    let (_, host, panel, cx) = section("panel-rows", cx);
    // Every row is as wide as the section, a short name's ("Home") too: its hover and click.
    let width = cx.debug_bounds("vault-section").unwrap().size.width;
    for row in ["vault-row-0", "vault-row-3"] {
        assert_eq!(cx.debug_bounds(row).unwrap().size.width, width, "{row}");
    }
    // Opened again with folders it had open: the rows come in whole, not a folder at a time
    // (unbatched they went 0, 5, 6, 7).
    assert_eq!(reopen(&host, &panel, |_| {}, cx), [0, WHOLE.len()]);
    assert_eq!(rows(&panel, cx), WHOLE);
}

#[gpui_kit::test]
fn a_folder_that_fails_to_list_doesnt_hold_the_opening_rows(cx: &mut TestAppContext) {
    let (vault, host, panel, cx) = section("panel-failed", cx);
    // Gone while the section was closed (nothing watches it then): its listing fails, and the
    // rows come in at once, no deadline needed.
    let folder = Path::new(&vault).join("Folder");
    let gone = |_: &mut VaultSection| std::fs::remove_dir_all(folder).unwrap();
    assert_eq!(reopen(&host, &panel, gone, cx), [0, 5]);
    assert_eq!(
        rows(&panel, cx),
        [
            "assets",
            "assets/pic.png",
            "Board.canvas",
            "Home.md",
            "Plan.md"
        ]
    );
}

#[gpui_kit::test]
fn a_folder_that_never_lists_holds_the_opening_rows_only_briefly(cx: &mut TestAppContext) {
    let (_, host, panel, cx) = section("panel-stalled", cx);
    assert_eq!(reopen(&host, &panel, |p| p.stall("assets"), cx), [0]);
    cx.executor().advance_clock(OPENING_WAIT);
    // The others are drawn; the stalled folder shows open, its files not in yet.
    let mut want = WHOLE.to_vec();
    want.retain(|p| *p != "assets/pic.png");
    assert_eq!(rows(&panel, cx), want);
}

#[gpui_kit::test]
fn a_refresh_while_opening_doesnt_put_the_rows_off(cx: &mut TestAppContext) {
    let (_, host, panel, cx) = section("panel-churn", cx);
    assert_eq!(reopen(&host, &panel, |p| p.stall("assets"), cx), [0]);
    // The watcher lists the open folders again, over and over: the wait still ends on time.
    let step = OPENING_WAIT / 4;
    for _ in 0..3 {
        cx.executor().advance_clock(step);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
        cx.run_until_parked();
        assert!(rows(&panel, cx).is_empty());
    }
    cx.executor().advance_clock(step);
    assert_eq!(rows(&panel, cx).len(), WHOLE.len() - 1);
}

/// The explorer over a repo of `files` files, its vault section open at `size` (as dragged).
fn stacked<'a>(
    name: &str,
    files: usize,
    size: f32,
    cx: &'a mut TestAppContext,
) -> (AnyView, &'a mut VisualTestContext) {
    setup(name, cx);
    let repo = gitviber_ui::test_support::temp_dir(&format!("obsidian-{name}-repo"));
    for i in 0..files {
        std::fs::write(repo.join(format!("f{i:02}.txt")), "hi").unwrap();
    }
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .output()
        .unwrap();
    cx.update(|cx| Vaults::global(cx).update(cx, |m, cx| m.set_size(size, cx)));
    let (_, cx) = cx.add_window_view(|_, _| Host(None));
    let ws = cx.update(|window, cx| {
        let ws = cx.new(Workspace::new);
        Workspace::register_window(&ws, window, cx);
        ws.update(cx, |ws, cx| ws.open_project(repo.clone(), window, cx));
        ws
    });
    cx.run_until_parked();
    let explorer = cx.update(|window, cx| {
        Workspace::ensure_panel(&ws, gitviber_files::explorer::PANEL_ID, window, cx)
    });
    (explorer.unwrap().view(), cx)
}

/// Draws the explorer in a panel as wide as the owner's and `height` tall: the files' list,
/// the vault's header and the vault section, top and bottom.
fn stack(explorer: &AnyView, height: f32, cx: &mut VisualTestContext) -> [(f32, f32); 3] {
    for _ in 0..2 {
        let e = explorer.clone();
        cx.draw(
            gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
            gpui_kit::size(gpui_kit::px(470.), gpui_kit::px(height)),
            move |_, _| div().size_full().child(e),
        );
        cx.run_until_parked();
    }
    ["explorer-rows", "vault-header", "vault-section"].map(|key| {
        let b = cx.debug_bounds(key).expect(key);
        (f32::from(b.top()), f32::from(b.bottom()))
    })
}

/// The open vault's header, its five rows and the room under them for its menu.
const VAULT_ROWS: f32 = 28. + 4. + 6. * 24.;

#[gpui_kit::test]
fn the_files_reach_the_vault_header_and_a_short_vault_takes_only_its_rows(cx: &mut TestAppContext) {
    let (explorer, cx) = stacked("stack-short-vault", 40, 400., cx);
    for height in [700., 400.] {
        let [files, header, section] = stack(&explorer, height, cx);
        // The clipped files' list runs down to the header: no blank between (48pt was left).
        assert_eq!(files.1, header.0, "{height}");
        // Shorter than its size, the section is as tall as its rows; the files have the rest.
        assert_eq!(section, (height - VAULT_ROWS, height), "{height}");
    }
    // A size dragged under its rows is kept.
    cx.update(|_, cx| Vaults::global(cx).update(cx, |m, cx| m.set_size(100., cx)));
    let [files, header, section] = stack(&explorer, 700., cx);
    assert_eq!((files.1, header.0, section), (600., 600., (600., 700.)));
    // Too short a window takes the files down to their least, then the section.
    cx.update(|_, cx| Vaults::global(cx).update(cx, |m, cx| m.set_size(400., cx)));
    let [files, _, section] = stack(&explorer, 220., cx);
    assert_eq!((files, section), ((0., 80.), (80., 220.)));
}

#[gpui_kit::test]
fn short_files_leave_their_room_to_the_vault(cx: &mut TestAppContext) {
    let (explorer, cx) = stacked("stack-short-files", 1, 84., cx);
    // One file's row and the root menu's room under it: the files' least height. The vault, at
    // its least size, takes what they leave, and all its rows show.
    let [files, header, section] = stack(&explorer, 700., cx);
    assert_eq!((files, header.0, section), ((0., 80.), 80., (80., 700.)));
    assert!(f32::from(cx.debug_bounds("vault-row-4").unwrap().bottom()) <= 700.);
    // Closed, its header sits at the bottom, the files over all the rest.
    cx.update(|_, cx| Vaults::global(cx).update(cx, |m, cx| m.set_collapsed(true, cx)));
    let [files, header, _] = stack(&explorer, 700., cx);
    assert_eq!((files.1, header), (672., (672., 700.)));
}

/// The vault's news, as core's watcher sends it once files came, went or moved.
fn moved(vault: &str, paths: &[&str], cx: &mut VisualTestContext) {
    let change = VaultChanged {
        vault: vault.to_string(),
        files: true,
        paths: paths.iter().map(|p| p.to_string()).collect(),
    };
    cx.update(|_, cx| {
        CoreEvents::global(cx).update(cx, |_, cx| cx.emit(Event::VaultChanged(change)));
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// A pause in the typing, long enough for it to be kept.
fn pause(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

fn state(view: &Entity<VaultTab>, cx: &mut VisualTestContext) -> (String, bool, OnDisk, String) {
    cx.update(|_, cx| {
        let tab = view.read(cx);
        let editor = tab.editor().expect("the code view stays");
        let e = editor.read(cx);
        (tab.path().into(), e.is_dirty(), e.on_disk(), e.content(cx))
    })
}

#[gpui_kit::test]
fn typing_follows_a_note_moved_elsewhere(cx: &mut TestAppContext) {
    let vault = setup("moved", cx);
    let at = |rel: &str| Path::new(&vault).join(rel);
    let (view, cx) = code_view(&vault, "Plan.md", cx);
    type_all(&view, "mine\n", cx);
    // Renamed in Obsidian: its news names both paths.
    std::fs::rename(at("Plan.md"), at("Ideas.md")).unwrap();
    moved(&vault, &["Plan.md", "Ideas.md"], cx);
    let typed = |path: &str| (path.to_string(), true, OnDisk::Same, "mine\n".to_string());
    assert_eq!(state(&view, cx), typed("Ideas.md"));
    // Moved while no watcher tells: the save finds it, rather than make a second note.
    std::fs::rename(at("Ideas.md"), at("Folder/Ideas.md")).unwrap();
    save(&view, cx);
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(
        std::fs::read_to_string(at("Folder/Ideas.md")).unwrap(),
        "mine\n"
    );
    assert!(!at("Ideas.md").exists() && !at("Plan.md").exists());
    assert!(!dirty(&view, cx));
    // Nothing is left behind to come back under a name it had.
    cx.update(|_, cx| gitviber_ui::store::flush(cx));
    let kept = gitviber_ui::store::config_dir().join("vault-edits.json");
    assert!(!std::fs::read_to_string(kept).unwrap().contains("mine"));
}

#[gpui_kit::test]
fn typing_stays_when_its_note_is_deleted(cx: &mut TestAppContext) {
    let vault = setup("deleted", cx);
    let file = Path::new(&vault).join("Folder/Deep.md");
    let (view, cx) = code_view(&vault, "Folder/Deep.md", cx);
    type_all(&view, "mine\n", cx);
    std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    moved(&vault, &["Folder/Deep.md"], cx);
    let now = state(&view, cx);
    assert_eq!(
        (now.1, now.2, now.3.as_str()),
        (true, OnDisk::Deleted, "mine\n")
    );
    pause(cx);
    // The same after its tab was closed and opened again, in the rendered note too.
    let again = cx.update(|window, cx| tab(&vault, "Folder/Deep.md", window, cx));
    cx.run_until_parked();
    assert_eq!(state(&again, cx).2, OnDisk::Deleted);
    drop(again);
    cx.run_until_parked();
    // A save writes it back, its folder too, with nothing asked.
    save(&view, cx);
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n");
    assert_eq!(state(&view, cx).2, OnDisk::Same);
}

#[gpui_kit::test]
fn typing_says_when_its_note_changed_meanwhile(cx: &mut TestAppContext) {
    let vault = setup("stale", cx);
    let (view, cx) = code_view(&vault, "Plan.md", cx);
    type_all(&view, "mine\n", cx);
    change(&vault, "Plan.md", "theirs\n", cx);
    assert_eq!(state(&view, cx).2, OnDisk::Changed);
    pause(cx);
    // Typing from an earlier day over a newer note says so as it comes back.
    let again = cx.update(|window, cx| tab(&vault, "Plan.md", window, cx));
    cx.run_until_parked();
    assert_eq!(state(&again, cx).2, OnDisk::Changed);
    drop(again);
    cx.run_until_parked();
    // The note comes to hold what's typed: nothing is unsaved any more.
    change(&vault, "Plan.md", "mine\n", cx);
    let now = state(&view, cx);
    assert_eq!((now.1, now.2), (false, OnDisk::Same));
}

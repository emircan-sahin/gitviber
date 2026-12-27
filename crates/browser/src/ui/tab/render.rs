//! The tab's bars and its page area: address and tools, device, find, downloads, console, and
//! the area the page's view lies over (or its picture, a placeholder, a device's frame).

use super::*;
use crate::reader::Font;
use gitviber_ui::widgets::{chord_kbd, command_kbd, find_option_kbd};
use gitviber_ui::Settings;
use gpui::{MouseButton, ObjectFit, StyledImage as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::menu::PopupMenu;

/// Which edge of the page area an Ask box is placed from, and how far.
#[derive(Debug, PartialEq)]
enum Edge {
    Top(f32),
    Bottom(f32),
}

/// Below its anchor while the box fits; else on the area's bottom edge, so a question that grows
/// grows up; at the top when the area is shorter than the box.
fn ask_edge(at: f32, height: f32, area: f32) -> Edge {
    if at + height <= area {
        Edge::Top(at)
    } else if height + 8. <= area {
        Edge::Bottom(4.)
    } else {
        Edge::Top(4.)
    }
}

/// The page's px from its viewport's top left, in the tab's px: where a pick's mark goes.
struct Mark {
    left: f32,
    top: f32,
    w: f32,
    h: f32,
}

/// A find box's option key (⌥⌘C, ⌥⌘W, ⌥⌘R; Alt+ elsewhere): its letter.
fn option_key(k: &gpui::Keystroke) -> Option<char> {
    let m = &k.modifiers;
    let held = if cfg!(target_os = "macos") {
        m.alt && m.platform && !m.control && !m.shift
    } else {
        m.alt && !m.control && !m.platform && !m.shift
    };
    let c = k
        .key
        .chars()
        .next()
        .filter(|_| k.key.chars().count() == 1)?;
    (held && matches!(c, 'c' | 'w' | 'r')).then_some(c)
}

/// The saved sessions menu: encrypted sessions (global and for this repo), plus Chrome/Safari/Firefox
/// JSON import and one-click promotion between project and global scope.
fn session_items(
    mut menu: PopupMenu,
    tab: &WeakEntity<BrowserTab>,
    sessions: Option<&[(String, crate::Scope, String, usize)]>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let import_project = tab.clone();
    let import_global = tab.clone();
    menu = menu
        .item(
            PopupMenuItem::new("Import Cookies JSON (this project)…").on_click(
                move |_, window, cx| {
                    let _ = import_project.update(cx, |this, cx| {
                        this.import_session_from_dialog(crate::Scope::Project, window, cx)
                    });
                },
            ),
        )
        .item(
            PopupMenuItem::new("Import Global Cookies JSON (all projects)…").on_click(
                move |_, window, cx| {
                    let _ = import_global.update(cx, |this, cx| {
                        this.import_session_from_dialog(crate::Scope::Global, window, cx)
                    });
                },
            ),
        )
        .separator();

    let add_entry = |menu: PopupMenu,
                     name: &str,
                     scope: crate::Scope,
                     origin: &str,
                     cookies: usize,
                     window: &mut Window,
                     cx: &mut Context<PopupMenu>| {
        let host = ::url::Url::parse(origin)
            .ok()
            .and_then(|u| u.host_str().map(String::from))
            .unwrap_or_else(|| origin.to_string());
        let label = format!("{name}  ·  {host}  ({cookies} cookies)");
        let sub_tab = tab.clone();
        let name = name.to_string();
        let origin = origin.to_string();
        menu.submenu(label, window, cx, move |sub, _, _| {
            let open_tab = sub_tab.clone();
            let open_name = name.clone();
            let scope_tab = sub_tab.clone();
            let scope_name = name.clone();
            let (scope_label, next_scope) = match scope {
                crate::Scope::Project => ("Make global (all projects)", crate::Scope::Global),
                crate::Scope::Global => ("Move to this project only", crate::Scope::Project),
            };
            let copy_tab = sub_tab.clone();
            let copy_cmd = format!("gitviber browser tab new {name} {origin} --session {name}");
            let copy_name = name.clone();
            let del_tab = sub_tab.clone();
            let del_name = name.clone();
            let del_label = match scope {
                crate::Scope::Global => "Delete global session",
                crate::Scope::Project => "Delete session",
            };
            sub.item(
                PopupMenuItem::new(format!("Open {origin} (with session)")).on_click(
                    move |_, window, cx| {
                        let _ = open_tab.update(cx, |this, cx| {
                            this.open_saved_session(open_name.clone(), scope, window, cx)
                        });
                    },
                ),
            )
            .item(
                PopupMenuItem::new(scope_label).on_click(move |_, window, cx| {
                    let _ = scope_tab.update(cx, |this, cx| {
                        this.set_session_scope(scope_name.clone(), next_scope, window, cx)
                    });
                }),
            )
            .item(
                PopupMenuItem::new(format!("Copy `--session {copy_name}` command")).on_click(
                    move |_, window, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_cmd.clone()));
                        let _ = copy_tab.update(cx, |this, cx| {
                            this.toast(
                                Toast::success(format!("Copied command for `{copy_name}`.")),
                                window,
                                cx,
                            );
                        });
                    },
                ),
            )
            .separator()
            .item(
                PopupMenuItem::new(del_label).on_click(move |_, window, cx| {
                    let _ = del_tab.update(cx, |this, cx| {
                        this.delete_session(del_name.clone(), scope, window, cx)
                    });
                }),
            )
        })
    };

    match sessions {
        None => {
            menu = menu.label("Loading saved sessions…");
        }
        Some([]) => {
            menu = menu.label("No saved sessions yet (auto-saves on login handoff)");
        }
        Some(list) => {
            let globals: Vec<_> = list
                .iter()
                .filter(|(_, sc, _, _)| *sc == crate::Scope::Global)
                .collect();
            let locals: Vec<_> = list
                .iter()
                .filter(|(_, sc, _, _)| *sc == crate::Scope::Project)
                .collect();
            if !globals.is_empty() {
                menu = menu.label("Global — all projects (AES-256-GCM)");
                for (name, scope, origin, cookies) in &globals {
                    menu = add_entry(menu, name, *scope, origin, *cookies, window, cx);
                }
            }
            if !locals.is_empty() {
                if !globals.is_empty() {
                    menu = menu.separator();
                }
                menu = menu.label("This project (AES-256-GCM)");
                for (name, scope, origin, cookies) in &locals {
                    menu = add_entry(menu, name, *scope, origin, *cookies, window, cx);
                }
            }
        }
    }
    menu.separator().item(
        PopupMenuItem::new("Clear Browsing Data…").on_click(|_, window, cx| {
            window.dispatch_action(Box::new(gitviber_ui::keymap::browser::ClearData), cx);
        }),
    )
}

/// The saved sessions menu, read as it opens and filled in once known.
fn sessions_menu_items(
    menu: PopupMenu,
    tab: &WeakEntity<BrowserTab>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let read_from = tab.clone();
    cx.spawn_in(window, async move |menu, cx| {
        let Ok(read) = read_from.update(cx, |tab, cx| tab.read_sessions(cx)) else {
            return;
        };
        let list = read.await;
        let _ = menu.update_in(cx, |menu, window, cx| {
            menu.rebuild(window, cx, |menu, window, cx| {
                session_items(menu, &read_from, Some(&list), window, cx)
            })
        });
    })
    .detach();
    session_items(menu, tab, None, window, cx)
}

/// The ports menu, read as it opens and filled in once known: a dev server just started is
/// found.
fn ports_menu_items(
    menu: PopupMenu,
    tab: &WeakEntity<BrowserTab>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let read_from = tab.clone();
    cx.spawn_in(window, async move |menu, cx| {
        let Ok(read) = read_from.update_in(cx, |tab, window, cx| tab.read_ports(window, cx)) else {
            return;
        };
        let ports = read.await;
        let _ = menu.update_in(cx, |menu, window, cx| {
            menu.rebuild(window, cx, |menu, _, _| {
                port_items(menu, &read_from, Some(&ports))
            })
        });
    })
    .detach();
    port_items(menu, tab, None)
}

/// Where the tab can go: a split, the main area, a window of its own.
fn layout_items(
    menu: PopupMenu,
    workspace: &WeakEntity<Workspace>,
    key: &SharedString,
    in_secondary: bool,
) -> PopupMenu {
    let (ws_r, ws_b, ws_m) = (workspace.clone(), workspace.clone(), workspace.clone());
    let (k_r, k_b, k_m) = (key.clone(), key.clone(), key.clone());
    menu.label("Dock & Split")
        .item(
            PopupMenuItem::new("Split Right")
                .icon(IconName::Columns2)
                .on_click(move |_, window, cx| {
                    let _ = ws_r.update(cx, |ws, cx| {
                        ws.move_tab_to_secondary(
                            &k_r,
                            Some(gitviber_ui::state::SplitAxis::Right),
                            window,
                            cx,
                        );
                    });
                }),
        )
        .item(
            PopupMenuItem::new("Split Down")
                .icon(IconName::Rows2)
                .on_click(move |_, window, cx| {
                    let _ = ws_b.update(cx, |ws, cx| {
                        ws.move_tab_to_secondary(
                            &k_b,
                            Some(gitviber_ui::state::SplitAxis::Bottom),
                            window,
                            cx,
                        );
                    });
                }),
        )
        .when(in_secondary, |m| {
            m.item(
                PopupMenuItem::new("Move to Main Area")
                    .icon(IconName::ArrowLeft)
                    .on_click(move |_, window, cx| {
                        let _ = ws_m.update(cx, |ws, cx| {
                            ws.move_tab_to_primary(&k_m, window, cx);
                        });
                    }),
            )
        })
        .separator()
        .item(
            PopupMenuItem::new("Pop Out to Window")
                .icon(IconName::SquareArrowOutUpRight)
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(gitviber_ui::actions::tab::PopOut), cx);
                }),
        )
}

/// The least the address box keeps: the tool buttons past its room fold into the "…" menu.
pub(super) const ADDRESS_MIN: f32 = 200.;

/// A tool button of the address row, and what its entry in the "…" menu is called.
#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Reader,
    ReaderText,
    Pick,
    Console,
    Zoom,
    Scheme,
    Device,
    Sessions,
    Ports,
    Layout,
    External,
}

struct ToolButton {
    tool: Tool,
    name: SharedString,
    icon: IconName,
    /// Stays in sight however narrow the row is.
    on: bool,
    width: Pixels,
    button: AnyElement,
}

/// Which of `tools` (width, on) go into the menu for the row to fit in `room`: the last first,
/// none that's on. `more` is the menu button's own width.
pub(super) fn folded(tools: &[(Pixels, bool)], room: Pixels, more: Pixels) -> Vec<bool> {
    let mut out = vec![false; tools.len()];
    let mut used = tools.iter().fold(px(0.), |sum, (width, _)| sum + *width);
    if used <= room {
        return out;
    }
    used += more;
    for (i, (width, on)) in tools.iter().enumerate().rev() {
        if used <= room {
            break;
        }
        if !on {
            out[i] = true;
            used -= *width;
        }
    }
    out
}

/// The "…" menu: the folded buttons by name, in the row's order.
fn more_items(
    mut menu: PopupMenu,
    tools: &[(Tool, SharedString, IconName)],
    tab: &WeakEntity<BrowserTab>,
    layout: Option<(WeakEntity<Workspace>, SharedString, bool)>,
    can_open: bool,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    for (tool, name, icon) in tools {
        let (tool, tab) = (*tool, tab.clone());
        let item = |act: fn(&mut BrowserTab, &mut Window, &mut Context<BrowserTab>)| {
            let tab = tab.clone();
            PopupMenuItem::new(name.clone())
                .icon(*icon)
                .on_click(move |_, window, cx| {
                    let _ = tab.update(cx, |this, cx| act(this, window, cx));
                })
        };
        let icon_shown = Some(Icon::new(*icon));
        menu = match tool {
            Tool::Reader => menu.item(item(|this, window, cx| this.toggle_reader(window, cx))),
            Tool::Pick => menu.item(item(|this, window, cx| this.set_picking(true, window, cx))),
            Tool::Console => menu.item(item(|this, _, cx| this.toggle_console(cx))),
            Tool::Zoom => menu.item(item(|this, window, cx| this.zoom_by(0, window, cx))),
            Tool::Scheme => menu.item(item(|this, window, cx| this.cycle_scheme(window, cx))),
            Tool::Device => menu.item(item(|this, window, cx| this.toggle_device(window, cx))),
            Tool::External => menu
                .item(item(|this, window, cx| this.open_outside(window, cx)).disabled(!can_open)),
            Tool::ReaderText => {
                menu.submenu_with_icon(icon_shown, name.clone(), window, cx, move |sub, _, cx| {
                    reader_text_items(sub, &tab, cx)
                })
            }
            Tool::Sessions => menu.submenu_with_icon(
                icon_shown,
                name.clone(),
                window,
                cx,
                move |sub, window, cx| sessions_menu_items(sub, &tab, window, cx),
            ),
            Tool::Ports => menu.submenu_with_icon(
                icon_shown,
                name.clone(),
                window,
                cx,
                move |sub, window, cx| ports_menu_items(sub, &tab, window, cx),
            ),
            Tool::Layout => {
                let layout = layout.clone();
                menu.submenu_with_icon(icon_shown, name.clone(), window, cx, move |sub, _, _| {
                    match &layout {
                        Some((ws, key, in_secondary)) => layout_items(sub, ws, key, *in_secondary),
                        None => sub,
                    }
                })
            }
        };
    }
    menu
}

/// The ports menu: what this worktree's terminals serve, or that it's being read (None).
fn port_items(
    mut menu: PopupMenu,
    tab: &WeakEntity<BrowserTab>,
    ports: Option<&[Port]>,
) -> PopupMenu {
    menu = menu.label(match ports {
        None => "Looking for ports…",
        Some([]) => "No terminal here serves a port",
        Some(_) => "Served by this worktree's terminals",
    });
    for p in ports.unwrap_or_default() {
        let tab = tab.clone();
        let url = url::port_url(p.port);
        menu = menu.item(
            PopupMenuItem::new(format!("localhost:{}  {}", p.port, p.process)).on_click(
                move |_, window, cx| {
                    let _ = tab.update(cx, |this, cx| this.open_url(&url, window, cx));
                },
            ),
        );
    }
    menu
}

/// Reader mode's text menu: its size and face, as kept now.
fn reader_text_items(menu: PopupMenu, tab: &WeakEntity<BrowserTab>, cx: &App) -> PopupMenu {
    let text = super::super::store::reader_text(cx);
    let item = |label: &'static str, on: bool, checked: bool, change: fn(Text) -> Text| {
        let tab = tab.clone();
        PopupMenuItem::new(label)
            .disabled(!on)
            .checked(checked)
            .on_click(move |_, _, cx| {
                let _ = tab.update(cx, |this, cx| this.reader_text(change, cx));
            })
    };
    let (bigger, smaller) = (|t: Text| t.step(1), |t: Text| t.step(-1));
    let reset = |t: Text| Text {
        size: Text::default().size,
        ..t
    };
    let serif = |t: Text| Text {
        font: Font::Serif,
        ..t
    };
    let sans = |t: Text| Text {
        font: Font::Sans,
        ..t
    };
    let custom = text.size != Text::default().size;
    menu.item(item("Larger Text", !text.largest(), false, bigger))
        .item(item("Smaller Text", !text.smallest(), false, smaller))
        .item(item("Default Size", custom, false, reset))
        .separator()
        .item(item("Serif", true, text.font == Font::Serif, serif))
        .item(item("Sans Serif", true, text.font == Font::Sans, sans))
}

/// A phone's status bar, upright: the time on the left, signal, Wi-Fi and battery on the right,
/// the camera between them, each a little below the middle as phones draw them.
fn status_bar(f: &Fitted) -> AnyElement {
    let (top, w) = (f.bars.0 as f32, f.screen.w as f32);
    let glyph = (top * 0.32).min(17. * f.scale as f32);
    let third = || {
        h_flex()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(w / 3.))
            .pt(px(top * 0.15))
            .justify_center()
    };
    let signal = h_flex()
        .items_end()
        .gap(px(glyph * 0.12))
        .children([0.3, 0.5, 0.7, 0.9].map(|h| {
            div()
                .w(px(glyph * 0.18))
                .h(px(glyph * h * 0.8))
                .rounded(px(glyph * 0.05))
                .bg(gpui::black())
        }));
    let battery = h_flex()
        .items_center()
        .child(
            div()
                .w(px(glyph * 1.5))
                .h(px(glyph * 0.72))
                .p(px(glyph * 0.1))
                .rounded(px(glyph * 0.2))
                .border_1()
                .border_color(gpui::black().opacity(0.4))
                .child(
                    div()
                        .size_full()
                        .rounded(px(glyph * 0.08))
                        .bg(gpui::black()),
                ),
        )
        .child(
            div()
                .w(px(glyph * 0.1))
                .h(px(glyph * 0.25))
                .rounded_r(px(glyph * 0.05))
                .bg(gpui::black().opacity(0.4)),
        );
    div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(top))
        .text_color(gpui::black())
        .child(
            third()
                .left_0()
                .text_size(px(glyph))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child("9:41"),
        )
        .child(
            third()
                .right_0()
                .gap(px(glyph * 0.3))
                .child(signal)
                .child(Icon::new(IconName::Wifi).size(px(glyph * 0.85)))
                .child(battery),
        )
        .into_any_element()
}

fn icon_button(id: &'static str, icon: IconName, tip: impl Into<SharedString>) -> Button {
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(Icon::new(icon))
        .tooltip(tip)
}

fn placeholder(
    t: &AppTheme,
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    action: Option<AnyElement>,
) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .child(
            div()
                .text_size(px(13.))
                .text_color(t.foreground)
                .child(title.into()),
        )
        .children(detail.map(|d| {
            div()
                .max_w(px(420.))
                .text_size(px(11.5))
                .text_color(t.muted_foreground)
                .child(d)
        }))
        .children(action)
        .into_any_element()
}

impl Focusable for BrowserTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TabItem for BrowserTab {
    /// The page is a native view placed from its paint, which a cached frame skips.
    fn cacheable(&self, _: &App) -> bool {
        false
    }

    fn tab_title(&self, cx: &App) -> SharedString {
        self.page_title(cx)
            .unwrap_or_else(|| page_label(&self.current_url(cx)))
            .into()
    }

    /// A page named by its title has its host beside it.
    fn tab_detail(&self, cx: &App) -> Option<SharedString> {
        self.page_title(cx)?;
        let url = self.current_url(cx);
        let host = page_host(&url);
        (!host.is_empty()).then(|| host.to_string().into())
    }

    fn tab_icon(&self, cx: &App) -> TabIcon {
        let agents = self
            .page_info(cx)
            .is_some_and(|p| p.agent.is_some() && !p.taken && !p.released);
        TabIcon::Icon(if agents {
            IconName::Bot
        } else {
            IconName::Globe
        })
    }

    fn tab_tooltip(&self, cx: &App) -> Option<SharedString> {
        let page = page_label(&self.current_url(cx));
        let info = self.page_info(cx);
        Some(match info {
            Some(p) if p.handoff && p.taken && !p.released => match &p.handoff_reason {
                Some(reason) => format!("{page}\n{reason} (private while yours)").into(),
                None if p.shown_by.is_some() => format!(
                    "{page}\nOpened for you by an agent in a terminal (private while yours)"
                )
                .into(),
                None => {
                    format!("{page}\nHanded off to you by an agent (private while yours)").into()
                }
            },
            Some(p) if p.shown_by.is_some() => {
                format!("{page}\nOpened for you by an agent in a terminal").into()
            }
            Some(p) if p.agent.is_some() && !p.released => {
                format!("{page}\nOpened by the agent in a terminal pane").into()
            }
            _ => page.into(),
        })
    }

    fn tab_focus(&self, _: &App) -> Option<FocusHandle> {
        Some(if self.page_had_keys {
            self.page_focus.clone()
        } else {
            self.focus.clone()
        })
    }

    /// An agent's page while Settings → Browser → Show agents' tabs is off, unless the user took
    /// it or its pane closed: it keeps running out of the strip.
    fn hidden(&self, cx: &App) -> bool {
        !Settings::get(cx).browser_show_agent_tabs
            && self
                .page_info(cx)
                .is_some_and(|p| p.agent.is_some() && !p.taken && !p.released)
    }

    /// A page an agent opened can't come back as it was.
    fn reopenable(&self, cx: &App) -> bool {
        self.page_info(cx)
            .is_none_or(|p| p.agent.is_none() && p.shown_by.is_none())
    }
}

impl BrowserTab {
    fn address_bar(&mut self, t: &AppTheme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state(cx).cloned();
        let current = self.current_url(cx);
        let can_back = state.as_ref().is_some_and(|s| s.can_back);
        let can_forward = state.as_ref().is_some_and(|s| s.can_forward);
        let loading = state.as_ref().is_some_and(|s| s.loading);
        let progress = state.as_ref().map_or(0.0, |s| s.progress);
        let insecure = state.as_ref().is_some_and(|s| s.insecure);
        let info = self.page_info(cx);
        let (errors, warnings) = info.map_or((0, 0), |p| (p.errors, p.warnings));
        let capture = Settings::get(cx).browser_console;
        let reload = if loading {
            icon_button("stop", IconName::X, "Stop")
                .on_click(cx.listener(|this, _, window, cx| this.go(Go::Stop, window, cx)))
        } else {
            icon_button(
                "reload",
                IconName::RotateCw,
                if cfg!(target_os = "macos") {
                    "Reload (⇧-click: past the cache)"
                } else {
                    "Reload (Shift-click: past the cache)"
                },
            )
            .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                let hard = e.modifiers().shift;
                this.go(if hard { Go::HardReload } else { Go::Reload }, window, cx)
            }))
        };
        let weak = cx.weak_entity();
        let sessions_menu = icon_button(
            "sessions",
            IconName::Lock,
            "Saved sessions (encrypted) & cookie import",
        )
        .dropdown_menu(move |menu, window, cx| sessions_menu_items(menu, &weak, window, cx));
        let weak = cx.weak_entity();
        let ports_menu = icon_button("ports", IconName::Network, "Ports the terminals serve")
            .dropdown_menu(move |menu, window, cx| ports_menu_items(menu, &weak, window, cx));
        let console = capture.then(|| {
            let count = if errors > 0 { errors } else { warnings };
            let (icon, tip) = if errors > 0 {
                (IconName::CircleX, format!("{errors} errors on the page"))
            } else if warnings > 0 {
                (
                    IconName::TriangleAlert,
                    format!("{warnings} warnings on the page"),
                )
            } else {
                (IconName::TriangleAlert, "The page's console".to_string())
            };
            let mut b = Button::new("console")
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .tooltip(tip)
                .selected(self.console_open)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_console(cx)));
            if count > 0 {
                b = b.label(if count > 99 {
                    "99+".to_string()
                } else {
                    count.to_string()
                });
            }
            b
        });
        let scheme = match self.saved.scheme {
            None => (IconName::SunMoon, "Page as the app (click for light)"),
            Some(Scheme::Light) => (IconName::Sun, "Page light (click for dark)"),
            Some(Scheme::Dark) => (IconName::Moon, "Page dark (click for as the app)"),
        };
        let zoom = (self.saved.device.is_none() && self.saved.zoom != 1.0).then(|| {
            Button::new("zoom")
                .ghost()
                .xsmall()
                .label(devices::zoom_label(self.saved.zoom))
                .tooltip("Actual Size")
                .on_click(cx.listener(|this, _, window, cx| this.zoom_by(0, window, cx)))
        });
        let reading = state.as_ref().is_some_and(|s| s.reader);
        let reader = reader_next(state.as_ref(), false).map(|on| {
            icon_button(
                "reader",
                IconName::BookOpenText,
                if on {
                    "Reader mode"
                } else {
                    "Leave reader mode"
                },
            )
            .tooltip_key_binding(command_kbd("browser.toggleReader", cx))
            .selected(!on)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_reader(window, cx)))
        });
        let weak = cx.weak_entity();
        let reader_text = reading.then(|| {
            Button::new("reader-text")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::ALargeSmall))
                .tooltip("Reader text")
                .dropdown_menu(move |menu, _, cx| reader_text_items(menu, &weak, cx))
        });
        let width = relative(progress.max(0.05) as f32);

        // The tool buttons, in the row's order.
        let rem = window.rem_size();
        let gap = px(2.);
        let square = gpui::rems(1.5).to_pixels(rem) + gap;
        // A button with a label beside or instead of its icon, by the label's length.
        let labelled = |chars: usize| gpui::rems(1.75 + 0.5 * chars as f32).to_pixels(rem) + gap;
        let mut tools = Vec::new();
        let mut add = |tool, name: &str, icon, on, width, button: AnyElement| {
            tools.push(ToolButton {
                tool,
                name: name.to_string().into(),
                icon,
                on,
                width,
                button,
            });
        };
        if let Some(button) = reader {
            let on = reader_next(state.as_ref(), false) == Some(false);
            let button = button.into_any_element();
            add(
                Tool::Reader,
                "Reader mode",
                IconName::BookOpenText,
                on,
                square,
                button,
            );
        }
        if let Some(button) = reader_text {
            let button = button.into_any_element();
            add(
                Tool::ReaderText,
                "Reader text",
                IconName::ALargeSmall,
                false,
                square,
                button,
            );
        }
        let pick = icon_button(
            "pick",
            IconName::Crosshair,
            if self.picking {
                "Stop picking"
            } else {
                "Pick an element for the agent"
            },
        )
        .tooltip_key_binding(if self.picking {
            chord_kbd("escape")
        } else {
            command_kbd("browser.pick", cx)
        })
        .selected(self.picking)
        .on_click(cx.listener(|this, _, window, cx| {
            let on = !this.picking;
            this.set_picking(on, window, cx)
        }));
        let on = self.picking;
        add(
            Tool::Pick,
            "Pick an element for the agent",
            IconName::Crosshair,
            on,
            square,
            pick.into_any_element(),
        );
        if let Some(button) = console {
            let count = if errors > 0 { errors } else { warnings };
            let (icon, name) = match (errors, warnings) {
                (0, 0) => (IconName::TriangleAlert, "The page's console".to_string()),
                (0, _) => (
                    IconName::TriangleAlert,
                    format!("Console: {warnings} warnings"),
                ),
                _ => (IconName::CircleX, format!("Console: {errors} errors")),
            };
            let width = match count {
                0 => square,
                n => labelled(n.min(100).to_string().len()),
            };
            let open = self.console_open;
            add(
                Tool::Console,
                &name,
                icon,
                open,
                width,
                button.into_any_element(),
            );
        }
        // Shown only while the page isn't at its actual size.
        if let Some(button) = zoom {
            let width = labelled(devices::zoom_label(self.saved.zoom).len());
            let button = button.into_any_element();
            add(
                Tool::Zoom,
                "Actual Size",
                IconName::ZoomIn,
                true,
                width,
                button,
            );
        }
        // WPE shows every page light or dark at once, as the app is: no tab of its own.
        if !cfg!(target_os = "linux") {
            let set = self.saved.scheme.is_some();
            let button = icon_button("scheme", scheme.0, scheme.1)
                .selected(set)
                .on_click(cx.listener(|this, _, window, cx| this.cycle_scheme(window, cx)))
                .into_any_element();
            // In the menu only while unset, where a pick makes the page light.
            add(
                Tool::Scheme,
                "Show page light",
                scheme.0,
                set,
                square,
                button,
            );
        }
        let device = self.saved.device.is_some();
        let button = icon_button(
            "device",
            IconName::TabletSmartphone,
            if device {
                "Leave device mode"
            } else {
                "Device mode"
            },
        )
        .tooltip_key_binding(command_kbd("browser.toggleDevice", cx))
        .selected(device)
        .debug_selector(|| "tool-device".into())
        .on_click(cx.listener(|this, _, window, cx| this.toggle_device(window, cx)))
        .into_any_element();
        add(
            Tool::Device,
            "Device mode",
            IconName::TabletSmartphone,
            device,
            square,
            button,
        );
        add(
            Tool::Sessions,
            "Saved sessions & cookie import",
            IconName::Lock,
            false,
            square,
            sessions_menu.into_any_element(),
        );
        add(
            Tool::Ports,
            "Ports the terminals serve",
            IconName::Network,
            false,
            square,
            ports_menu.into_any_element(),
        );
        let layout = self.docked_workspace(window, cx).map(|ws| {
            let key: SharedString = self.key().into();
            let in_secondary = ws.read(cx).secondary_tabs().get(&key).is_some();
            (ws.downgrade(), key, in_secondary)
        });
        if let Some((ws, key, in_secondary)) = layout.clone() {
            let button = icon_button("browser-layout", IconName::Columns2, "Move browser tab")
                .dropdown_menu(move |menu, _, _| layout_items(menu, &ws, &key, in_secondary))
                .into_any_element();
            add(
                Tool::Layout,
                "Move browser tab",
                IconName::Columns2,
                false,
                square,
                button,
            );
        }
        let can_open = current != BLANK;
        let button = icon_button("external", IconName::ExternalLink, "Open in Browser")
            .disabled(!can_open)
            .on_click(cx.listener(|this, _, window, cx| this.open_outside(window, cx)))
            .into_any_element();
        add(
            Tool::External,
            "Open in Browser",
            IconName::ExternalLink,
            false,
            square,
            button,
        );

        // What the tools can have: the row less its padding, back, forward, reload, the address
        // box with its margins and the warnings beside it.
        let mut room = self.bar_width - px(12.) - square * 3. - px(ADDRESS_MIN) - px(8.);
        if self.invalid {
            room -= gpui::rems(5.75).to_pixels(rem) + gap;
        }
        if insecure {
            room -= px(22.) + gap;
        }
        // Not measured yet: everything, until the row's width is known.
        let folded = if self.bar_width > px(0.) {
            let widths: Vec<(Pixels, bool)> = tools.iter().map(|t| (t.width, t.on)).collect();
            folded(&widths, room, square)
        } else {
            vec![false; tools.len()]
        };
        let mut shown = Vec::new();
        let mut in_menu = Vec::new();
        for (tool, fold) in tools.into_iter().zip(folded) {
            if fold {
                in_menu.push((tool.tool, tool.name, tool.icon));
            } else {
                shown.push(tool.button);
            }
        }
        let more = (!in_menu.is_empty()).then(|| {
            let tab = cx.weak_entity();
            icon_button("more", IconName::Ellipsis, "More")
                .debug_selector(|| "tool-more".into())
                .dropdown_menu(move |menu, window, cx| {
                    more_items(menu, &in_menu, &tab, layout.clone(), can_open, window, cx)
                })
        });
        h_flex()
            .relative()
            .h(t.scaled(34.))
            .overflow_hidden()
            .flex_none()
            .px(px(6.))
            .gap(gap)
            .border_b_1()
            .border_color(t.border)
            .child(gitviber_ui::widgets::watch_width(
                cx.weak_entity(),
                self.bar_width,
                |this: &mut BrowserTab, width, _| this.bar_width = width,
            ))
            .child(
                icon_button("back", IconName::ArrowLeft, "Back")
                    .disabled(!can_back)
                    .on_click(cx.listener(|this, _, window, cx| this.go(Go::Back, window, cx))),
            )
            .child(
                icon_button("forward", IconName::ArrowRight, "Forward")
                    .disabled(!can_forward)
                    .on_click(cx.listener(|this, _, window, cx| this.go(Go::Forward, window, cx))),
            )
            .child(reload)
            .child(
                div()
                    .debug_selector(|| "address".into())
                    .flex_1()
                    .min_w_0()
                    .mx(px(4.))
                    .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.editing = false;
                        this.keys_to_page(window, cx);
                        cx.stop_propagation();
                    }))
                    .child(
                        Input::new(&self.address)
                            .xsmall()
                            .font_family(t.fonts.code.clone()),
                    ),
            )
            .when(self.invalid, |bar| {
                bar.child(
                    div()
                        .flex_none()
                        .mr(px(4.))
                        .whitespace_nowrap()
                        .text_size(gpui::rems(0.71875))
                        .text_color(t.destructive)
                        .child("Not an address"),
                )
            })
            .when(insecure, |bar| {
                bar.child(
                    div()
                        .id("insecure")
                        .px(px(4.))
                        .text_color(t.modified)
                        .child(Icon::new(IconName::ShieldAlert).size(px(14.)))
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                "Its self-signed certificate is let through on this machine only",
                            )
                            .build(window, cx)
                        }),
                )
            })
            .children(shown)
            .children(more)
            .when(loading, |bar| {
                bar.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .h(px(1.))
                        .w(width)
                        .bg(t.primary),
                )
            })
            .into_any_element()
    }

    /// The page in the system's browser.
    fn open_outside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.current_url(cx);
        if let Err(e) = gitviber_core::launch::open_url(&url) {
            self.toast(Toast::error(e).title("Could not open the link"), window, cx);
        }
    }

    fn handoff_bar(&self, t: &AppTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let info = self.page_info(cx)?;
        if !info.taken || info.released {
            return None;
        }
        let is_handoff = info.handoff;
        let (icon, accent, headline, subtitle, button_id, button_label) = if is_handoff {
            let headline = match &info.handoff_reason {
                Some(reason) => reason.clone(),
                None if info.shown_by.is_some() => "Opened for you by an agent".to_string(),
                None => "An agent handed this tab to you".to_string(),
            };
            (
                IconName::ShieldCheck,
                t.primary,
                headline,
                "Private while yours — agent cannot read or record this tab; \
                 login auto-saves encrypted on return",
                "handoff-give-back",
                "Done — give back to agent",
            )
        } else {
            (
                IconName::Bot,
                t.modified,
                "Agent paused — you have control of this tab".to_string(),
                "The agent is waiting while you interact. Click Give back to resume.",
                "give-back",
                "Give back to agent",
            )
        };
        Some(
            h_flex()
                .id("handoff-banner")
                .min_h(t.scaled(36.))
                .flex_none()
                .items_center()
                .px(px(10.))
                .py(px(5.))
                .gap(px(8.))
                .border_b_1()
                .border_color(accent.opacity(0.35))
                .bg(accent.opacity(0.08))
                .child(Icon::new(icon).size(px(15.)).text_color(accent).flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(t.ui_text())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(t.foreground)
                                .child(gitviber_ui::widgets::single_line(&headline)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(gpui::rems(0.6875))
                                .text_color(t.muted_foreground)
                                .child(subtitle),
                        ),
                )
                .child(
                    Button::new(button_id)
                        .primary()
                        .xsmall()
                        .icon(Icon::new(IconName::Bot))
                        .label(button_label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(handle) = handle() {
                                if let Err(e) = crate::agent_give_back(handle, &this.saved.id) {
                                    this.toast(
                                        Toast::error(e).title("Could not give the tab back"),
                                        window,
                                        cx,
                                    );
                                }
                            }
                        })),
                )
                .into_any_element(),
        )
    }

    fn device_bar(
        &mut self,
        t: &AppTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (device, choice, fitted) = self.fitted()?;
        let responsive = choice.name == devices::RESPONSIVE;
        let sizes = if responsive {
            self.size_fields((device.w, device.h), window, cx)
        } else {
            self.size_fields = None;
            None
        };
        let weak = cx.weak_entity();
        let rotated = choice.rotated;
        let current = choice.name.clone();
        let picker = Button::new("device-name")
            .ghost()
            .xsmall()
            .label(device.name.clone())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let names = std::iter::once(devices::RESPONSIVE.to_string())
                    .chain(devices::DEVICES.iter().map(|d| d.name.clone()));
                for (i, name) in names.enumerate() {
                    if i == 1 {
                        menu = menu.separator();
                    }
                    let weak = weak.clone();
                    let checked = name == current;
                    menu = menu.item(PopupMenuItem::new(name.clone()).checked(checked).on_click(
                        move |_, window, cx| {
                            let next = DeviceChoice {
                                name: name.clone(),
                                rotated,
                                ..DeviceChoice::default()
                            };
                            let _ = weak
                                .update(cx, |this, cx| this.choose_device(Some(next), window, cx));
                        },
                    ));
                }
                // Two lines: a menu's label doesn't wrap.
                menu.separator()
                    .label(if cfg!(target_os = "macos") {
                        "Still your Mac's browser engine: <meta name=viewport>"
                    } else {
                        "Still this app's browser engine: <meta name=viewport>"
                    })
                    .label("is ignored, :hover follows your pointer.")
            });
        let viewport = format!(
            "{}×{}{}",
            fitted.viewport.0.round(),
            fitted.viewport.1.round(),
            if device.dpr > 0.0 {
                format!(" @{}x", device.dpr)
            } else {
                String::new()
            }
        );
        Some(
            h_flex()
                .h(t.scaled(30.))
                .overflow_hidden()
                .flex_none()
                .px(px(8.))
                .gap(px(4.))
                .border_b_1()
                .border_color(t.border)
                .child(picker)
                .children(sizes.map(|(w, h)| {
                    h_flex()
                        .gap(px(4.))
                        .font_family(t.fonts.code.clone())
                        .text_size(gpui::rems(0.71875))
                        .text_color(t.muted_foreground)
                        .child(div().w(t.scaled(64.)).child(Input::new(&w).xsmall()))
                        .child("×")
                        .child(div().w(t.scaled(64.)).child(Input::new(&h).xsmall()))
                }))
                .when(!responsive, |bar| {
                    bar.child(
                        icon_button("rotate", IconName::RotateCcwSquare, "Rotate").on_click(
                            cx.listener(|this, _, window, cx| {
                                if let Some(mut c) = this.saved.device.clone() {
                                    c.rotated = !c.rotated;
                                    this.choose_device(Some(c), window, cx);
                                }
                            }),
                        ),
                    )
                })
                .child(
                    div()
                        .px(px(4.))
                        .whitespace_nowrap()
                        .font_family(t.fonts.code.clone())
                        .text_size(gpui::rems(0.71875))
                        .text_color(t.subtle)
                        .child(viewport),
                )
                .when(!self.dpr && device.dpr > 0.0, |bar| {
                    bar.child(
                        div()
                            .flex_none()
                            .px(px(4.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(t.border)
                            .whitespace_nowrap()
                            .text_size(gpui::rems(0.625))
                            .text_color(t.subtle)
                            .child("DPR n/a"),
                    )
                })
                .into_any_element(),
        )
    }

    fn find_bar(&mut self, t: &AppTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.find.as_ref()?;
        let missing = f.found == Some(false);
        Some(
            h_flex()
                .h(t.scaled(32.))
                .overflow_hidden()
                .flex_none()
                .justify_end()
                .px(px(8.))
                .gap(px(2.))
                .border_b_1()
                .border_color(t.border)
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    this.close_find(window, cx);
                    cx.stop_propagation();
                }))
                // The find boxes' option keys: ⌥⌘C flips Match Case; WebKit's find has no
                // whole word or regex, so ⌥⌘W and ⌥⌘R do nothing here.
                .capture_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, _, cx| {
                    let Some(key) = option_key(&e.keystroke) else {
                        return;
                    };
                    cx.stop_propagation();
                    if key == 'c' {
                        this.toggle_match_case(cx);
                    }
                }))
                .child(div().w(t.scaled(240.)).child(Input::new(&f.input).xsmall()))
                .when(missing, |bar| {
                    bar.child(
                        div()
                            .flex_none()
                            .px(px(4.))
                            .whitespace_nowrap()
                            .text_size(gpui::rems(0.71875))
                            .text_color(t.destructive)
                            .child("No results"),
                    )
                })
                .child(
                    icon_button("find-case", IconName::CaseSensitive, "Match Case")
                        .tooltip_key_binding(find_option_kbd('c'))
                        .selected(f.match_case)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_match_case(cx))),
                )
                .child(
                    icon_button("find-prev", IconName::ChevronUp, "Previous")
                        .tooltip_key_binding(command_kbd("browser.findPrev", cx))
                        .on_click(cx.listener(|this, _, _, cx| this.run_find(true, cx))),
                )
                .child(
                    icon_button("find-next", IconName::ChevronDown, "Next")
                        .tooltip_key_binding(command_kbd("browser.findNext", cx))
                        .on_click(cx.listener(|this, _, _, cx| this.run_find(false, cx))),
                )
                .child(
                    icon_button("find-close", IconName::X, "Close")
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                )
                .into_any_element(),
        )
    }

    fn download_bar(&mut self, t: &AppTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let downloads = self.page_info(cx)?.downloads.clone();
        if downloads.is_empty() {
            return None;
        }
        let mut rows = v_flex().flex_none().border_b_1().border_color(t.border);
        for d in downloads {
            let going = d.state == "going";
            let text = format::download_text(&d);
            let key = d.key;
            let path = d.path.clone();
            let icon = if d.state == "failed" {
                IconName::CircleAlert
            } else {
                IconName::Download
            };
            rows = rows.child(
                h_flex()
                    .h(t.scaled(26.))
                    .overflow_hidden()
                    .px(px(12.))
                    .gap(px(8.))
                    .text_size(t.ui_text())
                    .child(
                        Icon::new(icon)
                            .size(px(14.))
                            .text_color(if d.state == "failed" {
                                t.destructive
                            } else {
                                t.muted_foreground
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(t.scaled(260.))
                            .whitespace_nowrap()
                            .truncate()
                            .child(gitviber_ui::widgets::single_line(&d.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .truncate()
                            .text_color(t.muted_foreground)
                            .child(gitviber_ui::widgets::single_line(&text)),
                    )
                    .when(going, |row| {
                        row.child(
                            Button::new(("cancel-download", key as usize))
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .on_click(move |_, _, _| drop(crate::cancel_download(key))),
                        )
                    })
                    .when(d.state == "done" && path.is_some(), |row| {
                        let path = path.clone().unwrap_or_default();
                        row.child(
                            Button::new(("reveal-download", key as usize))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::FolderOpen))
                                .tooltip(if cfg!(target_os = "macos") {
                                    "Show in Finder"
                                } else {
                                    "Show in Folder"
                                })
                                .on_click(move |_, _, _| {
                                    let _ = gitviber_core::launch::reveal(path.clone().into());
                                }),
                        )
                    })
                    .when(!going, |row| {
                        row.child(
                            Button::new(("dismiss-download", key as usize))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .tooltip("Dismiss")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let id = this.saved.id.clone();
                                    if let Some(hub) = &this.hub {
                                        hub.update(cx, |hub, cx| {
                                            hub.dismiss_download(&id, key, cx)
                                        });
                                    }
                                })),
                        )
                    }),
            );
        }
        Some(rows.into_any_element())
    }

    fn console_panel(&mut self, t: &AppTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.console_open || !Settings::get(cx).browser_console {
            return None;
        }
        let entries = &self.console;
        let errors = entries.iter().any(|e| e.level == "error");
        let shown = &entries[entries.len().saturating_sub(100)..];
        let mut list = v_flex()
            .id("console-lines")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(8.))
            .pb(px(6.))
            .font_family(t.fonts.code.clone())
            .text_size(px(11.5));
        if shown.is_empty() {
            list = list.child(
                div()
                    .py(px(8.))
                    .text_color(t.subtle)
                    .child("Nothing logged since the console was last cleared."),
            );
        }
        for e in shown {
            list = list.child(if e.level == "load" {
                div()
                    .mt(px(4.))
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(t.border)
                    .text_size(px(10.5))
                    .text_color(t.subtle)
                    .child(page_label(&e.url))
                    .into_any_element()
            } else {
                let error = e.level == "error";
                h_flex()
                    .items_start()
                    .gap(px(6.))
                    .py(px(2.))
                    .text_color(if error { t.destructive } else { t.modified })
                    .child(
                        Icon::new(if error {
                            IconName::CircleX
                        } else {
                            IconName::TriangleAlert
                        })
                        .size(px(12.)),
                    )
                    .child(div().min_w_0().flex_1().child(e.msg.clone()))
                    .into_any_element()
            });
        }
        Some(
            v_flex()
                .flex_none()
                .max_h(px(224.))
                .border_b_1()
                .border_color(t.border)
                .child(
                    h_flex()
                        .h(t.scaled(30.))
                        .overflow_hidden()
                        .flex_none()
                        .px(px(8.))
                        .gap(px(4.))
                        .child(
                            div()
                                .mr_auto()
                                .min_w_0()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(t.ui_text())
                                .child("Console"),
                        )
                        .child(
                            Button::new("send-errors")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Send))
                                .label("Send Errors to Agent")
                                .disabled(!errors)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let text = this.errors_text(cx);
                                    if !text.is_empty() {
                                        this.picks = None;
                                        this.open_ask(
                                            format::errors_about(&text),
                                            (8., 8.),
                                            window,
                                            cx,
                                        );
                                    }
                                })),
                        )
                        .child(
                            Button::new("clear-console")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Trash))
                                .label("Clear")
                                .disabled(entries.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let _ = crate::console_clear(&this.saved.id);
                                    this.console.clear();
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_button("close-console", IconName::X, "Close")
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_console(cx))),
                        ),
                )
                .child(list)
                .into_any_element(),
        )
    }

    /// The area the page's view lies over, reporting its bounds to the placer as it paints.
    fn page_canvas(
        &self,
        screen: Option<Screen>,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = self.saved.id.clone();
        let tab = cx.weak_entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds: Bounds<Pixels>, hitbox: Hitbox, window, cx| {
                placer::painted(
                    Painted {
                        id,
                        bounds,
                        hitbox,
                        screen,
                        live,
                        tab,
                    },
                    window,
                    cx,
                )
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    /// The area's size, kept for device mode's fit: a change lays the tab out again.
    fn measure(&self) -> AnyElement {
        let area = self.area.clone();
        canvas(
            move |bounds, window, _| {
                let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                if area.replace(size) != size {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    fn picture(&self) -> Option<AnyElement> {
        let image = self.cover.clone().or_else(|| self.restoring.clone())?;
        Some(
            img(image)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
        )
    }

    /// What shows of the page, which a pick's mark stays inside: its screen in device mode, else
    /// the whole area (a mark ran off the device's screen).
    pub(super) fn mark_room(&self) -> (f32, f32) {
        self.fitted().map_or(self.area.get(), |(_, _, f)| {
            (f.page.w as f32, f.page.h as f32)
        })
    }

    fn marks(&self, t: &AppTheme) -> Vec<AnyElement> {
        let Some(picks) = &self.picks else {
            return Vec::new();
        };
        let factor = self.factor() as f32;
        let area = self.mark_room();
        picks
            .iter()
            .map(|p| {
                let b = p.bounds;
                let within = |v: f32, most: f32| v.clamp(0., most.max(0.));
                let left = within(b.x as f32 * factor, area.0 - 2.);
                let top = within(b.y as f32 * factor, area.1 - 2.);
                let right = within((b.x + b.w) as f32 * factor, area.0);
                let bottom = within((b.y + b.h) as f32 * factor, area.1);
                Mark {
                    left,
                    top,
                    w: (right - left).max(2.),
                    h: (bottom - top).max(2.),
                }
            })
            .map(|m| {
                div()
                    .absolute()
                    .left(px(m.left))
                    .top(px(m.top))
                    .w(px(m.w))
                    .h(px(m.h))
                    .rounded(px(2.))
                    .border_2()
                    .border_color(t.primary)
                    .bg(t.primary.opacity(0.15))
                    .into_any_element()
            })
            .collect()
    }

    fn ask_box(&self, t: &AppTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.ask.as_ref()?;
        let area = self.area.get();
        let w = 320.;
        let left = ask.at.0.clamp(4., (area.0 - w - 4.).max(4.));
        let edge = ask_edge(ask.at.1, ask.height.get(), area.1);
        let height = ask.height.clone();
        let errors = self.page_info(cx).map_or(0, |p| p.errors);
        let picks = self.picks.is_some();
        let include = ask.include_errors;
        let model = ask.model.clone();
        let empty = ask.input.read(cx).value().trim().is_empty();
        let agent = super::super::ask::agent_name(cx);
        Some(
            v_flex()
                .id("ask")
                .absolute()
                .left(px(left))
                .map(|b| match edge {
                    Edge::Top(y) => b.top(px(y)),
                    Edge::Bottom(y) => b.bottom(px(y)),
                })
                .w(px(w))
                .gap(px(6.))
                .p(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.border)
                .bg(t.elevated)
                .shadow_lg()
                .occlude()
                .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                    this.close_ask(cx);
                    cx.stop_propagation();
                }))
                .child(
                    canvas(
                        move |bounds, window, _| {
                            // It fills the padding box: the border adds 1px above and below.
                            let h = f32::from(bounds.size.height) + 2.;
                            if height.replace(h) != h {
                                window.request_animation_frame();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .child(
                    div()
                        .truncate()
                        .font_family(t.fonts.code.clone())
                        .text_size(px(11.))
                        .text_color(t.muted_foreground)
                        .child(ask.about.summary.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .child(format!("Ask {agent} about {}", ask.about.what)),
                )
                .child(Textarea::new(&ask.input))
                .when(picks && errors > 0, |b| {
                    let label = if errors as usize > format::ERRORS {
                        format!(
                            "Include the latest {} of the page's {errors} errors",
                            format::ERRORS
                        )
                    } else {
                        format!(
                            "Include {errors} page {}",
                            if errors == 1 { "error" } else { "errors" }
                        )
                    };
                    b.child(
                        Checkbox::new("include-errors")
                            .label(label)
                            .checked(include)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                if let Some(a) = this.ask.as_mut() {
                                    a.include_errors = *on;
                                }
                                cx.notify();
                            })),
                    )
                })
                .child(
                    h_flex()
                        .gap(px(4.))
                        .child(match model {
                            Some((choices, value)) => {
                                let weak = cx.weak_entity();
                                let label = if value.is_empty() {
                                    "Default".to_string()
                                } else {
                                    value.clone()
                                };
                                Button::new("ask-model")
                                    .ghost()
                                    .xsmall()
                                    .label(label)
                                    .tooltip("The model it starts with")
                                    .dropdown_caret(true)
                                    .dropdown_menu(move |mut menu, _, _| {
                                        for m in &choices {
                                            let (weak, m) = (weak.clone(), m.clone());
                                            let label = if m.is_empty() {
                                                "Default".to_string()
                                            } else {
                                                m.clone()
                                            };
                                            menu = menu.item(
                                                PopupMenuItem::new(label)
                                                    .checked(m == value)
                                                    .on_click(move |_, _, cx| {
                                                        let _ = weak.update(cx, |this, cx| {
                                                            this.pick_model(m.clone(), cx)
                                                        });
                                                    }),
                                            );
                                        }
                                        menu
                                    })
                                    .into_any_element()
                            }
                            None => div()
                                .text_size(px(11.))
                                .text_color(t.subtle)
                                .child(if cfg!(target_os = "macos") {
                                    "⇧↵ new line"
                                } else {
                                    "Shift+Enter new line"
                                })
                                .into_any_element(),
                        })
                        .child(div().flex_1())
                        .child(
                            Button::new("ask-close")
                                .ghost()
                                .xsmall()
                                .label("Close")
                                .on_click(cx.listener(|this, _, _, cx| this.close_ask(cx))),
                        )
                        .child(
                            Button::new("ask-skip")
                                .ghost()
                                .xsmall()
                                .label("Skip")
                                .tooltip("A session with it waiting in the prompt box")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.send_ask(false, window, cx)
                                })),
                        )
                        .child(
                            Button::new("ask-send")
                                .primary()
                                .xsmall()
                                .label("Ask")
                                .disabled(empty)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.send_ask(true, window, cx)
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    fn page_area(&mut self, t: &AppTheme, cx: &mut Context<Self>) -> AnyElement {
        let failed = self.state(cx).and_then(|s| s.failed.clone());
        let mut keys = gpui::KeyContext::default();
        keys.add(PAGE_CONTEXT);
        keys.set("page", self.saved.id.clone());
        let area = div()
            .id("browser-page")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(t.background)
            .key_context(keys)
            .track_focus(&self.page_focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.page_focus.focus(window, cx);
                    cx.notify();
                }),
            )
            .child(self.measure());
        let area = self.page_input(area, cx);
        if let Some(error) = self.error.clone() {
            let action = (!cfg!(target_os = "macos") && self.saved.url != BLANK).then(|| {
                let url = self.saved.url.clone();
                Button::new("open-outside")
                    .outline()
                    .small()
                    .label("Open in your browser")
                    .on_click(move |_, _, _| drop(gitviber_core::launch::open_url(&url)))
                    .into_any_element()
            });
            return area
                .child(placeholder(
                    t,
                    "The browser can't open here",
                    Some(error),
                    action,
                ))
                .into_any_element();
        }
        if let Some(f) = failed {
            let retry_url = f.url.clone();
            let external_url = f.url.clone();
            let actions = h_flex()
                .gap_2()
                .items_center()
                .child(
                    Button::new("try-again")
                        .outline()
                        .small()
                        .label("Try Again")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_url(&retry_url, window, cx)
                        })),
                )
                .when(crate::loadable(&f.url) && f.url != BLANK, |d| {
                    d.child(
                        Button::new("failed-open-external")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::ExternalLink))
                            .label("Open in System Browser")
                            .on_click(move |_, _, _| {
                                drop(gitviber_core::launch::open_url(&external_url));
                            }),
                    )
                })
                .into_any_element();
            return area
                .child(placeholder(
                    t,
                    format!("Can't open {}", page_label(&f.url)),
                    Some(f.message.into()),
                    Some(actions),
                ))
                .into_any_element();
        }
        let made = self.made.is_some();
        let live = made && self.restoring.is_none();
        let Some((device, choice, fitted)) = self.fitted() else {
            return area
                .child(self.page_canvas(None, live, cx))
                .children(self.live_frame())
                .children(self.picture())
                .children(self.live_menu(t, cx))
                .children(self.marks(t))
                .children(self.ask_box(t, cx))
                .into_any_element();
        };
        if !fitted.fits {
            return area
                .child(placeholder(
                    t,
                    "Too little room to show the device",
                    None,
                    None,
                ))
                .into_any_element();
        }
        let screen = Screen {
            width: fitted.viewport.0,
            height: fitted.viewport.1,
            radius: fitted.radius,
            corners: fitted.corners,
            dpr: (device.dpr > 0.0).then_some(device.dpr),
        };
        area.child(self.device_frame(t, &device, &fitted))
            .child(
                div()
                    .absolute()
                    .left(px(fitted.page.x as f32))
                    .top(px(fitted.page.y as f32))
                    .w(px(fitted.page.w as f32))
                    .h(px(fitted.page.h as f32))
                    .overflow_hidden()
                    .child(self.page_canvas(Some(screen), live, cx))
                    .children(self.live_frame())
                    .children(self.picture())
                    .children(self.live_menu(t, cx))
                    .children(self.marks(t)),
            )
            .children(self.ask_box(t, cx))
            .children((choice.name == devices::RESPONSIVE).then(|| self.handles(t, &fitted, cx)))
            .children(self.drag.is_some().then(|| self.dragging(cx)))
            .into_any_element()
    }

    /// Responsive's right and bottom edges and corner, outside the screen so they show.
    fn handles(&self, t: &AppTheme, f: &Fitted, cx: &mut Context<Self>) -> AnyElement {
        let s = f.screen;
        let (right, bottom) = ((s.x + s.w) as f32 + 4., (s.y + s.h) as f32 + 4.);
        let grip = |id: &'static str, dx: f64, dy: f64, x: f32, y: f32, w: f32, h: f32| {
            div()
                .id(id)
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .rounded_full()
                .bg(t.border_strong)
                .hover(|d| d.bg(t.primary))
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.start_drag(dx, dy, e.position, cx)
                    }),
                )
        };
        let (cx_mid, cy_mid) = ((s.x + s.w / 2.) as f32, (s.y + s.h / 2.) as f32);
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(grip("grip-right", 1., 0., right, cy_mid - 20., 5., 40.).cursor_ew_resize())
            .child(grip("grip-bottom", 0., 1., cx_mid - 20., bottom, 40., 5.).cursor_ns_resize())
            .child(grip("grip-corner", 1., 1., right, bottom, 8., 8.).cursor_nwse_resize())
            .into_any_element()
    }

    /// While an edge is dragged: the pointer followed wherever it goes, and let go anywhere.
    fn dragging(&self, cx: &mut Context<Self>) -> AnyElement {
        let weak = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moving = weak.clone();
                window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = moving.update(cx, |this, cx| this.drag_to(e.position, cx));
                    }
                });
                let up = weak.clone();
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = up.update(cx, |this, cx| this.end_drag(window, cx));
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    /// The device's body and screen around the page: its bezel, status bar, cutout and home
    /// indicator, drawn here as a phone's browser shows them.
    fn device_frame(&self, t: &AppTheme, device: &devices::Device, f: &Fitted) -> AnyElement {
        let body = if t.dark {
            gpui::rgb(0x2a2a2e)
        } else {
            gpui::rgb(0x1c1c1e)
        };
        let (s, frame) = (f.screen_in_frame(), f.frame);
        let (top, left, bottom) = f.bars;
        let mut screen = div()
            .absolute()
            .left(px(s.x as f32))
            .top(px(s.y as f32))
            .w(px(s.w as f32))
            .h(px(s.h as f32))
            .rounded(px(f.radius as f32))
            .overflow_hidden()
            .bg(gpui::white());
        if top > 0.0 || left > 0.0 {
            screen = screen.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .when(top > 0.0, |d| d.w_full().h(px(top as f32)))
                    .when(left > 0.0, |d| d.h_full().w(px(left as f32)))
                    .bg(gpui::rgb(0xf2f2f7)),
            );
        }
        if top > 0.0 {
            screen = screen.child(status_bar(f));
        }
        if bottom > 0.0 {
            screen = screen.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(px(bottom as f32))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::rgb(0xf2f2f7))
                    .child(
                        div()
                            .w(px((s.w * 0.35) as f32))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(gpui::black()),
                    ),
            );
        }
        if let Some((c, r)) = f.cutout {
            screen = screen.child(
                div()
                    .absolute()
                    .left(px(c.x as f32))
                    .top(px(c.y as f32))
                    .w(px(c.w as f32))
                    .h(px(c.h as f32))
                    .rounded(px(r as f32))
                    .bg(gpui::black()),
            );
        }
        let bezel = device.bezel * f.scale;
        div()
            .absolute()
            .left(px(frame.x as f32))
            .top(px(frame.y as f32))
            .w(px(frame.w as f32))
            .h(px(frame.h as f32))
            .rounded(px((f.radius + bezel) as f32))
            .bg(if bezel > 0.0 {
                body.into()
            } else {
                t.background
            })
            .child(screen)
            .into_any_element()
    }
}

impl Render for BrowserTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.bind_window(window, cx);
        self.ensure_made(window, cx);
        let t = cx.app_theme().clone();
        let picking = self.picking;
        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &act::FocusAddress, window, cx| {
                    this.focus_address(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &act::Reload, window, cx| this.go(Go::Reload, window, cx)),
            )
            .on_action(cx.listener(|this, _: &act::Back, window, cx| this.go(Go::Back, window, cx)))
            .on_action(
                cx.listener(|this, _: &act::Forward, window, cx| this.go(Go::Forward, window, cx)),
            )
            .on_action(cx.listener(|this, _: &act::Inspect, window, cx| this.inspect(window, cx)))
            .on_action(cx.listener(|this, _: &act::Pick, window, cx| {
                let on = !this.picking;
                this.set_picking(on, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &act::ToggleDevice, window, cx| {
                    this.toggle_device(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &act::ToggleReader, window, cx| {
                    this.toggle_reader(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &act::Find, window, cx| this.show_find(window, cx)))
            .on_action(
                cx.listener(|this, _: &act::FindNext, window, cx| {
                    this.find_step(false, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &act::FindPrev, window, cx| this.find_step(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &act::ZoomIn, window, cx| this.zoom_by(1, window, cx)))
            .on_action(
                cx.listener(|this, _: &act::ZoomOut, window, cx| this.zoom_by(-1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &act::ZoomReset, window, cx| this.zoom_by(0, window, cx)),
            )
            // Esc in the app too: a click outside the page took the keys from it.
            .when(picking, |el| {
                el.capture_action(
                    cx.listener(|this, _: &Escape, window, cx| this.set_picking(false, window, cx)),
                )
            })
            .text_color(t.foreground)
            .child(self.address_bar(&t, window, cx))
            .children(self.handoff_bar(&t, cx))
            .children(self.device_bar(&t, window, cx))
            .children(self.find_bar(&t, cx))
            .children(self.download_bar(&t, cx))
            .children(self.console_panel(&t, cx))
            .child(self.page_area(&t, cx))
            .children(self.live_inspector(&t, cx))
    }
}

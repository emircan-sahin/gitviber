# gpui-component 0.8.0, patched

The crates.io release of gpui-component 0.8.0, byte for byte, except the changes below and this
file. Wired in through `[patch.crates-io]` in the workspace Cargo.toml (and excluded from the
workspace). The whole patch: `diff -ru ~/.cargo/registry/src/index.crates.io-*/gpui-component-0.8.0
vendor/gpui-component`. On a gpui-kit bump, re-apply it to the new version. Most of it is
GitViber's density and cursors; the two screen-reader changes are fixes upstream could take.

## Why

The app's text is 12px (SF, weight 500). Upstream draws a `.small()` control at 14px in a 24px
box and menus, tooltips and toasts at 14px, so every control and overlay was both larger and more
cramped than the labels around it. The old app's controls were 12px in 28px boxes. Changing the
size table once beats setting a size at ~360 call sites.

## The changes

- `src/sizing.rs`: `Size::control_text_size()` is the one text table, used by
  `input_text_size`, `button_text_size` and `table_cell_size`: XSmall 11.5px, Small 12px,
  Medium 12.5px, Large 14px (rems, so the interface scale still applies). `input_h`:
  24/28/32/36px (upstream 20/24/32/44). `input_px`: 8/10/10/12px (upstream 4/8/10/12).
- `src/button/button.rs`: buttons take the same heights (icon-only squares 24/28/32/36px) and
  a bit more side padding (8/10/12/14px).
- `src/menu/popup_menu.rs`: menu rows at 12px. `src/tooltip.rs`: tooltips at 11.5px.
  `src/notification.rs`: a toast's title at 12px over an 11.5px muted message; a message
  without a title stays at 12px in the foreground. `src/dialog/title.rs`: a dialog's title at
  13.5px (still semibold); `src/dialog/description.rs`: its description at 12px, muted.
- `src/theme/theme_color.rs`, `src/theme/schema.rs`, `src/switch.rs`: a `switch_border` color
  (`switch.border` in a theme file, transparent by default) for the 1px ring of an unchecked
  switch's track. A light gray track and white thumb on a white surface was about 1.5:1.

- Cursors (the old app gave anything clickable the pointing hand, and the arrow while
  disabled). Pointer when it can be pressed, default when disabled: `button/button.rs` (every
  variant; upstream only link and text), `menu/menu_item.rs` (popup, context and completion
  menu rows, submenus too), `switch.rs` (upstream: not-allowed when disabled), `checkbox.rs`,
  `radio.rs`, `tab/tab.rs`, `button/toggle.rs`, `list/list_item.rs` (a row with its own click),
  `list/list.rs` (the row a click confirms), `tree.rs`, `command/state.rs` (palette rows;
  upstream: the arrow), `notification.rs` (a toast with an `on_click`),
  `searchable_list/item.rs` (disabled: default, upstream not-allowed). Inputs keep the I-beam;
  resize handles already had theirs (gpui-base).

- Screen readers (gpui's AccessKit tree; upstream already names and states Switch, Checkbox,
  Radio, Tab, Toggle, List and Tree rows): `button/button.rs` `accessibility_name()`, an
  icon-only button is named by its tooltip's text and its tooltip keys (upstream: no name,
  VoiceOver said "button");
  `menu/menu_item.rs` + `menu/popup_menu.rs`, an item with a check mark is a
  `MenuItemCheckBox`, toggled on (upstream: a plain item, the check mark unsaid);
  `button/button.rs`, a button a popover or menu opens from (`Selectable::open` was called on
  it) takes a click that does nothing, so it offers a press, which GPUI makes of a mouse down
  and up that the popover hears (`pressable`; upstream: it could only be focused).

- The old app's overlay look. `menu/menu_item.rs` + `menu/popup_menu.rs`: a highlighted menu
  row is solid primary with primary-foreground ink, its icons, check mark and shortcut too;
  at rest icons are muted and check marks primary; a submenu whose own rows hold the
  highlight shows the hover color (upstream: the accent, icons in the label's color).
  Completion rows keep the accent. `styled.rs`: menus, popovers and toasts at `shadow-lg`
  black/50 (`lg_shadow`; upstream `shadow-md`/`shadow-lg` at 0.1). `dialog/dialog.rs`: the
  popover surface, `input` border (our border_strong), 4px corners, `shadow-lg` black/60, and
  22% of the viewport from the top by default (upstream: background, border, radius_lg,
  `shadow-xl` at 0.1, a tenth). `notification.rs`, `tooltip.rs`: the `input` border.
  `styled.rs` `popover_ring`: menus and popovers edged in solid `input` (border_strong);
  upstream a 10% foreground hairline. `popover.rs`: no `p_3` of its own, as the old app's
  popover had none; each content pads itself.

- Shortcuts drawn as the app's keycaps (gitviber_ui `widgets::Keycaps`), one look everywhere.
  `kbd.rs`: `set_renderer` installs a function every `Kbd` with an appearance draws itself with,
  and `Kbd::lit` tells it the row is highlighted; without one, upstream's look. `menu/popup_menu.rs`:
  a menu row's shortcut passes `lit`. `tooltip.rs`: a tooltip's keys are that `Kbd` (upstream:
  plain muted text). `button/button.rs`: `tooltip_key_binding`, the keys a text tooltip shows
  beside it (upstream only looked them up from an action).

- Scrolling the code editor (`highlighter/input_adapter.rs`): the editor asks for the
  visible lines' styles every frame and upstream ran the tree-sitter query each time. Styles are
  now cached per 32 lines (at most 128 chunks; a chunk over 32 KB isn't cached), keyed by the
  resolver, and cleared whenever the tree changes (an edit, or a background parse landing).
  `highlighter/highlighter.rs`: the main query's capture names are made into `SharedString`s
  once instead of a `String` per capture.

- Sizing the palette's list (`command/command.rs`, `command/state.rs`): upstream lays out every
  row with `layout_as_root` to size the virtual list, on each query, and once more on the frame
  after opening, when the list's width arrives. `Command::uniform_rows(true)` says every item
  row is one height and every heading another (single-line rows): `measure_rows` lays out the
  first item and the first heading, at max-content width, and gives every row of that kind
  their height; a width change no longer measures again (a rem change still does), and a
  changed keybinding hint doesn't either. Quick open over 20k files (debug build, no window):
  opening 120 ms → 22 ms, a key 145-220 ms → 40-85 ms, the rest being matching.

- Toasts in an inactive window (`notification.rs`): the autohide countdown pauses while the
  window is inactive, as it does while hovered; upstream counted on, so a toast shown while the
  user was in another app was gone when they came back. The clock rests meanwhile and the
  window's activation restarts it, the time away not counted. Upstream's test
  `inactive_window_does_not_pause_autohide` is now `inactive_window_pauses_autohide`.

- Scrollable and zoomed `PopupMenu`s (`menu/menu_item.rs`, `menu/popup_menu.rs`):
  `MenuItemElement::render` sets `.flex_shrink_0()` so rows inside a scrollable menu never crush
  under flex shrink; `item_height` scales with `rems(1.25)` / `rems(1.625)` (`min_h` on standard
  items) so UI zoom scales row height with text; `select_down` starts/wraps on the first clickable
  item instead of index `0` (skipping leading section labels); and `PopupMenu::render` always
  clamps height against `window_height - 24px` (and auto-scrolls whenever `max_h` is set or content
  exceeds the viewport cap) so dynamic menus never overflow off-screen. Submenus stay deferred so
  scroll clipping never cuts them off.

- A popover keeps open for a press in its menus (`menu/popup_menu.rs`): a `PopupMenu` registers
  with gpui-base while it is drawn (element state, so it goes on the first frame it isn't) and
  `dismiss` drops the entry at once (gpui-base's PATCH.md, part 9). Rows of plain items and
  submenus have a `menu-item-<label>` debug selector for tests.

- No tooltip over a menu (`tooltip.rs`): while a popup menu is open the `Tooltip` view draws
  nothing, except one marked `in_menu()` for a menu's own item. GPUI's `.tooltip()` clears a
  showing tooltip on a press but not one still waiting to show, which then covered the menu. A
  component's managed tooltip is also dismissed by a press of any button (upstream: left only).
  The view's `tooltip` debug selector is for tests.

- A popup menu says which window it is in (`menu/popup_menu.rs`, `GlobalState::place_popup` of
  the patched gpui-base), so a menu in one window holds nothing back in another.

- A toast's close button always shows (`notification.rs`; upstream: on hover), with room kept
  for it, and `hide_after` sets how long one that goes by itself stays (upstream: 5 s).

Untouched on purpose: icon sizes, tabs, toggles, lists' row padding, the switch's own sizes
(28×16 at Small is the old app's).

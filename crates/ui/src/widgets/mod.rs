//! Small pieces the feature crates share.

mod badges;
mod bar_words;
mod drag;
mod field_name;
mod form_enter;
pub use gitviber_assets::file_icon;
mod keycaps;
pub(crate) mod list_keys;
mod open_tab;
mod own_scroll;
mod pressable;
mod project_tile;
mod relative_time;
mod skeleton;
mod toggle;
mod watch_width;

pub use badges::{
    ChangeKind, CountBadge, LineCounts, Look, PathLabel, StatusDot, StatusLetter, StatusPill,
    single_line, state_mark,
};
pub use bar_words::BarWords;
pub use drag::{
    DragOutsideMode, TEAR_OUT_MARGIN, TabZone, auto_scroll_delta, auto_scroll_strip, drag_chip,
    drag_outside_mode, drop_edge, drop_line, insert_index, is_outside_viewport, pointer_on_right,
    reorder_target, set_drag_outside, tab_zone,
};
pub use field_name::{field_name, name_field};
pub use file_icon::{FileIcon, file_icon_path, folder_icon_path};
pub use form_enter::form_enter;
pub use keycaps::{Keycaps, chord_kbd, command_kbd, find_option_kbd, key_hint, key_hints};
pub use list_keys::{Ends, PAGE, list_step, on_list_keys};
pub use open_tab::{OpenTab, keep_open_tab_whole};
pub use own_scroll::{OwnScroll, own_scroll};
pub use pressable::{Pressable, focus_ring};
pub use project_tile::{DraggedProject, project_tile, swatch_tile};
pub use relative_time::{
    RelativeTime, clock_time, full_date, now_unix, relative_time, repaint_next_minute,
};
pub use skeleton::PanelSkeleton;
pub use toggle::{Toggle, segmented};
pub use watch_width::{watch_height, watch_width};

pub(crate) fn init(cx: &mut gpui_kit::App) {
    keycaps::init(cx);
}

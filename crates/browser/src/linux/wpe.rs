//! WPE WebKit's C API, opened at run time: the app starts and runs without it, and the tab says
//! which package to install. Only the WPEPlatform API (2.54+, stable there); the libwpe one is
//! deprecated. GLib and GObject calls go through the `glib` crate, which links them anyway.

use libloading::Library;
use std::ffi::{c_char, c_double, c_int, c_uint, c_void};
use std::sync::OnceLock;

pub type Ptr = *mut c_void;
pub type GType = usize;

// WPEEventType
pub const POINTER_DOWN: c_uint = 1;
pub const POINTER_UP: c_uint = 2;
pub const POINTER_MOVE: c_uint = 3;
pub const POINTER_ENTER: c_uint = 4;
pub const POINTER_LEAVE: c_uint = 5;
pub const KEY_DOWN: c_uint = 7;
pub const KEY_UP: c_uint = 8;
// WPEInputSource
pub const SOURCE_MOUSE: c_uint = 0;
pub const SOURCE_KEYBOARD: c_uint = 2;
// WPEModifiers
pub const MOD_CONTROL: c_uint = 1 << 0;
pub const MOD_SHIFT: c_uint = 1 << 1;
pub const MOD_ALT: c_uint = 1 << 2;
pub const MOD_META: c_uint = 1 << 3;
pub const MOD_BUTTON1: c_uint = 1 << 8;
pub const MOD_BUTTON2: c_uint = 1 << 9;
pub const MOD_BUTTON3: c_uint = 1 << 10;
// WebKitPolicyDecisionType
pub const DECISION_NAVIGATION: c_uint = 0;
pub const DECISION_NEW_WINDOW: c_uint = 1;
pub const DECISION_RESPONSE: c_uint = 2;
// WebKitLoadEvent
pub const LOAD_STARTED: c_uint = 0;
pub const LOAD_COMMITTED: c_uint = 2;
// WebKitUserContentInjectedFrames, WebKitUserScriptInjectionTime
pub const ALL_FRAMES: c_uint = 0;
pub const TOP_FRAME: c_uint = 1;
pub const AT_DOCUMENT_START: c_uint = 0;
// WebKitDownloadError, WebKitWebsiteDataTypes, WebKitCookiePersistentStorage
pub const DOWNLOAD_CANCELLED: c_int = 400;
pub const WEBSITE_DATA_ALL: c_uint = (1 << 12) - 1;
pub const COOKIES_SQLITE: c_uint = 1;
// SoupSameSitePolicy
pub const SOUP_SAME_SITE_NONE: c_uint = 0;
pub const SOUP_SAME_SITE_LAX: c_uint = 1;
pub const SOUP_SAME_SITE_STRICT: c_uint = 2;
// WebKitFindOptions
pub const FIND_CASE_INSENSITIVE: u32 = 1 << 0;
pub const FIND_BACKWARDS: u32 = 1 << 3;
pub const FIND_WRAP_AROUND: u32 = 1 << 4;
// WPESettingsSource
pub const SETTINGS_FROM_APP: c_uint = 1;
// WebKitScriptDialogType
pub const DIALOG_ALERT: c_uint = 0;
pub const DIALOG_CONFIRM: c_uint = 1;
pub const DIALOG_PROMPT: c_uint = 2;
pub const DIALOG_BEFORE_UNLOAD: c_uint = 3;
// WebKitWebProcessTerminationReason
pub const WEB_PROCESS_CRASHED: c_uint = 0;
pub const WEB_PROCESS_EXCEEDED_MEMORY_LIMIT: c_uint = 1;
pub const WEB_PROCESS_TERMINATED_BY_API: c_uint = 2;
// WebKitCacheModel
pub const CACHE_MODEL_DOCUMENT_VIEWER: c_uint = 0;
pub const CACHE_MODEL_DOCUMENT_BROWSER: c_uint = 2;
// Errors that aren't a page failing: a load stopped, or one our policy turned away.
pub const NETWORK_ERROR_CANCELLED: c_int = 302;
pub const POLICY_ERROR_INTERRUPTED: c_int = 102;

/// Matches `struct _WPEViewClass` in `<wpe/WPEView.h>` (WPEPlatform 2.0 ABI) up through its
/// cursor vfuncs, which `WPEViewHeadless` leaves null.
#[repr(C)]
pub struct WPEViewClass {
    pub parent_class: glib::gobject_ffi::GObjectClass,
    pub buffers_changed: Option<unsafe extern "C" fn(Ptr, *mut Ptr, c_uint)>,
    pub render_buffer:
        Option<unsafe extern "C" fn(Ptr, Ptr, Ptr, c_uint, *mut *mut glib::ffi::GError) -> c_int>,
    pub lock_pointer: Option<unsafe extern "C" fn(Ptr) -> c_int>,
    pub unlock_pointer: Option<unsafe extern "C" fn(Ptr) -> c_int>,
    pub set_cursor_from_name: Option<unsafe extern "C" fn(Ptr, *const c_char)>,
    pub set_cursor_from_bytes: Option<
        unsafe extern "C" fn(Ptr, *mut glib::ffi::GBytes, c_uint, c_uint, c_uint, c_uint, c_uint),
    >,
}

/// The library's soname; the package that brings it is named by `missing()`.
const LIBRARY: &str = "libWPEWebKit-2.0.so.1";

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The functions we call, each looked up once when the library opens.
        pub struct Api {
            _lib: Library,
            $(pub $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Api {
            fn open() -> Result<Self, String> {
                // SAFETY: a system library whose initializers only register GObject types.
                let lib = unsafe { Library::new(LIBRARY) }.map_err(|e| e.to_string())?;
                // SAFETY: each symbol is the C function with the signature declared here, as
                // WPE's 2.0 headers declare it.
                unsafe {
                    Ok(Self {
                        $($name: *lib
                            .get(concat!(stringify!($name), "\0").as_bytes())
                            .map_err(|e| e.to_string())?,)*
                        _lib: lib,
                    })
                }
            }
        }
    };
}

api! {
    webkit_get_major_version: fn() -> c_uint;
    webkit_get_minor_version: fn() -> c_uint;
    wpe_display_headless_new: fn() -> Ptr;
    wpe_display_connect: fn(Ptr, *mut *mut glib::ffi::GError) -> c_int;
    webkit_web_context_get_type: fn() -> GType;
    webkit_web_context_set_cache_model: fn(Ptr, c_uint);
    webkit_web_view_get_type: fn() -> GType;
    webkit_web_view_get_wpe_view: fn(Ptr) -> Ptr;
    webkit_web_view_load_uri: fn(Ptr, *const c_char);
    webkit_web_view_get_uri: fn(Ptr) -> *const c_char;
    webkit_web_view_get_title: fn(Ptr) -> *const c_char;
    webkit_web_view_get_estimated_load_progress: fn(Ptr) -> c_double;
    webkit_web_view_go_back: fn(Ptr);
    webkit_web_view_go_forward: fn(Ptr);
    webkit_web_view_reload: fn(Ptr);
    webkit_web_view_reload_bypass_cache: fn(Ptr);
    webkit_web_view_stop_loading: fn(Ptr);
    webkit_web_view_can_go_back: fn(Ptr) -> c_int;
    webkit_web_view_can_go_forward: fn(Ptr) -> c_int;
    webkit_web_view_is_loading: fn(Ptr) -> c_int;
    webkit_web_view_is_playing_audio: fn(Ptr) -> c_int;
    webkit_web_view_set_is_muted: fn(Ptr, c_int);
    webkit_web_view_execute_editing_command: fn(Ptr, *const c_char);
    webkit_web_view_execute_editing_command_with_argument: fn(Ptr, *const c_char, *const c_char);
    wpe_view_get_toplevel: fn(Ptr) -> Ptr;
    wpe_toplevel_resize: fn(Ptr, c_int, c_int) -> c_int;
    wpe_toplevel_scale_changed: fn(Ptr, c_double);
    wpe_view_map: fn(Ptr);
    wpe_view_unmap: fn(Ptr);
    wpe_view_set_visible: fn(Ptr, c_int);
    wpe_view_focus_in: fn(Ptr);
    wpe_view_focus_out: fn(Ptr);
    wpe_view_event: fn(Ptr, Ptr);
    wpe_buffer_get_width: fn(Ptr) -> c_int;
    wpe_buffer_get_height: fn(Ptr) -> c_int;
    wpe_buffer_import_to_pixels: fn(Ptr, *mut *mut glib::ffi::GError) -> *mut glib::ffi::GBytes;
    wpe_event_pointer_button_new:
        fn(c_uint, Ptr, c_uint, u32, c_uint, c_uint, c_double, c_double, c_uint) -> Ptr;
    wpe_event_pointer_move_new:
        fn(c_uint, Ptr, c_uint, u32, c_uint, c_double, c_double, c_double, c_double) -> Ptr;
    wpe_event_scroll_new: fn(
        Ptr, c_uint, u32, c_uint, c_double, c_double, c_int, c_int, c_double, c_double
    ) -> Ptr;
    wpe_event_keyboard_new: fn(c_uint, Ptr, c_uint, u32, c_uint, c_uint, c_uint) -> Ptr;
    wpe_event_unref: fn(Ptr);
    webkit_network_session_new: fn(*const c_char, *const c_char) -> Ptr;
    webkit_network_session_new_ephemeral: fn() -> Ptr;
    webkit_network_session_allow_tls_certificate_for_host: fn(Ptr, Ptr, *const c_char);
    webkit_network_session_set_memory_pressure_settings: fn(Ptr);
    webkit_memory_pressure_settings_new: fn() -> Ptr;
    webkit_memory_pressure_settings_free: fn(Ptr);
    webkit_memory_pressure_settings_set_memory_limit: fn(Ptr, c_uint);
    webkit_memory_pressure_settings_set_conservative_threshold: fn(Ptr, c_double);
    webkit_memory_pressure_settings_set_strict_threshold: fn(Ptr, c_double);
    webkit_memory_pressure_settings_set_kill_threshold: fn(Ptr, c_double);
    webkit_memory_pressure_settings_set_poll_interval: fn(Ptr, c_double);
    webkit_web_view_get_settings: fn(Ptr) -> Ptr;
    webkit_settings_set_user_agent: fn(Ptr, *const c_char);
    webkit_settings_set_enable_developer_extras: fn(Ptr, c_int);
    webkit_settings_set_javascript_can_open_windows_automatically: fn(Ptr, c_int);
    webkit_settings_set_javascript_can_access_clipboard: fn(Ptr, c_int);
    webkit_settings_set_enable_page_cache: fn(Ptr, c_int);
    webkit_settings_set_media_playback_requires_user_gesture: fn(Ptr, c_int);
    webkit_web_view_set_zoom_level: fn(Ptr, c_double);
    webkit_navigation_policy_decision_get_navigation_action: fn(Ptr) -> Ptr;
    webkit_navigation_action_get_request: fn(Ptr) -> Ptr;
    webkit_navigation_action_is_user_gesture: fn(Ptr) -> c_int;
    webkit_response_policy_decision_get_request: fn(Ptr) -> Ptr;
    webkit_response_policy_decision_is_main_frame_main_resource: fn(Ptr) -> c_int;
    webkit_uri_request_get_uri: fn(Ptr) -> *const c_char;
    webkit_policy_decision_use: fn(Ptr);
    webkit_policy_decision_ignore: fn(Ptr);
    webkit_network_error_quark: fn() -> u32;
    wpe_display_get_clipboard: fn(Ptr) -> Ptr;
    wpe_clipboard_get_change_count: fn(Ptr) -> i64;
    wpe_clipboard_get_formats: fn(Ptr) -> *const *const c_char;
    wpe_clipboard_read_text: fn(Ptr, *const c_char, *mut usize) -> *mut c_char;
    wpe_clipboard_content_new: fn() -> Ptr;
    wpe_clipboard_content_set_text: fn(Ptr, *const c_char);
    wpe_clipboard_set_content: fn(Ptr, Ptr);
    wpe_clipboard_content_unref: fn(Ptr);
    webkit_user_content_manager_new: fn() -> Ptr;
    webkit_user_content_manager_register_script_message_handler:
        fn(Ptr, *const c_char, *const c_char) -> c_int;
    webkit_user_content_manager_register_script_message_handler_with_reply:
        fn(Ptr, *const c_char, *const c_char) -> c_int;
    webkit_user_content_manager_unregister_script_message_handler:
        fn(Ptr, *const c_char, *const c_char);
    webkit_script_message_reply_return_value: fn(Ptr, Ptr);
    webkit_script_message_reply_return_error_message: fn(Ptr, *const c_char);
    webkit_user_content_manager_add_script: fn(Ptr, Ptr);
    webkit_user_content_manager_remove_all_scripts: fn(Ptr);
    webkit_user_script_new_for_world: fn(
        *const c_char, c_uint, c_uint, *const c_char, *const *const c_char, *const *const c_char
    ) -> Ptr;
    webkit_user_script_new:
        fn(*const c_char, c_uint, c_uint, *const *const c_char, *const *const c_char) -> Ptr;
    webkit_user_script_unref: fn(Ptr);
    webkit_web_view_evaluate_javascript: fn(
        Ptr, *const c_char, isize, *const c_char, *const c_char, Ptr,
        Option<unsafe extern "C" fn(Ptr, Ptr, *mut c_void)>, *mut c_void
    );
    webkit_web_view_evaluate_javascript_finish:
        fn(Ptr, Ptr, *mut *mut glib::ffi::GError) -> Ptr;
    webkit_web_view_call_async_javascript_function: fn(
        Ptr, *const c_char, isize, *mut glib::ffi::GVariant, *const c_char, *const c_char, Ptr,
        Option<unsafe extern "C" fn(Ptr, Ptr, *mut c_void)>, *mut c_void
    );
    webkit_web_view_call_async_javascript_function_finish:
        fn(Ptr, Ptr, *mut *mut glib::ffi::GError) -> Ptr;
    webkit_web_view_get_snapshot: fn(
        Ptr, c_uint, c_uint, Ptr, Option<unsafe extern "C" fn(Ptr, Ptr, *mut c_void)>, *mut c_void
    );
    webkit_web_view_get_snapshot_finish: fn(Ptr, Ptr, *mut *mut glib::ffi::GError) -> Ptr;
    webkit_image_get_width: fn(Ptr) -> c_int;
    webkit_image_get_height: fn(Ptr) -> c_int;
    webkit_image_get_stride: fn(Ptr) -> c_uint;
    webkit_image_as_bytes: fn(Ptr) -> *mut glib::ffi::GBytes;
    webkit_web_view_toggle_inspector: fn(Ptr);
    webkit_policy_decision_download: fn(Ptr);
    webkit_response_policy_decision_get_response: fn(Ptr) -> Ptr;
    webkit_response_policy_decision_is_mime_type_supported: fn(Ptr) -> c_int;
    webkit_uri_response_get_http_headers: fn(Ptr) -> Ptr;
    webkit_uri_response_get_mime_type: fn(Ptr) -> *const c_char;
    // libsoup's, which WPE links: dlsym finds it through the library's own dependencies.
    soup_message_headers_get_one: fn(Ptr, *const c_char) -> *const c_char;
    soup_cookie_new: fn(*const c_char, *const c_char, *const c_char, *const c_char, c_int) -> Ptr;
    soup_cookie_free: fn(Ptr);
    soup_cookie_get_name: fn(Ptr) -> *const c_char;
    soup_cookie_get_value: fn(Ptr) -> *const c_char;
    soup_cookie_get_domain: fn(Ptr) -> *const c_char;
    soup_cookie_get_path: fn(Ptr) -> *const c_char;
    soup_cookie_get_expires: fn(Ptr) -> *mut glib::ffi::GDateTime;
    soup_cookie_set_expires: fn(Ptr, *mut glib::ffi::GDateTime);
    soup_cookie_get_secure: fn(Ptr) -> c_int;
    soup_cookie_set_secure: fn(Ptr, c_int);
    soup_cookie_get_http_only: fn(Ptr) -> c_int;
    soup_cookie_set_http_only: fn(Ptr, c_int);
    soup_cookie_get_same_site_policy: fn(Ptr) -> c_uint;
    soup_cookie_set_same_site_policy: fn(Ptr, c_uint);
    webkit_download_get_web_view: fn(Ptr) -> Ptr;
    webkit_download_get_request: fn(Ptr) -> Ptr;
    webkit_download_set_destination: fn(Ptr, *const c_char);
    webkit_download_cancel: fn(Ptr);
    webkit_download_get_received_data_length: fn(Ptr) -> u64;
    webkit_download_get_response: fn(Ptr) -> Ptr;
    webkit_uri_response_get_content_length: fn(Ptr) -> u64;
    webkit_network_session_get_website_data_manager: fn(Ptr) -> Ptr;
    webkit_network_session_get_cookie_manager: fn(Ptr) -> Ptr;
    webkit_cookie_manager_set_persistent_storage: fn(Ptr, *const c_char, c_uint);
    webkit_cookie_manager_get_all_cookies: fn(
        Ptr, Ptr, Option<unsafe extern "C" fn(Ptr, Ptr, *mut c_void)>, *mut c_void
    );
    webkit_cookie_manager_get_all_cookies_finish:
        fn(Ptr, Ptr, *mut *mut glib::ffi::GError) -> *mut glib::ffi::GList;
    webkit_cookie_manager_add_cookie: fn(
        Ptr, Ptr, Ptr, Option<unsafe extern "C" fn(Ptr, Ptr, *mut c_void)>, *mut c_void
    );
    webkit_cookie_manager_add_cookie_finish:
        fn(Ptr, Ptr, *mut *mut glib::ffi::GError) -> c_int;
    webkit_website_data_manager_clear: fn(
        Ptr, c_uint, i64, Ptr, Option<unsafe extern "C" fn(Ptr, Ptr, *mut c_void)>, *mut c_void
    );
    webkit_website_data_manager_clear_finish: fn(Ptr, Ptr, *mut *mut glib::ffi::GError) -> c_int;
    webkit_download_error_quark: fn() -> u32;
    jsc_value_is_string: fn(Ptr) -> c_int;
    jsc_value_to_string: fn(Ptr) -> *mut c_char;
    jsc_value_to_json: fn(Ptr, c_uint) -> *mut c_char;
    jsc_value_get_context: fn(Ptr) -> Ptr;
    jsc_value_new_string: fn(Ptr, *const c_char) -> Ptr;
    wpe_display_get_settings: fn(Ptr) -> Ptr;
    wpe_settings_set_boolean:
        fn(Ptr, *const c_char, c_int, c_uint, *mut *mut glib::ffi::GError) -> c_int;
    webkit_web_view_get_find_controller: fn(Ptr) -> Ptr;
    webkit_find_controller_search: fn(Ptr, *const c_char, u32, c_uint);
    webkit_find_controller_search_next: fn(Ptr);
    webkit_find_controller_search_previous: fn(Ptr);
    webkit_find_controller_search_finish: fn(Ptr);
    webkit_script_dialog_ref: fn(Ptr) -> Ptr;
    webkit_script_dialog_unref: fn(Ptr);
    webkit_script_dialog_get_dialog_type: fn(Ptr) -> c_uint;
    webkit_script_dialog_get_message: fn(Ptr) -> *const c_char;
    webkit_script_dialog_confirm_set_confirmed: fn(Ptr, c_int);
    webkit_script_dialog_prompt_get_default_text: fn(Ptr) -> *const c_char;
    webkit_script_dialog_prompt_set_text: fn(Ptr, *const c_char);
    webkit_script_dialog_close: fn(Ptr);
    webkit_file_chooser_request_get_select_multiple: fn(Ptr) -> c_int;
    webkit_file_chooser_request_select_files: fn(Ptr, *const *const c_char);
    webkit_file_chooser_request_cancel: fn(Ptr);
    webkit_option_menu_get_n_items: fn(Ptr) -> c_uint;
    webkit_option_menu_get_item: fn(Ptr, c_uint) -> Ptr;
    webkit_option_menu_activate_item: fn(Ptr, c_uint);
    webkit_option_menu_close: fn(Ptr);
    webkit_option_menu_item_get_label: fn(Ptr) -> *const c_char;
    webkit_option_menu_item_is_group_label: fn(Ptr) -> c_int;
    webkit_option_menu_item_is_enabled: fn(Ptr) -> c_int;
    webkit_option_menu_item_is_selected: fn(Ptr) -> c_int;
    webkit_policy_error_quark: fn() -> u32;
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

/// WPEPlatform is stable from 2.54 on. Older 2.x (Debian 13 has 2.48) has the same soname and
/// may have every symbol, with an API still changing under it.
const OLDEST: (c_uint, c_uint) = (2, 54);

/// WPE's functions, or why they can't be had: the library missing, too old, or short of one.
pub fn api() -> Result<&'static Api, &'static str> {
    API.get_or_init(|| {
        let api = Api::open()?;
        // SAFETY: plain getters with no arguments.
        let version = unsafe {
            (
                (api.webkit_get_major_version)(),
                (api.webkit_get_minor_version)(),
            )
        };
        if version < OLDEST {
            return Err(format!("this system has {}.{}", version.0, version.1));
        }
        Ok(api)
    })
    .as_ref()
    .map_err(String::as_str)
}

/// What the tab says where WPE isn't there.
pub fn missing() -> String {
    format!(
        "The browser tab needs WPE WebKit 2.54 or later: install the wpewebkit package \
         (Arch) or your distribution's WPE WebKit 2.0. ({})",
        api().err().unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpe_view_class_cursor_vfunc_offsets_match_header() {
        let base = std::mem::size_of::<glib::gobject_ffi::GObjectClass>();
        let ptr = std::mem::size_of::<usize>();
        assert_eq!(
            std::mem::offset_of!(WPEViewClass, set_cursor_from_name),
            base + 4 * ptr
        );
        assert_eq!(
            std::mem::offset_of!(WPEViewClass, set_cursor_from_bytes),
            base + 5 * ptr
        );
    }
}

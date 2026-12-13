//! Desktop notifications. On macOS they go through UNUserNotificationCenter: permission is
//! asked for when the user turns them on (which is what lists the app in System Settings →
//! Notifications), the answer can be read back, and a click comes back to us. UN needs an app bundle: outside one (a dev build run
//! from cargo) and off macOS, the app posts them itself.

use crate::EventSink;
use serde::Serialize;

// Off macOS it's always Granted.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Granted,
    Denied,
    /// Not asked yet.
    Prompt,
    /// Allowed without banners (alert style None): they only go to Notification Center.
    Quiet,
    /// Not an app bundle (a dev build run from cargo): `send` can't post them.
    Unbundled,
}

/// Takes clicks from here on, as Event::NotificationClick.
pub fn setup(events: EventSink) {
    #[cfg(target_os = "macos")]
    mac::setup(events);
    #[cfg(not(target_os = "macos"))]
    let _ = events;
}

pub fn permission() -> Result<Permission, String> {
    #[cfg(target_os = "macos")]
    return mac::permission();
    #[cfg(not(target_os = "macos"))]
    Ok(Permission::Granted)
}

/// The running app's bundle id; None outside a bundle.
pub fn bundle_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    return mac::bundle_id();
    #[cfg(not(target_os = "macos"))]
    None
}

/// Asks the OS, which asks the user once; after that it answers as they did.
pub fn request() -> Result<Permission, String> {
    #[cfg(target_os = "macos")]
    return mac::request();
    #[cfg(not(target_os = "macos"))]
    Ok(Permission::Granted)
}

/// `target`: what a click on it should show (the app reads it, "pane:<id>"), given back with
/// Event::NotificationClick. `sound`: `None` for silent, `Some("System")` for the OS default, or
/// a macOS system sound name like `"Glass"`. Fails where UN can't post, which the app does then.
pub fn send(
    title: &str,
    body: &str,
    target: Option<&str>,
    sound: Option<&str>,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if let Some(sent) = mac::send(title, body, target, sound) {
        if sent.is_ok() {
            if let Some(name) = sound.filter(|n| !n.eq_ignore_ascii_case("system")) {
                play_sound_throttled(name);
            }
        }
        return sent;
    }
    // No click comes back from the daemon here: a notification only tells.
    let _ = target;
    #[cfg(target_os = "linux")]
    {
        linux::send(title, body, sound)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (title, body, sound);
        Err(UNPOSTED.into())
    }
}

/// Plays a notification sound immediately (for auditioning in Settings).
pub fn play_sound(name: &str) {
    #[cfg(target_os = "macos")]
    mac::play_sound(name);
    #[cfg(target_os = "linux")]
    linux::play_sound(name);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = name;
}

/// Cooldown so several agents finishing in the same second don't stack overlapping chimes.
#[cfg(target_os = "macos")]
fn play_sound_throttled(name: &str) {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    const COOLDOWN: Duration = Duration::from_millis(1500);

    let now = Instant::now();
    if let Ok(mut last) = LAST.lock() {
        if last.is_some_and(|t| now.saturating_duration_since(t) < COOLDOWN) {
            return;
        }
        *last = Some(now);
    }
    mac::play_sound(name);
}

/// What `send` says where it can't post: outside an app bundle, or on a platform with no sender.
pub const UNPOSTED: &str = "Notifications are posted by the app here";

/// The session's notification daemon (org.freedesktop.Notifications) through `gdbus`, which
/// comes with GLib as the file-manager call in `launch::reveal` relies on.
#[cfg(target_os = "linux")]
mod linux {
    use std::process::Stdio;

    /// A GVariant text string: gdbus parses its arguments as GVariant.
    fn quoted(s: &str) -> String {
        let escaped = s
            .replace('\0', "")
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        format!("'{escaped}'")
    }

    /// Daemons may read the body as markup: a commit message's `<` or `&` shows as written.
    fn plain(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    fn freedesktop_sound(name: &str) -> &'static str {
        match name.to_ascii_lowercase().as_str() {
            "pop" | "ping" => "message-new-instant",
            "submarine" | "purr" => "bell",
            _ => "complete",
        }
    }

    fn hints(sound: Option<&str>) -> String {
        match sound {
            Some(name) => format!("@a{{sv}} {{'sound-name': <'{}'>}}", freedesktop_sound(name)),
            None => "@a{sv} {'suppress-sound': <true>}".into(),
        }
    }

    pub fn send(title: &str, body: &str, sound: Option<&str>) -> Result<(), String> {
        // Typed, so it marshals the same with or without the daemon's introspection.
        let mut cmd = crate::launch::desktop_tool("gdbus");
        let hint = hints(sound);
        cmd.args([
            "call",
            "--session",
            "--dest=org.freedesktop.Notifications",
            "--object-path=/org/freedesktop/Notifications",
            "--method=org.freedesktop.Notifications.Notify",
            "'GitViber'",
            "uint32 0",
            "'gitviber'",
        ])
        .args([quoted(title), quoted(&plain(body))])
        .args(["@as []", &hint, "int32 -1"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        let out = crate::process::spawn(&mut cmd)
            .and_then(|c| c.wait_with_output())
            .map_err(|e| format!("gdbus: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let why = String::from_utf8_lossy(&out.stderr);
        Err(format!("No notification daemon answered: {}", why.trim()))
    }

    pub fn play_sound(name: &str) {
        let mut cmd = crate::launch::desktop_tool("canberra-gtk-play");
        cmd.args(["-i", freedesktop_sound(name)])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = crate::process::spawn(&mut cmd);
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn text_is_quoted_for_gvariant() {
            assert_eq!(
                super::quoted("it's a\\b\r\nc\0d"),
                "'it\\'s a\\\\b\\r\\ncd'"
            );
        }

        #[test]
        fn a_body_shows_markup_as_written() {
            assert_eq!(super::plain("a <b> & c"), "a &lt;b&gt; &amp; c");
        }

        #[test]
        fn hints_suppress_or_select_sound() {
            assert_eq!(super::hints(None), "@a{sv} {'suppress-sound': <true>}");
            assert_eq!(
                super::hints(Some("Glass")),
                "@a{sv} {'sound-name': <'complete'>}"
            );
            assert_eq!(
                super::hints(Some("Pop")),
                "@a{sv} {'sound-name': <'message-new-instant'>}"
            );
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Permission;
    use crate::objc::{c_string, ns_string, rust_string};
    use block2::{Block, RcBlock};
    use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
    use objc2::{define_class, msg_send, ClassType};
    use std::ffi::CStr;
    use std::sync::{mpsc, OnceLock};
    use std::time::Duration;

    #[link(name = "UserNotifications", kind = "framework")]
    extern "C" {}

    static EVENTS: OnceLock<crate::EventSink> = OnceLock::new();

    // Every call is bounded: one stuck in XPC to usernotificationsd would otherwise hold a
    // thread for good.
    const REPLY: Duration = Duration::from_secs(2);
    // The answer to the permission prompt comes once the user clicks, so it gets longer.
    const ANSWER: Duration = Duration::from_secs(120);
    const SOUND_AND_ALERT: usize = 1 << 1 | 1 << 2; // UNAuthorizationOptions
    const BANNER_LIST_SOUND: usize = 1 << 4 | 1 << 3 | 1 << 1; // UNNotificationPresentationOptions
    const TARGET: &CStr = c"target";

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and Delegate has no Drop.
        #[unsafe(super(NSObject))]
        #[name = "GitViberNotificationDelegate"]
        struct Delegate;

        impl Delegate {
            // Without it macOS keeps a notification out of sight while the app is in front:
            // the test one is sent from Settings.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: *mut AnyObject,
                _note: *mut AnyObject,
                done: &Block<dyn Fn(usize)>,
            ) {
                done.call((BANNER_LIST_SOUND,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: *mut AnyObject,
                response: *mut AnyObject,
                done: &Block<dyn Fn()>,
            ) {
                let target = unsafe {
                    let note: *mut AnyObject = msg_send![response, notification];
                    target_of(msg_send![note, request])
                };
                if let Some(events) = EVENTS.get() {
                    events(crate::Event::NotificationClick(target));
                }
                done.call(());
            }
        }
    );

    /// The app's center, inside an app bundle only: elsewhere `currentNotificationCenter`
    /// throws, and the app aborts.
    fn center() -> Option<*mut AnyObject> {
        static BUNDLED: OnceLock<bool> = OnceLock::new();
        let bundled = *BUNDLED.get_or_init(|| {
            bundle_id().is_some()
                && objc2::rc::autoreleasepool(|_| unsafe {
                    let main: *mut AnyObject = msg_send![AnyClass::get(c"NSBundle")?, mainBundle];
                    rust_string(msg_send![main, bundlePath])
                })
                .is_some_and(|p| p.ends_with(".app"))
        });
        if !bundled {
            return None;
        }
        let center: *mut AnyObject = unsafe {
            msg_send![
                AnyClass::get(c"UNUserNotificationCenter")?,
                currentNotificationCenter
            ]
        };
        (!center.is_null()).then_some(center)
    }

    pub fn setup(events: crate::EventSink) {
        let _ = EVENTS.set(events);
        let Some(center) = center() else { return };
        unsafe {
            // The center holds its delegate weakly: this one is never released.
            let delegate: *mut AnyObject = msg_send![Delegate::class(), new];
            let _: () = msg_send![center, setDelegate: delegate];
        }
    }

    /// Runs `call` with a sender for its completion handler's answer, and waits that long for it.
    fn ask<T: 'static>(wait: Duration, call: impl FnOnce(mpsc::Sender<T>)) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        call(tx);
        rx.recv_timeout(wait).ok()
    }

    unsafe fn error_text(error: *mut AnyObject) -> String {
        let text: *mut AnyObject = msg_send![error, localizedDescription];
        rust_string(text).unwrap_or_else(|| "macOS refused".into())
    }

    // Each runs in a pool of its own: the commands call them on worker threads, which have none.
    pub fn permission() -> Result<Permission, String> {
        objc2::rc::autoreleasepool(|_| {
            let Some(center) = center() else {
                return Ok(Permission::Unbundled);
            };
            let settings = ask(REPLY, |tx| {
                let done = RcBlock::new(move |settings: *mut AnyObject| unsafe {
                    let status: isize = msg_send![settings, authorizationStatus];
                    let alerts: isize = msg_send![settings, alertSetting];
                    let style: isize = msg_send![settings, alertStyle];
                    let listed: isize = msg_send![settings, notificationCenterSetting];
                    let _ = tx.send((status, alerts, style, listed));
                });
                unsafe {
                    let _: () =
                        msg_send![center, getNotificationSettingsWithCompletionHandler: &*done];
                }
            });
            settings
                .map(|(status, alerts, style, listed)| {
                    map_permission(status, alerts, style, listed)
                })
                .ok_or_else(|| "macOS didn't say whether notifications are allowed".into())
        })
    }

    /// UNAuthorizationStatus; UNNotificationSetting for alerts; UNAlertStyle; UNNotificationSetting
    /// for Notification Center. Authorized isn't shown: in System Settings alerts can be off, or
    /// their style None, with the app still authorized (MonoCode's map_permission). Then only
    /// "Show in Notification Center" still keeps them, quietly; without it macOS takes every
    /// notification and shows none.
    pub(super) fn map_permission(
        status: isize,
        alerts: isize,
        style: isize,
        listed: isize,
    ) -> Permission {
        const NOT_DETERMINED: isize = 0;
        const DENIED: isize = 1;
        const DISABLED: isize = 1;
        const ENABLED: isize = 2;
        const NONE: isize = 0;
        match status {
            NOT_DETERMINED => Permission::Prompt,
            DENIED => Permission::Denied,
            _ if alerts != DISABLED && style != NONE => Permission::Granted,
            _ if listed == ENABLED => Permission::Quiet,
            _ => Permission::Denied,
        }
    }

    /// The running app's own id: the dev bundle's isn't the config's.
    pub fn bundle_id() -> Option<String> {
        objc2::rc::autoreleasepool(|_| unsafe {
            let main: *mut AnyObject = msg_send![AnyClass::get(c"NSBundle")?, mainBundle];
            rust_string(msg_send![main, bundleIdentifier])
        })
    }

    pub fn request() -> Result<Permission, String> {
        objc2::rc::autoreleasepool(|_| {
            let Some(center) = center() else {
                return Ok(Permission::Unbundled);
            };
            let answer = ask(ANSWER, |tx| {
                let done = RcBlock::new(move |granted: Bool, error: *mut AnyObject| {
                    let _ = tx.send(if error.is_null() {
                        Ok(granted.as_bool())
                    } else {
                        Err(unsafe { error_text(error) })
                    });
                });
                unsafe {
                    let _: () = msg_send![center, requestAuthorizationWithOptions: SOUND_AND_ALERT, completionHandler: &*done];
                }
            });
            match answer {
                Some(Ok(true)) => Ok(Permission::Granted),
                Some(Ok(false)) => Ok(Permission::Denied),
                Some(Err(e)) => Err(e),
                // Still unanswered: the prompt waits in Notification Center.
                None => Ok(Permission::Prompt),
            }
        })
    }

    /// None outside an app bundle, where the app posts instead.
    pub fn send(
        title: &str,
        body: &str,
        target: Option<&str>,
        sound: Option<&str>,
    ) -> Option<Result<(), String>> {
        let system_sound = sound.is_some_and(|n| n.eq_ignore_ascii_case("system"));
        objc2::rc::autoreleasepool(|_| {
            let center = center()?;
            // Asked here, not trusted from the page: macOS takes a notification it won't show
            // (alerts turned off in System Settings) without an error.
            match permission() {
                Ok(Permission::Granted | Permission::Quiet) => {}
                Ok(_) => {
                    return Some(Err(
                        "GitViber isn't allowed to show notifications: see System Settings → Notifications".into(),
                    ))
                }
                Err(e) => return Some(Err(e)),
            }
            let sent = ask(REPLY, |tx| unsafe {
                let Some(request) = build(title, body, target, system_sound) else {
                    let _ = tx.send(Err("Could not build the notification".to_string()));
                    return;
                };
                let done = RcBlock::new(move |error: *mut AnyObject| {
                    let _ = tx.send(if error.is_null() {
                        Ok(())
                    } else {
                        Err(error_text(error))
                    });
                });
                let _: () = msg_send![center, addNotificationRequest: request, withCompletionHandler: &*done];
            });
            // No answer in time isn't a failure: it's on its way, or macOS is slow to say.
            Some(sent.unwrap_or(Ok(())))
        })
    }

    /// Plays a macOS system sound by name (`Glass`, `Pop`, `Hero`, etc.) via `NSSound`.
    pub fn play_sound(name: &str) {
        let lookup = if name.eq_ignore_ascii_case("system") {
            "Glass"
        } else {
            name
        };
        objc2::rc::autoreleasepool(|_| unsafe {
            let Some(cls) = AnyClass::get(c"NSSound") else {
                return;
            };
            let sound: *mut AnyObject = msg_send![cls, soundNamed: ns_string(&c_string(lookup))];
            if !sound.is_null() {
                let _: Bool = msg_send![sound, stop];
                let _: Bool = msg_send![sound, play];
            }
        });
    }

    /// An autoreleased UNNotificationRequest, shown at once; silent unless `system_sound` is true.
    pub(super) unsafe fn build(
        title: &str,
        body: &str,
        target: Option<&str>,
        system_sound: bool,
    ) -> Option<*mut AnyObject> {
        let content: *mut AnyObject =
            msg_send![AnyClass::get(c"UNMutableNotificationContent")?, new];
        if content.is_null() {
            return None;
        }
        let filled = (|| {
            let _: () = msg_send![content, setTitle: ns_string(&c_string(title))];
            let _: () = msg_send![content, setBody: ns_string(&c_string(body))];
            if system_sound {
                let sound: *mut AnyObject =
                    msg_send![AnyClass::get(c"UNNotificationSound")?, defaultSound];
                let _: () = msg_send![content, setSound: sound];
            }
            if let Some(target) = target {
                let info: *mut AnyObject = msg_send![
                    AnyClass::get(c"NSDictionary")?,
                    dictionaryWithObject: ns_string(&c_string(target)),
                    forKey: ns_string(TARGET)
                ];
                let _: () = msg_send![content, setUserInfo: info];
            }
            let uuid: *mut AnyObject = msg_send![AnyClass::get(c"NSUUID")?, UUID];
            let id: *mut AnyObject = msg_send![uuid, UUIDString];
            let request: *mut AnyObject = msg_send![
                AnyClass::get(c"UNNotificationRequest")?,
                requestWithIdentifier: id,
                content: content,
                trigger: std::ptr::null_mut::<AnyObject>()
            ];
            (!request.is_null()).then_some(request)
        })();
        let _: () = msg_send![content, release];
        filled
    }

    /// Whether `request`'s content carries a `UNNotificationSound`.
    #[cfg(test)]
    pub(super) unsafe fn has_sound(request: *mut AnyObject) -> bool {
        let content: *mut AnyObject = msg_send![request, content];
        let sound: *mut AnyObject = msg_send![content, sound];
        !sound.is_null()
    }

    /// What a click on `request` gives back.
    pub(super) unsafe fn target_of(request: *mut AnyObject) -> Option<String> {
        let content: *mut AnyObject = msg_send![request, content];
        let info: *mut AnyObject = msg_send![content, userInfo];
        let value: *mut AnyObject = msg_send![info, objectForKey: ns_string(TARGET)];
        rust_string(value)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    use super::*;

    /// A test binary isn't an app bundle: UN is never touched (it would abort), and the
    /// framework is linked for the bundled app.
    #[cfg(target_os = "macos")]
    #[test]
    fn stays_off_outside_an_app_bundle() {
        assert_eq!(permission(), Ok(Permission::Unbundled));
        assert_eq!(request(), Ok(Permission::Unbundled));
        assert!(objc2::runtime::AnyClass::get(c"UNUserNotificationCenter").is_some());
    }

    /// Authorized isn't enough: alerts off, or their style None, shows nothing unless Notification
    /// Center keeps them.
    #[cfg(target_os = "macos")]
    #[test]
    fn allowed_means_they_show_somewhere() {
        use mac::map_permission;
        assert_eq!(map_permission(0, 0, 0, 0), Permission::Prompt);
        assert_eq!(map_permission(1, 2, 1, 2), Permission::Denied);
        assert_eq!(map_permission(2, 2, 1, 2), Permission::Granted);
        assert_eq!(
            map_permission(2, 2, 2, 1),
            Permission::Granted,
            "alerts, not listed"
        );
        assert_eq!(
            map_permission(3, 2, 1, 2),
            Permission::Granted,
            "provisional"
        );
        assert_eq!(
            map_permission(2, 1, 1, 1),
            Permission::Denied,
            "alerts off, not listed"
        );
        assert_eq!(
            map_permission(2, 2, 0, 1),
            Permission::Denied,
            "style None, not listed"
        );
        assert_eq!(
            map_permission(2, 2, 0, 2),
            Permission::Quiet,
            "style None, listed"
        );
        assert_eq!(
            map_permission(2, 1, 1, 2),
            Permission::Quiet,
            "alerts off, listed"
        );
    }

    /// What's sent carries the target a click gives back; a NUL from a terminal doesn't stop it.
    /// Sound is attached only when requested (off by default).
    #[cfg(target_os = "macos")]
    #[test]
    fn a_request_carries_its_target() {
        objc2::rc::autoreleasepool(|_| unsafe {
            let request = mac::build("Claude Code", "Needs\0 you", Some("pane:7"), false).unwrap();
            assert_eq!(mac::target_of(request), Some("pane:7".into()));
            assert!(!mac::has_sound(request));
            let request = mac::build("Push finished", "", None, true).unwrap();
            assert_eq!(mac::target_of(request), None);
            assert!(mac::has_sound(request));
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn system_chimes_exist_in_appkit() {
        use crate::objc::{c_string, ns_string};
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject};
        objc2::rc::autoreleasepool(|_| unsafe {
            let cls = AnyClass::get(c"NSSound").unwrap();
            for name in ["Glass", "Pop", "Hero", "Ping", "Purr", "Submarine"] {
                let sound: *mut AnyObject = msg_send![cls, soundNamed: ns_string(&c_string(name))];
                assert!(!sound.is_null(), "macOS system sound {name} should load");
            }
        });
    }
}

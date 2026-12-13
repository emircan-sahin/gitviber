//! An agent tab's cookies, for its sessions (browser/sessions.rs): read, set and cleared only in
//! a store of its own, never in the user's.

use super::engine::{self, Store};
use super::wpe::{self, Api, Ptr};
use super::{asked, main_reply};
use crate::sessions::Cookie;
use gitviber_core::Res;
use glib::ffi::{g_date_time_new_from_unix_utc, g_date_time_to_unix, g_date_time_unref, GError};
use std::cell::Cell;
use std::ffi::{c_void, CString};
use std::rc::Rc;

/// The user's own logins never go into a session, nor does one go over them.
const SHARED: &str = "This tab is in your own cookies and logins (--shared): sessions save, \
                      load and clear only in a tab of its own.";

/// The tab has a store of its own, which sessions may change; an error for a shared one.
pub fn agent_own_store(id: &str) -> Res<()> {
    own(id).map(drop)
}

pub fn agent_cookies(id: &str, done: Box<dyn FnOnce(Vec<Cookie>)>) -> Res<()> {
    let store = own(id)?;
    let reply = main_reply(done, Vec::new)?;
    type Got = Box<dyn FnOnce(Vec<Cookie>)>;
    unsafe extern "C" fn on_got(manager: Ptr, result: Ptr, data: *mut c_void) {
        let done = Box::from_raw(data as *mut Got);
        let Ok(api) = wpe::api() else {
            return done(Vec::new());
        };
        let mut err: *mut GError = std::ptr::null_mut();
        let list = (api.webkit_cookie_manager_get_all_cookies_finish)(manager, result, &mut err);
        if !err.is_null() {
            engine::take_error(err);
        }
        let mut out = Vec::new();
        let mut node = list;
        while !node.is_null() {
            let ptr = (*node).data as Ptr;
            if !ptr.is_null() {
                out.push(read_cookie(api, ptr));
                (api.soup_cookie_free)(ptr);
            }
            node = (*node).next;
        }
        if !list.is_null() {
            glib::ffi::g_list_free(list);
        }
        done(out);
    }
    engine::run(move |api| unsafe {
        let session = engine::session_of(api, &store);
        let manager = (api.webkit_network_session_get_cookie_manager)(session);
        let cb: Box<Got> = Box::new(Box::new(move |cookies| reply.send(cookies)));
        (api.webkit_cookie_manager_get_all_cookies)(
            manager,
            std::ptr::null_mut(),
            Some(on_got),
            Box::into_raw(cb) as *mut c_void,
        );
    });
    Ok(())
}

/// Each of `cookies` set in the tab's own store; `done` once WebKit has them all.
pub fn agent_set_cookies(id: &str, cookies: Vec<Cookie>, done: Box<dyn FnOnce(())>) -> Res<()> {
    let store = own(id)?;
    if cookies.is_empty() {
        done(());
        return Ok(());
    }
    let reply = main_reply(done, || ())?;
    type OneDone = Box<dyn FnOnce()>;
    unsafe extern "C" fn on_added(manager: Ptr, result: Ptr, data: *mut c_void) {
        let one = Box::from_raw(data as *mut OneDone);
        if let Ok(api) = wpe::api() {
            let mut err: *mut GError = std::ptr::null_mut();
            if (api.webkit_cookie_manager_add_cookie_finish)(manager, result, &mut err) == 0 {
                engine::take_error(err);
            }
        }
        one();
    }
    engine::run(move |api| unsafe {
        let session = engine::session_of(api, &store);
        let manager = (api.webkit_network_session_get_cookie_manager)(session);
        let made: Vec<Ptr> = cookies.iter().filter_map(|c| make_cookie(api, c)).collect();
        if made.is_empty() {
            reply.send(());
            return;
        }
        let left = Rc::new(Cell::new(made.len()));
        let reply = Rc::new(Cell::new(Some(reply)));
        for cookie in made {
            let (left, reply) = (left.clone(), reply.clone());
            let cb: Box<OneDone> = Box::new(Box::new(move || {
                let rem = left.get().saturating_sub(1);
                left.set(rem);
                if rem == 0 {
                    if let Some(reply) = reply.take() {
                        reply.send(());
                    }
                }
            }));
            (api.webkit_cookie_manager_add_cookie)(
                manager,
                cookie,
                std::ptr::null_mut(),
                Some(on_added),
                Box::into_raw(cb) as *mut c_void,
            );
            (api.soup_cookie_free)(cookie);
        }
    });
    Ok(())
}

/// Everything the tab's own store keeps, gone: cookies, storage, caches.
pub fn agent_clear_store(id: &str, done: Box<dyn FnOnce(())>) -> Res<()> {
    let store = own(id)?;
    let reply = main_reply(done, || ())?;
    engine::clear_data(store, move |_| reply.send(()));
    Ok(())
}

fn own(id: &str) -> Res<Store> {
    asked(id)
        .store
        .map(Store::Agent)
        .ok_or_else(|| SHARED.into())
}

unsafe fn read_cookie(api: &Api, c: Ptr) -> Cookie {
    let expires_dt = (api.soup_cookie_get_expires)(c);
    let expires = (!expires_dt.is_null()).then(|| g_date_time_to_unix(expires_dt) as f64);
    let same_site = match (api.soup_cookie_get_same_site_policy)(c) {
        wpe::SOUP_SAME_SITE_LAX => Some("lax".into()),
        wpe::SOUP_SAME_SITE_STRICT => Some("strict".into()),
        wpe::SOUP_SAME_SITE_NONE => Some("none".into()),
        _ => None,
    };
    Cookie {
        name: engine::text((api.soup_cookie_get_name)(c)),
        value: engine::text((api.soup_cookie_get_value)(c)),
        domain: engine::text((api.soup_cookie_get_domain)(c)),
        path: engine::text((api.soup_cookie_get_path)(c)),
        expires,
        secure: (api.soup_cookie_get_secure)(c) != 0,
        http_only: (api.soup_cookie_get_http_only)(c) != 0,
        same_site,
    }
}

unsafe fn make_cookie(api: &Api, c: &Cookie) -> Option<Ptr> {
    let name = CString::new(c.name.as_str()).ok()?;
    let value = CString::new(c.value.as_str()).ok()?;
    let domain = CString::new(c.domain.as_str()).ok()?;
    let path = CString::new(c.path.as_str()).ok()?;
    let cookie = (api.soup_cookie_new)(
        name.as_ptr(),
        value.as_ptr(),
        domain.as_ptr(),
        path.as_ptr(),
        -1,
    );
    if cookie.is_null() {
        return None;
    }
    if let Some(at) = c.expires.filter(|v| v.is_finite()) {
        let dt = g_date_time_new_from_unix_utc(at.floor() as i64);
        if !dt.is_null() {
            (api.soup_cookie_set_expires)(cookie, dt);
            g_date_time_unref(dt);
        }
    }
    (api.soup_cookie_set_secure)(cookie, c.secure as i32);
    (api.soup_cookie_set_http_only)(cookie, c.http_only as i32);
    (api.soup_cookie_set_same_site_policy)(cookie, same_site_policy(c.same_site.as_deref()));
    Some(cookie)
}

fn same_site_policy(same_site: Option<&str>) -> u32 {
    match same_site {
        Some(s) if s.eq_ignore_ascii_case("lax") => wpe::SOUP_SAME_SITE_LAX,
        Some(s) if s.eq_ignore_ascii_case("strict") => wpe::SOUP_SAME_SITE_STRICT,
        _ => wpe::SOUP_SAME_SITE_NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_site_policy_is_case_insensitive_and_defaults_to_none() {
        assert_eq!(same_site_policy(Some("lax")), wpe::SOUP_SAME_SITE_LAX);
        assert_eq!(same_site_policy(Some("Lax")), wpe::SOUP_SAME_SITE_LAX);
        assert_eq!(same_site_policy(Some("STRICT")), wpe::SOUP_SAME_SITE_STRICT);
        assert_eq!(same_site_policy(Some("none")), wpe::SOUP_SAME_SITE_NONE);
        assert_eq!(same_site_policy(None), wpe::SOUP_SAME_SITE_NONE);
    }

    #[test]
    fn a_soup_cookie_round_trips_when_wpe_is_present() {
        let Ok(api) = wpe::api() else {
            return;
        };
        let saved = Cookie {
            name: "sid".into(),
            value: "s3cret".into(),
            domain: ".app.test".into(),
            path: "/".into(),
            expires: Some(1_893_456_000.0),
            secure: true,
            http_only: true,
            same_site: Some("strict".into()),
        };
        unsafe {
            let raw = make_cookie(api, &saved).unwrap();
            assert_eq!(read_cookie(api, raw), saved);
            (api.soup_cookie_free)(raw);

            let plain = Cookie {
                expires: None,
                secure: false,
                http_only: false,
                same_site: Some("none".into()),
                ..saved.clone()
            };
            let raw = make_cookie(api, &plain).unwrap();
            assert_eq!(read_cookie(api, raw), plain);
            (api.soup_cookie_free)(raw);

            // Non-finite expiry drops expiry cleanly; NUL byte in name is rejected.
            let nan_exp = Cookie {
                expires: Some(f64::NAN),
                same_site: Some("Lax".into()),
                ..saved.clone()
            };
            let raw = make_cookie(api, &nan_exp).unwrap();
            let got = read_cookie(api, raw);
            assert_eq!(got.expires, None);
            assert_eq!(got.same_site.as_deref(), Some("lax"));
            (api.soup_cookie_free)(raw);

            let nul = Cookie {
                name: "a\0b".into(),
                ..saved
            };
            assert!(make_cookie(api, &nul).is_none());
        }
    }
}

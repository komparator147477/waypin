//! Global shortcut through xdg-desktop-portal's `GlobalShortcuts` interface
//! (KDE Plasma, GNOME, Hyprland with xdph, …), over gio's D-Bus — no extra crates.
//!
//! What makes it work for a non-sandboxed app (tested on KDE Plasma 6.8 and
//! Hyprland + xdph):
//! - The app id must name an installed `.desktop` file (`io.github.xxanqw.waypin.desktop`),
//!   or `Registry.Register` fails with "App info not found" and `CreateSession`
//!   with "An app id is required".
//! - Subscribe to each request's `Response` *before* making the call.
//! - Keep the D-Bus connection open: the portal session, and with it the
//!   shortcut, ends when the connection closes.
//! - KDE asks the user once to confirm the shortcut (and lets them pick another
//!   key); `BindShortcuts` blocks until they answer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk::gio;
use gtk::glib::{self, variant::ObjectPath, ToVariant, Variant};

use super::{ListenError, OnPressed};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const GLOBAL_SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const REGISTRY: &str = "org.freedesktop.host.portal.Registry";
const SHORTCUT_ID: &str = "toggle";

/// Block, calling `on_pressed` on every activation. `Unavailable` when there's
/// no session bus or no portal backend implementing GlobalShortcuts.
pub fn listen(on_pressed: OnPressed, trigger: &str) -> Result<(), ListenError> {
    // Signal callbacks run on the thread-default context of the subscriber,
    // so this thread gets its own context and iterates it.
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| Session::open()?.run(&context, on_pressed, trigger))
        .map_err(|e| ListenError::Failed(format!("main context: {e}")))?
}

/// A portal request's `Response`: (code, results).
type Response = (u32, HashMap<String, Variant>);

struct Session {
    bus: gio::DBusConnection,
    /// `:1.42` → `1_42`, the sender part of request object paths.
    sender: String,
}

impl Session {
    fn open() -> Result<Self, ListenError> {
        let bus = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)
            .map_err(|e| ListenError::Unavailable(format!("no D-Bus session bus ({e})")))?;
        let sender = bus
            .unique_name()
            .map(|n| n.trim_start_matches(':').replace('.', "_"))
            .ok_or_else(|| ListenError::Failed("D-Bus connection has no unique name".into()))?;
        let session = Self { bus, sender };
        let version = session
            .call(
                "org.freedesktop.DBus.Properties",
                "Get",
                &(GLOBAL_SHORTCUTS, "version").to_variant(),
            )
            .map_err(|e| {
                ListenError::Unavailable(format!("no portal GlobalShortcuts backend ({e})"))
            })?;
        eprintln!(
            "waypin: portal GlobalShortcuts version {}",
            version.child_value(0).as_variant().map_or_else(
                || "?".to_string(),
                |v| v.get::<u32>().map_or("?".into(), |v| v.to_string())
            )
        );
        Ok(session)
    }

    fn call(&self, interface: &str, method: &str, args: &Variant) -> Result<Variant, glib::Error> {
        self.bus.call_sync(
            Some(PORTAL),
            PORTAL_PATH,
            interface,
            method,
            Some(args),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::Cancellable>,
        )
    }

    /// Make a portal request and wait for its `Response`; returns the results
    /// on success (response code 0).
    fn request(
        &self,
        context: &glib::MainContext,
        method: &str,
        build_args: impl FnOnce(&str) -> Variant,
    ) -> Result<HashMap<String, Variant>, ListenError> {
        let token = new_token();
        let path = format!("{PORTAL_PATH}/request/{}/{token}", self.sender);
        let response: Rc<RefCell<Option<Response>>> = Rc::default();
        let response_in_cb = response.clone();
        let subscription = self.bus.signal_subscribe(
            Some(PORTAL),
            Some("org.freedesktop.portal.Request"),
            Some("Response"),
            Some(&path),
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, params| {
                *response_in_cb.borrow_mut() = params.get::<Response>();
            },
        );
        let result = self.call(GLOBAL_SHORTCUTS, method, &build_args(&token));
        if let Err(e) = result {
            self.bus.signal_unsubscribe(subscription);
            return Err(ListenError::Failed(format!("{method}: {e}")));
        }
        // No timeout: KDE's BindShortcuts waits for the user's confirmation.
        while response.borrow().is_none() {
            context.iteration(true);
        }
        self.bus.signal_unsubscribe(subscription);
        let (code, results) = response.take().expect("loop ends with a response");
        match code {
            0 => Ok(results),
            1 => Err(ListenError::Failed(format!(
                "{method}: cancelled by the user"
            ))),
            _ => Err(ListenError::Failed(format!(
                "{method}: failed (code {code})"
            ))),
        }
    }

    fn run(
        self,
        context: &glib::MainContext,
        on_pressed: OnPressed,
        trigger: &str,
    ) -> Result<(), ListenError> {
        // Tell the portal who we are (xdg-desktop-portal ≥ 1.19). Failing here
        // is not fatal by itself: under systemd the app id can also come from
        // the unit name of an XDG autostart entry.
        if let Err(e) = self.call(
            REGISTRY,
            "Register",
            &(waypin_lib::APP_ID, vardict()).to_variant(),
        ) {
            eprintln!("waypin: portal Registry.Register: {e}");
        }

        let session_token = new_token();
        let results = self.request(context, "CreateSession", |token| {
            (dict([
                ("handle_token", token.to_variant()),
                ("session_handle_token", session_token.to_variant()),
            ]),)
                .to_variant()
        })?;
        let session_path = results
            .get("session_handle")
            .and_then(|v| v.str().map(str::to_owned))
            .ok_or_else(|| ListenError::Failed("CreateSession: no session_handle".into()))?;
        let session = ObjectPath::try_from(session_path.clone())
            .map_err(|e| ListenError::Failed(format!("CreateSession: {e}")))?;

        let bound = self.request(context, "ListShortcuts", |token| {
            (&session, dict([("handle_token", token.to_variant())])).to_variant()
        })?;
        if !has_toggle(&bound) {
            let shortcuts = vec![(
                SHORTCUT_ID,
                dict([
                    ("description", "Show clipboard preview".to_variant()),
                    ("preferred_trigger", trigger.to_variant()),
                ]),
            )];
            self.request(context, "BindShortcuts", |token| {
                (
                    &session,
                    shortcuts,
                    "",
                    dict([("handle_token", token.to_variant())]),
                )
                    .to_variant()
            })?;
        }
        eprintln!("waypin: listening for the portal global shortcut (suggested {trigger})");

        let closed = Rc::new(std::cell::Cell::new(false));
        let closed_in_cb = closed.clone();
        let _closed_subscription = self.bus.signal_subscribe(
            Some(PORTAL),
            Some("org.freedesktop.portal.Session"),
            Some("Closed"),
            Some(&session_path),
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, _| closed_in_cb.set(true),
        );
        let session_for_cb = session_path.clone();
        let _activated_subscription = self.bus.signal_subscribe(
            Some(PORTAL),
            Some(GLOBAL_SHORTCUTS),
            Some("Activated"),
            Some(PORTAL_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, params| {
                // (session_handle, shortcut_id, timestamp, options). Only
                // Activated: invoking a KDE shortcut over D-Bus sends no Deactivated.
                let session = params.child_value(0);
                let id = params.child_value(1);
                if session.str() == Some(&session_for_cb) && id.str() == Some(SHORTCUT_ID) {
                    on_pressed();
                }
            },
        );
        while !closed.get() {
            context.iteration(true);
        }
        Err(ListenError::Failed(
            "the portal closed the shortcut session".into(),
        ))
    }
}

fn has_toggle(results: &HashMap<String, Variant>) -> bool {
    results
        .get("shortcuts")
        .and_then(|v| v.get::<Vec<(String, HashMap<String, Variant>)>>())
        .is_some_and(|shortcuts| shortcuts.iter().any(|(id, _)| id == SHORTCUT_ID))
}

fn vardict() -> HashMap<String, Variant> {
    HashMap::new()
}

fn dict<const N: usize>(entries: [(&str, Variant); N]) -> HashMap<String, Variant> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

fn new_token() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    format!(
        "waypin_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

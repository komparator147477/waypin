//! XDG GlobalShortcuts over GIO D-Bus. Follow the portal's Request and
//! Session conventions, including subscribing before issuing a request.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::gio::{self, prelude::*};
use gtk::glib::{self, variant::ObjectPath, ToVariant, Variant};

use super::{wake_on_cancel, ListenError, Listener};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const GLOBAL_SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const REGISTRY: &str = "org.freedesktop.host.portal.Registry";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";
const DBUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const SHORTCUT_ID: &str = "toggle";
const CALL_TIMEOUT_MS: i32 = 5_000;
const CREATE_TIMEOUT: Duration = Duration::from_secs(10);
// BindShortcuts may open a confirmation dialog (KDE asks on first use).
// Wait for the user however long it takes: a timeout would end the daemon
// while the dialog is still open.
const BIND_TIMEOUT: Option<Duration> = None;

type Dict = HashMap<String, Variant>;
type Response = (u32, Dict);

pub fn listen(listener: &Listener<'_>, trigger: &str) -> Result<(), ListenError> {
    let context = glib::MainContext::new();
    let _cancel = wake_on_cancel(listener.stop, &context);
    context
        .with_thread_default(|| {
            let address =
                gio::dbus_address_get_for_bus_sync(gio::BusType::Session, Some(listener.stop))
                    .map_err(|e| ListenError::Unavailable(format!("no D-Bus session bus ({e})")))?;
            let session = Session::open(&address, listener.stop)?;
            session.run(&context, listener, trigger, CREATE_TIMEOUT, BIND_TIMEOUT)
        })
        .map_err(|e| ListenError::Failed(format!("main context: {e}")))?
}

struct Subscription<'a>(&'a gio::DBusConnection, Option<gio::SignalSubscriptionId>);

impl Drop for Subscription<'_> {
    fn drop(&mut self) {
        self.0.signal_unsubscribe(self.1.take().unwrap());
    }
}

struct Session {
    bus: gio::DBusConnection,
    owner: String,
    sender: String,
    lost: gio::Cancellable,
    stop: gio::Cancellable,
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.bus.is_closed() {
            if let Err(error) = self.bus.close_sync(gio::Cancellable::NONE) {
                eprintln!("waypin: could not close portal D-Bus connection: {error}");
            }
        }
    }
}

impl Session {
    fn open(address: &str, stop: &gio::Cancellable) -> Result<Self, ListenError> {
        // A dedicated bus connection avoids GLib exiting the entire process
        // on disconnect and gives every reconnect its own portal sessions.
        let bus = gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            Some(stop),
        )
        .map_err(|e| ListenError::Unavailable(format!("no D-Bus session bus ({e})")))?;
        bus.set_exit_on_close(false);
        let sender = bus
            .unique_name()
            .map(|name| name.trim_start_matches(':').replace('.', "_"))
            .ok_or_else(|| ListenError::Failed("D-Bus connection has no unique name".into()))?;
        // A property call on the well-known name allows D-Bus activation.
        bus.call_sync(
            Some(PORTAL),
            PORTAL_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&(GLOBAL_SHORTCUTS, "version").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            Some(stop),
        )
        .map_err(|error| probe_error(&error))?;
        let lost = gio::Cancellable::new();
        let disconnected = lost.clone();
        bus.connect_closed(move |_, _, _| disconnected.cancel());
        Ok(Self {
            bus,
            owner: String::new(),
            sender,
            lost,
            stop: stop.clone(),
        })
    }

    fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<&Variant>,
    ) -> Result<Variant, glib::Error> {
        self.bus.call_sync(
            Some(&self.owner),
            path,
            interface,
            method,
            args,
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            CALL_TIMEOUT_MS,
            Some(&self.stop),
        )
    }

    fn close(&self, path: &str, interface: &str) {
        if self.bus.is_closed() || self.lost.is_cancelled() {
            return;
        }
        if let Err(error) = self.bus.call_sync(
            Some(&self.owner),
            path,
            interface,
            "Close",
            None,
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            1_000,
            gio::Cancellable::NONE,
        ) {
            // Completed requests and sessions closed by the service have
            // already been removed.
            if !matches!(remote_code(&error), Some("UnknownMethod" | "UnknownObject")) {
                eprintln!("waypin: portal {interface}.Close: {error}");
            }
        }
    }

    fn request(
        &self,
        context: &glib::MainContext,
        closed: &Cell<bool>,
        method: &str,
        timeout: Option<Duration>,
        build_args: impl FnOnce(&str) -> Variant,
    ) -> Result<Dict, ListenError> {
        let token = new_token();
        let path = Rc::new(RefCell::new(self.path("request", &token)));
        let response: Rc<RefCell<Option<Option<Response>>>> = Rc::default();
        let _subscription = Subscription(
            &self.bus,
            Some(self.bus.signal_subscribe(
                Some(&self.owner),
                Some(REQUEST),
                Some("Response"),
                None,
                None,
                gio::DBusSignalFlags::NONE,
                {
                    let response = response.clone();
                    let path = path.clone();
                    move |_, _, signal_path, _, _, params| {
                        if signal_path == path.borrow().as_str() {
                            *response.borrow_mut() = Some(params.get());
                        }
                    }
                },
            )),
        );
        let result = self.call(
            PORTAL_PATH,
            GLOBAL_SHORTCUTS,
            method,
            Some(&build_args(&token)),
        );
        let handle = match result {
            Ok(reply) => reply
                .get::<(ObjectPath,)>()
                .ok_or_else(|| ListenError::Failed(format!("{method}: invalid request handle"))),
            Err(error) => Err(call_error(method, &error)),
        };
        let handle = match handle {
            Ok((handle,)) => handle,
            Err(error) => {
                self.close(path.borrow().as_str(), REQUEST);
                return Err(error);
            }
        };
        // Modern portals use the token-derived path. Older implementations
        // can return another path. Callbacks queued during call_sync only run
        // once this context is iterated, after we have the returned path.
        *path.borrow_mut() = handle.as_str().to_owned();
        let timer = timeout.map(|timeout| {
            let timer = glib::timeout_source_new(timeout, None, glib::Priority::DEFAULT, || {
                glib::ControlFlow::Break
            });
            timer.attach(Some(context));
            timer
        });
        let expired = || timer.as_ref().is_some_and(|timer| timer.is_destroyed());
        while !self.interrupted(closed) && !expired() && response.borrow().is_none() {
            context.iteration(true);
        }
        let expired = expired();
        if let Some(timer) = timer {
            timer.destroy();
        }

        if self.interrupted(closed) || expired {
            self.close(handle.as_str(), REQUEST);
            return if self.interrupted(closed) {
                self.interruption(closed)
            } else {
                // Only noninteractive requests have a deadline; they may retry.
                Err(ListenError::Transient(format!(
                    "portal {method}: no response before timeout"
                )))
            };
        }
        match response.take().flatten() {
            Some((0, results)) => Ok(results),
            Some((1, _)) => Err(ListenError::Cancelled),
            Some((code, _)) => Err(ListenError::Failed(format!(
                "portal {method}: failed (code {code})"
            ))),
            None => Err(ListenError::Failed(format!(
                "portal {method}: invalid Response signal"
            ))),
        }
    }

    fn path(&self, kind: &str, token: &str) -> String {
        format!("{PORTAL_PATH}/{kind}/{}/{token}", self.sender)
    }

    fn interrupted(&self, closed: &Cell<bool>) -> bool {
        self.stop.is_cancelled() || self.lost.is_cancelled() || self.bus.is_closed() || closed.get()
    }

    fn interruption<T>(&self, closed: &Cell<bool>) -> Result<T, ListenError> {
        if self.stop.is_cancelled() {
            Err(ListenError::Cancelled)
        } else if closed.get() {
            Err(ListenError::Transient(
                "the portal closed the shortcut session".into(),
            ))
        } else {
            Err(ListenError::Transient(
                "the portal service or D-Bus connection disappeared".into(),
            ))
        }
    }

    fn run(
        mut self,
        context: &glib::MainContext,
        listener: &Listener<'_>,
        trigger: &str,
        create_timeout: Duration,
        bind_timeout: Option<Duration>,
    ) -> Result<(), ListenError> {
        let owner = Rc::new(RefCell::new(String::new()));
        let _owner_subscription = Subscription(
            &self.bus,
            Some(self.bus.signal_subscribe(
                Some(DBUS),
                Some(DBUS),
                Some("NameOwnerChanged"),
                Some(DBUS_PATH),
                Some(PORTAL),
                gio::DBusSignalFlags::NONE,
                {
                    let owner = owner.clone();
                    let lost = self.lost.clone();
                    move |_, _, _, _, _, params| {
                        if let Some((_, previous, _)) = params.get::<(String, String, String)>() {
                            if !previous.is_empty() && previous == *owner.borrow() {
                                lost.cancel();
                            }
                        }
                    }
                },
            )),
        );
        self.owner = self
            .bus
            .call_sync(
                Some(DBUS),
                DBUS_PATH,
                DBUS,
                "GetNameOwner",
                Some(&(PORTAL,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
                Some(&self.stop),
            )
            .map_err(|e| call_error("GetNameOwner", &e))?
            .get::<(String,)>()
            .ok_or_else(|| ListenError::Failed("portal returned an invalid bus owner".into()))?
            .0;
        owner.replace(self.owner.clone());
        let _lost = wake_on_cancel(&self.lost, context);

        // Portal app identification depends on the installed desktop entry.
        // Some portals identify an XDG-autostarted process by its systemd unit.
        if let Err(e) = self.call(
            PORTAL_PATH,
            REGISTRY,
            "Register",
            Some(&(waypin_lib::APP_ID, Dict::new()).to_variant()),
        ) {
            eprintln!("waypin: portal Registry.Register: {e}");
        }

        let session_token = new_token();
        let session_path = Rc::new(RefCell::new(self.path("session", &session_token)));
        let closed = Rc::new(Cell::new(false));
        let _closed_subscription = Subscription(
            &self.bus,
            Some(self.bus.signal_subscribe(
                Some(&self.owner),
                Some(SESSION),
                Some("Closed"),
                None,
                None,
                gio::DBusSignalFlags::NONE,
                {
                    let closed = closed.clone();
                    let path = session_path.clone();
                    move |_, _, signal_path, _, _, _| {
                        if signal_path == path.borrow().as_str() {
                            closed.set(true);
                        }
                    }
                },
            )),
        );
        let result = (|| {
            let results = self.request(
                context,
                &closed,
                "CreateSession",
                Some(create_timeout),
                |token| {
                    (dict([
                        ("handle_token", token.to_variant()),
                        ("session_handle_token", session_token.to_variant()),
                    ]),)
                        .to_variant()
                },
            )?;
            // The portal spec documents a historical string type for this
            // result; accept an object path too, validating either value.
            let session = results
                .get("session_handle")
                .and_then(Variant::str)
                .and_then(|value| ObjectPath::try_from(value).ok())
                .ok_or_else(|| {
                    ListenError::Failed("CreateSession: no valid session_handle".into())
                })?;
            *session_path.borrow_mut() = session.as_str().to_owned();
            let on_pressed = listener.on_pressed.clone();
            let armed = Rc::new(Cell::new(false));
            let _activated = Subscription(
                &self.bus,
                Some(self.bus.signal_subscribe(
                    Some(&self.owner),
                    Some(GLOBAL_SHORTCUTS),
                    Some("Activated"),
                    Some(PORTAL_PATH),
                    None,
                    gio::DBusSignalFlags::NONE,
                    {
                        let session = session.clone();
                        let armed = armed.clone();
                        move |_, _, _, _, _, params| {
                            if let Some((path, id, _, _)) =
                                params.get::<(ObjectPath, String, u64, Dict)>()
                            {
                                if armed.get() && path == session && id == SHORTCUT_ID {
                                    on_pressed();
                                }
                            }
                        }
                    },
                )),
            );
            let shortcuts = vec![(
                SHORTCUT_ID,
                dict([
                    ("description", "Show clipboard preview".to_variant()),
                    ("preferred_trigger", trigger.to_variant()),
                ]),
            )];
            // Bind on every new session to activate existing KDE bindings.
            self.request(context, &closed, "BindShortcuts", bind_timeout, |token| {
                (
                    &session,
                    shortcuts,
                    "",
                    dict([("handle_token", token.to_variant())]),
                )
                    .to_variant()
            })?;
            armed.set(true);
            listener.active();
            eprintln!("waypin: listening for the portal global shortcut (suggested {trigger})");
            while !self.interrupted(&closed) {
                context.iteration(true);
            }
            self.interruption(&closed)
        })();
        if !closed.get() {
            self.close(session_path.borrow().as_str(), SESSION);
        }
        result
    }
}

fn call_error(method: &str, error: &glib::Error) -> ListenError {
    let message = format!("portal {method}: {error}");
    if matches!(
        remote_code(error),
        Some("Disconnected" | "NameHasNoOwner" | "NoReply" | "Timeout" | "ServiceUnknown")
    ) || error.matches(gio::IOErrorEnum::TimedOut)
        || error.matches(gio::IOErrorEnum::Closed)
        || error.matches(gio::IOErrorEnum::BrokenPipe)
    {
        ListenError::Transient(message)
    } else {
        ListenError::Failed(message)
    }
}

// gio 0.18 does not expose GDBusError. GLib prefixes remote errors with
// the untranslated D-Bus error name.
/// Classifies a failed GlobalShortcuts version probe. A session without a
/// portal, or whose portal lacks GlobalShortcuts, has no portal shortcut and
/// the daemon exits 0. A portal that is installed but cannot be started right
/// now (being restarted, masked, crashing during activation) is transient, so
/// the daemon retries and, once retries run out, exits for systemd to restart.
fn probe_error(error: &glib::Error) -> ListenError {
    let unavailable =
        || ListenError::Unavailable(format!("no portal GlobalShortcuts backend ({error})"));
    match remote_code(error) {
        Some("NameHasNoOwner" | "NoReply" | "Timeout" | "Disconnected") => {
            ListenError::Transient(format!("the portal could not be started ({error})"))
        }
        Some(code) if code.starts_with("Spawn.") => {
            ListenError::Transient(format!("the portal could not be started ({error})"))
        }
        Some(_) => unavailable(),
        None if error.matches(gio::IOErrorEnum::TimedOut) => call_error("version", error),
        None => unavailable(),
    }
}

fn remote_code(error: &glib::Error) -> Option<&str> {
    error
        .message()
        .strip_prefix("GDBus.Error:org.freedesktop.DBus.Error.")?
        .split_once(':')
        .map(|(name, _)| name)
}

fn dict<const N: usize>(entries: [(&str, Variant); N]) -> Dict {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn new_token() -> String {
    format!("waypin_{}", glib::uuid_string_random().replace('-', "_"))
}

#[cfg(test)]
mod tests;

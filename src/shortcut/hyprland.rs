//! Hyprland's own global-shortcut protocol.
//!
//! Registers `waypin:toggle` via `hyprland_global_shortcuts_manager_v1`. Used
//! before the portal on Hyprland because it needs no xdg-desktop-portal-hyprland
//! (which Hyprland doesn't depend on). The user binds it in `hyprland.lua` with
//! `hl.dsp.global("waypin:toggle")`; the protocol can't choose a key itself.
//!
//! Its independent Wayland connection is watched without polling.

use std::os::fd::{AsFd, AsRawFd};

use super::{socket_source, wake_on_cancel, ListenError, Listener, OnPressed};
use gtk::gio::prelude::*;
use gtk::glib;
use wayland_client::{
    globals::{registry_queue_init, GlobalListContents},
    protocol::wl_registry,
    Connection, Dispatch, QueueHandle,
};

pub mod protocol {
    #[allow(unused_imports)]
    use wayland_client;
    #[allow(unused_imports)]
    use wayland_client::protocol::*;

    pub mod __interfaces {
        #[allow(unused_imports)]
        use wayland_backend;
        #[allow(unused_imports)]
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("./protocols/hyprland-global-shortcuts-v1.xml");
    }
    #[allow(unused_imports)]
    use self::__interfaces::*;
    #[allow(unused_imports)]
    use wayland_backend;
    wayland_scanner::generate_client_code!("./protocols/hyprland-global-shortcuts-v1.xml");
}

use protocol::hyprland_global_shortcut_v1::HyprlandGlobalShortcutV1;
use protocol::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1;

const APP_ID: &str = "waypin";
const SHORTCUT_ID: &str = "toggle";
const SHORTCUT_DESCRIPTION: &str = "Show clipboard preview";
const SHORTCUT_TRIGGER_DESCRIPTION: &str =
    "Bind in hyprland.lua: hl.bind(\"<keys>\", hl.dsp.global(\"waypin:toggle\"))";

struct ListenerState {
    on_pressed: OnPressed,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ListenerState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<HyprlandGlobalShortcutsManagerV1, ()> for ListenerState {
    fn event(
        _: &mut Self,
        _: &HyprlandGlobalShortcutsManagerV1,
        _: protocol::hyprland_global_shortcuts_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<HyprlandGlobalShortcutV1, ()> for ListenerState {
    fn event(
        state: &mut Self,
        _: &HyprlandGlobalShortcutV1,
        event: protocol::hyprland_global_shortcut_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(
            event,
            protocol::hyprland_global_shortcut_v1::Event::Pressed { .. }
        ) {
            (state.on_pressed)();
        }
    }
}

/// Block, calling `on_pressed` on every press. `Unavailable` when there is no
/// Wayland display or the compositor isn't Hyprland.
pub fn listen(listener: &Listener<'_>) -> Result<(), ListenError> {
    let conn = Connection::connect_to_env()
        .map_err(|e| ListenError::Unavailable(format!("no Wayland display ({e})")))?;

    let (globals, mut queue) = registry_queue_init::<ListenerState>(&conn)
        .map_err(|e| ListenError::Unavailable(format!("Wayland registry: {e}")))?;
    let qh = queue.handle();

    let manager: HyprlandGlobalShortcutsManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .map_err(|_| ListenError::Unavailable("not Hyprland".into()))?;

    let _shortcut: HyprlandGlobalShortcutV1 = manager.register_shortcut(
        SHORTCUT_ID.to_string(),
        APP_ID.to_string(),
        SHORTCUT_DESCRIPTION.to_string(),
        SHORTCUT_TRIGGER_DESCRIPTION.to_string(),
        &qh,
        (),
    );
    eprintln!("waypin: listening for the Hyprland global shortcut waypin:toggle");

    listener.active();
    let mut state = ListenerState {
        on_pressed: listener.on_pressed.clone(),
    };
    let context = glib::MainContext::new();
    let _cancel = wake_on_cancel(listener.stop, &context);
    let source = socket_source(conn.as_fd().as_raw_fd());
    source.attach(Some(&context));
    let result = (|| {
        while !listener.stop.is_cancelled() {
            queue
                .dispatch_pending(&mut state)
                .map_err(|e| ListenError::Transient(format!("Wayland dispatch: {e}")))?;
            queue
                .flush()
                .map_err(|e| ListenError::Transient(format!("Wayland flush: {e}")))?;
            if let Some(guard) = queue.prepare_read() {
                context.iteration(true);
                if listener.stop.is_cancelled() {
                    break;
                }
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_backend::client::WaylandError::Io(e))
                        if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(ListenError::Transient(format!("Wayland read: {e}"))),
                }
            }
        }
        Ok(())
    })();
    source.destroy();
    result
}

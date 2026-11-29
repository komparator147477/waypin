//! Global shortcut for `--background`, with one backend per kind of session:
//!
//! - Wayland: Hyprland's own protocol, then xdg-desktop-portal GlobalShortcuts
//!   (KDE Plasma, GNOME, …).
//! - X11: a key grab on the root window (any window manager), then the portal.
//!
//! Compositors with neither (sway, river, labwc, …) have no way for a client to
//! own a global key; there the user binds the `waypin` command instead.

mod hyprland;
mod portal;
mod x11;

use std::sync::Arc;

use waypin_lib::Trigger;

/// Called on the listener thread for every shortcut press.
pub type OnPressed = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug)]
pub enum ListenError {
    /// This backend doesn't exist in this session; try the next one.
    Unavailable(String),
    /// The backend exists but stopped working.
    Failed(String),
}

/// Block in the first backend this session supports. Returns `Unavailable`
/// with every backend's reason when none does.
pub fn listen(on_pressed: OnPressed, trigger: &Trigger) -> Result<(), ListenError> {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let x11_session = set("DISPLAY") && !set("WAYLAND_DISPLAY");

    type Backend<'a> = (
        &'static str,
        Box<dyn Fn(OnPressed) -> Result<(), ListenError> + 'a>,
    );
    let portal_trigger = trigger.to_portal_string();
    let hyprland: Backend = ("Hyprland", Box::new(hyprland::listen));
    let portal: Backend = ("portal", Box::new(|cb| portal::listen(cb, &portal_trigger)));
    let x11: Backend = ("X11", Box::new(|cb| x11::listen(cb, trigger)));
    let backends = if x11_session {
        [x11, portal]
    } else {
        [hyprland, portal]
    };

    let mut reasons = Vec::new();
    for (name, backend) in backends {
        match backend(on_pressed.clone()) {
            Err(ListenError::Unavailable(reason)) => reasons.push(format!("{name}: {reason}")),
            other => return other,
        }
    }
    Err(ListenError::Unavailable(reasons.join("; ")))
}

//! Global shortcut on X11 with a passive key grab on the root window. Works
//! under any X11 window manager; the key comes from the config's trigger.

use std::os::fd::AsRawFd;

use gtk::gio::prelude::*;
use gtk::glib;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{ConnectionExt, GrabMode, ModMask};
use x11rb::protocol::Event;

use super::{socket_source, wake_on_cancel, ListenError, Listener};
use waypin_lib::Trigger;

pub fn listen(listener: &Listener<'_>, trigger: &Trigger) -> Result<(), ListenError> {
    let keysym = trigger.keysym().ok_or_else(|| {
        ListenError::Unavailable(format!(
            "key {:?} is not supported for X11 grabs",
            trigger.key
        ))
    })?;
    let (conn, screen) = x11rb::connect(None)
        .map_err(|e| ListenError::Unavailable(format!("no X11 display ({e})")))?;
    let failed = |e: &dyn std::fmt::Display| ListenError::Transient(format!("X11: {e}"));
    let root = conn.setup().roots[screen].root;

    let min = conn.setup().min_keycode;
    let max = conn.setup().max_keycode;
    let mapping = conn
        .get_keyboard_mapping(min, max - min + 1)
        .map_err(|e| failed(&e))?
        .reply()
        .map_err(|e| failed(&e))?;
    let per_keycode = usize::from(mapping.keysyms_per_keycode).max(1);
    // Letters may be listed by their uppercase keysym only.
    let upper = char::from_u32(keysym)
        .filter(char::is_ascii_lowercase)
        .map(|c| c.to_ascii_uppercase() as u32);
    let keycode = mapping
        .keysyms
        .chunks(per_keycode)
        .position(|syms| syms.contains(&keysym) || upper.is_some_and(|u| syms.contains(&u)))
        .map(|i| min + i as u8)
        .ok_or_else(|| {
            ListenError::Unavailable(format!(
                "no key on this keyboard produces {:?}",
                trigger.key
            ))
        })?;

    let m = trigger.modifiers;
    let mut modifiers = ModMask::from(0u16);
    for (on, mask) in [
        (m.shift, ModMask::SHIFT),
        (m.ctrl, ModMask::CONTROL),
        (m.alt, ModMask::M1),
        (m.logo, ModMask::M4),
    ] {
        if on {
            modifiers |= mask;
        }
    }
    // Also grab with Caps Lock and Num Lock on, or the shortcut silently stops
    // working whenever one of them is active.
    for extra in [
        ModMask::from(0u16),
        ModMask::LOCK,
        ModMask::M2,
        ModMask::LOCK | ModMask::M2,
    ] {
        let grab = conn
            .grab_key(
                true,
                root,
                modifiers | extra,
                keycode,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .map_err(|e| failed(&e))?;
        if let Err(e) = grab.check() {
            return Err(match e {
                ReplyError::X11Error(_) => ListenError::Failed(format!(
                    "{} is already taken by another program; set another \
                     [shortcut] trigger in ~/.config/waypin/config",
                    trigger.to_portal_string()
                )),
                other => failed(&other),
            });
        }
    }
    conn.flush().map_err(|e| failed(&e))?;
    eprintln!(
        "waypin: listening for the X11 global shortcut {}",
        trigger.to_portal_string()
    );

    // Holding the key auto-repeats as release+press pairs with one timestamp;
    // only a press that doesn't follow its release at the same time counts.
    listener.active();
    let context = glib::MainContext::new();
    let _cancel = wake_on_cancel(listener.stop, &context);
    let events = socket_source(conn.stream().as_raw_fd());
    events.attach(Some(&context));
    let result = (|| {
        let mut last_release = None;
        while !listener.stop.is_cancelled() {
            match conn.poll_for_event().map_err(|e| failed(&e))? {
                None => {
                    context.iteration(true);
                }
                Some(Event::KeyPress(press)) if press.detail == keycode => {
                    if last_release != Some(press.time) {
                        (listener.on_pressed)();
                    }
                }
                Some(Event::KeyRelease(release)) if release.detail == keycode => {
                    last_release = Some(release.time);
                }
                _ => {}
            }
        }
        Ok(())
    })();
    events.destroy();
    result
}

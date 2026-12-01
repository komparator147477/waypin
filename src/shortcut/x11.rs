//! Passive root-window key grabs using the X server's current modifier map.

use std::os::fd::AsRawFd;

use gtk::gio::prelude::*;
use gtk::glib;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xkb::{
    self, BoolCtrl, EventType, MapPart, PerClientFlag, SelectEventsAux, ID,
};
use x11rb::protocol::xproto::{ConnectionExt, GrabMode, Mapping, ModMask};
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::RustConnection;

use super::{socket_source, wake_on_cancel, ListenError, Listener};
use waypin_lib::Trigger;

/// Auto-repeat presses arrive well within this gap (X11 defaults: 660 ms
/// delay, 25 Hz); a later press of a still-"held" key is a new press.
const REPEAT_GAP_MS: u32 = 2_000;

pub fn listen(listener: &Listener<'_>, trigger: &Trigger) -> Result<(), ListenError> {
    let keysym = trigger.keysym().ok_or_else(|| {
        ListenError::Unavailable(format!("X11: unsupported key {:?}", trigger.key))
    })?;
    let (conn, screen) = x11rb::connect(None)
        .map_err(|e| ListenError::Unavailable(format!("no X11 display ({e})")))?;
    let root = conn.setup().roots[screen].root;
    let detectable = detectable_repeat(&conn).unwrap_or(false);
    let mut grabs = Grabs::default();
    let initial = grab_plan(&conn, trigger, keysym)?;
    update_grabs(&conn, root, trigger, &grabs, &initial)?;
    grabs = initial;
    listener.active();

    let context = glib::MainContext::new();
    let _cancel = wake_on_cancel(listener.stop, &context);
    let events = socket_source(conn.stream().as_raw_fd());
    events.attach(Some(&context));
    // The held trigger key and the time of its latest press. Another client
    // (a screen locker, a menu) can take the keyboard and receive the
    // release; a press long after the previous one is then a new press.
    let mut held: Option<(u8, u32)> = None;
    let mut last_release = None;
    let result = (|| {
        while !listener.stop.is_cancelled() {
            match conn.poll_for_event().map_err(disconnected)? {
                None => {
                    context.iteration(true);
                }
                Some(event) if mapping_changed(&event) => {
                    // A keymap without the trigger (e.g. a single non-Latin
                    // layout) pauses the grabs; a later map can restore them.
                    let next = match grab_plan(&conn, trigger, keysym) {
                        Err(ListenError::Unavailable(reason)) => {
                            if grabs != Grabs::default() {
                                eprintln!(
                                    "waypin: {reason}; X11 shortcut paused until the keymap \
                                     provides it again"
                                );
                            }
                            Grabs::default()
                        }
                        result => result?,
                    };
                    if next != grabs {
                        update_grabs(&conn, root, trigger, &grabs, &next)?;
                        grabs = next;
                        held = None;
                        last_release = None;
                    }
                }
                Some(Event::KeyPress(event)) if grabs.keys.contains(&event.detail) => {
                    let repeated = held.is_some_and(|(key, time)| {
                        key == event.detail && event.time.wrapping_sub(time) < REPEAT_GAP_MS
                    }) || (!detectable
                        && last_release.take() == Some((event.detail, event.time)));
                    if !repeated {
                        (listener.on_pressed)();
                    }
                    held = Some((event.detail, event.time));
                }
                Some(Event::KeyRelease(event))
                    if held.is_some_and(|(key, _)| key == event.detail) =>
                {
                    held = None;
                    last_release = Some((event.detail, event.time));
                }
                _ => {}
            }
        }
        Ok(())
    })();
    events.destroy();
    result
}

fn disconnected(error: impl std::fmt::Display) -> ListenError {
    ListenError::Transient(format!("X11: {error}"))
}

fn mapping_changed(event: &Event) -> bool {
    match event {
        Event::MappingNotify(event) => {
            matches!(event.request, Mapping::KEYBOARD | Mapping::MODIFIER)
        }
        Event::XkbMapNotify(_) | Event::XkbNewKeyboardNotify(_) => true,
        _ => false,
    }
}

fn detectable_repeat(conn: &RustConnection) -> Option<bool> {
    if !xkb::use_extension(conn, 1, 0).ok()?.reply().ok()?.supported {
        return None;
    }
    let device = u16::from(ID::USE_CORE_KBD);
    let events = EventType::MAP_NOTIFY | EventType::NEW_KEYBOARD_NOTIFY;
    let map = MapPart::KEY_SYMS | MapPart::MODIFIER_MAP;
    xkb::select_events(
        conn,
        device,
        EventType::from(0u16),
        events,
        map,
        map,
        &SelectEventsAux::default(),
    )
    .ok()?
    .check()
    .ok()?;
    let flag = PerClientFlag::DETECTABLE_AUTO_REPEAT;
    let unset = BoolCtrl::from(0u32);
    let reply = xkb::per_client_flags(
        conn,
        u16::from(ID::USE_CORE_KBD),
        flag,
        flag,
        unset,
        unset,
        unset,
    )
    .ok()?
    .reply()
    .ok()?;
    Some(u32::from(reply.value & flag) != 0)
}

#[derive(Default, PartialEq, Eq)]
struct Grabs {
    keys: Vec<u8>,
    masks: Vec<ModMask>,
}

impl Grabs {
    fn bindings(&self) -> impl Iterator<Item = (u8, ModMask)> + '_ {
        self.keys
            .iter()
            .flat_map(|&key| self.masks.iter().map(move |&mask| (key, mask)))
    }

    fn contains(&self, key: u8, mask: ModMask) -> bool {
        self.keys.contains(&key) && self.masks.contains(&mask)
    }
}

fn grab_plan(conn: &RustConnection, trigger: &Trigger, keysym: u32) -> Result<Grabs, ListenError> {
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let keyboard = conn
        .get_keyboard_mapping(min, max - min + 1)
        .map_err(disconnected)?
        .reply()
        .map_err(disconnected)?;
    let modifiers = conn
        .get_modifier_mapping()
        .map_err(disconnected)?
        .reply()
        .map_err(disconnected)?;
    let stride = usize::from(keyboard.keysyms_per_keycode).max(1);
    let keys: Vec<_> = keyboard.keysyms.chunks(stride).collect();
    let upper = char::from_u32(keysym)
        .filter(char::is_ascii_lowercase)
        .map(|c| u32::from(c.to_ascii_uppercase()));
    let keycodes: Vec<u8> = keys
        .iter()
        .enumerate()
        .filter(|(_, syms)| {
            syms.contains(&keysym) || upper.is_some_and(|upper| syms.contains(&upper))
        })
        .map(|(index, _)| min + index as u8)
        .collect();
    if keycodes.is_empty() {
        return Err(ListenError::Unavailable(format!(
            "X11: no key produces {:?}",
            trigger.key
        )));
    }

    let mod_stride = usize::from(modifiers.keycodes_per_modifier()).max(1);
    let mod_groups: Vec<_> = modifiers
        .keycodes
        .chunks(mod_stride)
        .map(|codes| {
            codes
                .iter()
                .filter_map(|code| code.checked_sub(min))
                .filter_map(|code| keys.get(usize::from(code)))
                .flat_map(|syms| syms.iter().copied())
                .collect::<Vec<_>>()
        })
        .collect();
    Ok(Grabs {
        keys: keycodes,
        masks: grab_masks(trigger, &mod_groups)?,
    })
}

fn update_grabs(
    conn: &RustConnection,
    root: u32,
    trigger: &Trigger,
    previous: &Grabs,
    next: &Grabs,
) -> Result<(), ListenError> {
    // Leave unchanged bindings installed while processing map notifications.
    // A failed update drops the dedicated connection and all partial grabs.
    for (keycode, mask) in next
        .bindings()
        .filter(|&(key, mask)| !previous.contains(key, mask))
    {
        let grab = conn
            .grab_key(true, root, mask, keycode, GrabMode::ASYNC, GrabMode::ASYNC)
            .map_err(disconnected)?;
        if let Err(error) = grab.check() {
            return Err(match &error {
                ReplyError::X11Error(e) if e.error_kind == ErrorKind::Access => {
                    ListenError::Failed(format!(
                        "X11: {} is already taken; set another [shortcut] trigger",
                        trigger.to_portal_string()
                    ))
                }
                ReplyError::X11Error(_) => ListenError::Failed(format!("X11 key grab: {error}")),
                _ => disconnected(error),
            });
        }
    }
    for (keycode, mask) in previous
        .bindings()
        .filter(|&(key, mask)| !next.contains(key, mask))
    {
        conn.ungrab_key(keycode, root, mask)
            .map_err(disconnected)?
            .check()
            .map_err(disconnected)?;
    }
    if !next.keys.is_empty() {
        eprintln!(
            "waypin: listening for the X11 global shortcut {}",
            trigger.to_portal_string()
        );
    }
    Ok(())
}

fn grab_masks(trigger: &Trigger, groups: &[Vec<u32>]) -> Result<Vec<ModMask>, ListenError> {
    let mask_for = |keysyms: &[u32]| -> u16 {
        groups
            .iter()
            .enumerate()
            .filter(|(_, group)| keysyms.iter().any(|key| group.contains(key)))
            .fold(0, |mask, (index, _)| mask | (1 << index))
    };
    let m = trigger.modifiers;
    let mut required = Vec::new();
    for (enabled, name, keys) in [
        (m.shift, "Shift", [0xffe1, 0xffe2]),
        (m.ctrl, "Control", [0xffe3, 0xffe4]),
        (m.alt, "Alt", [0xffe9, 0xffea]),
        (m.logo, "Super", [0xffeb, 0xffec]),
    ] {
        if enabled {
            let mask = mask_for(&keys);
            if mask == 0 {
                return Err(ListenError::Unavailable(format!(
                    "X11: no modifier mapping for {name}"
                )));
            }
            required.push(mask);
        }
    }
    let locks = mask_for(&[0xffe5, 0xffe6, 0xff7f]); // Caps, Shift and Num Lock
    let allowed = required.iter().fold(locks, |mask, group| mask | group);
    Ok((0..=255u16)
        .filter(|mask| mask & !allowed == 0 && required.iter().all(|group| mask & group != 0))
        .map(ModMask::from)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonstandard_alt_super_and_lock_masks_are_discovered() {
        let groups = vec![
            vec![],
            vec![0xffe5],
            vec![],
            vec![0xffeb],
            vec![0xffe9],
            vec![],
            vec![0xff7f],
            vec![0xffea],
        ];
        let trigger = Trigger::parse("ALT+LOGO+F12").unwrap();
        let masks: Vec<u16> = grab_masks(&trigger, &groups)
            .unwrap()
            .into_iter()
            .map(u16::from)
            .collect();
        assert_eq!(masks.len(), 12);
        assert!(masks.contains(&(8 | 16)));
        assert!(masks.contains(&(8 | 128 | 64 | 2)));
        assert!(masks.contains(&(8 | 16 | 128 | 64 | 2)));
        assert!(!masks.contains(&(8 | 2)));
    }
}

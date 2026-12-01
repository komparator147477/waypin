//! Global shortcut supervision. Native backends are tried before the portal.

mod hyprland;
mod portal;
mod x11;

use std::cell::Cell;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::gio::{self, prelude::*};
use gtk::glib;
use waypin_lib::Trigger;

pub type OnPressed = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug)]
pub enum ListenError {
    Unavailable(String),
    Transient(String),
    Failed(String),
    Cancelled,
}

pub enum Ended {
    Unavailable(String),
    /// A permanent error: retrying cannot help.
    Failed(String),
    /// A failure a restart may fix, such as transient errors that outlasted
    /// every reconnection attempt.
    Retryable(String),
    Cancelled,
    Stopped,
}

pub struct Listener<'a> {
    pub on_pressed: OnPressed,
    pub stop: &'a gio::Cancellable,
    active: &'a Cell<Option<Instant>>,
}

impl Listener<'_> {
    fn active(&self) {
        self.active.set(Some(Instant::now()));
    }
}

fn connect(listener: &Listener<'_>, trigger: &Trigger) -> Result<(), ListenError> {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let native = if set("DISPLAY") && !set("WAYLAND_DISPLAY") {
        x11::listen(listener, trigger)
    } else {
        hyprland::listen(listener)
    };
    match native {
        Err(ListenError::Unavailable(native)) => {
            match portal::listen(listener, &trigger.to_portal_string()) {
                Err(ListenError::Unavailable(portal)) => Err(ListenError::Unavailable(format!(
                    "{native}; portal: {portal}"
                ))),
                result => result,
            }
        }
        result => result,
    }
}

/// `previews_open` keeps reconnecting past the retry limit: the daemon cannot
/// exit for a systemd restart while a preview is open.
pub fn supervise(
    on_pressed: OnPressed,
    trigger: &Trigger,
    stop: &gio::Cancellable,
    previews_open: &AtomicBool,
) -> Ended {
    supervise_with(
        stop,
        |active| {
            connect(
                &Listener {
                    on_pressed: on_pressed.clone(),
                    stop,
                    active,
                },
                trigger,
            )
        },
        |delay| delay_or_stop(stop, delay),
        || previews_open.load(Ordering::Relaxed),
    )
}

fn supervise_with(
    stop: &gio::Cancellable,
    mut connect: impl FnMut(&Cell<Option<Instant>>) -> Result<(), ListenError>,
    mut delay: impl FnMut(Duration),
    keep_retrying: impl Fn() -> bool,
) -> Ended {
    const MAX_RETRIES: u32 = 8;
    let mut ever_active = false;
    let mut attempt = 0;
    while !stop.is_cancelled() {
        let active = Cell::new(None);
        let result = connect(&active);
        ever_active |= active.get().is_some();
        if stop.is_cancelled() {
            return Ended::Stopped;
        }
        let reason = match result {
            Ok(()) => return Ended::Stopped,
            Err(ListenError::Cancelled) => return Ended::Cancelled,
            Err(ListenError::Failed(reason)) => return Ended::Failed(reason),
            Err(ListenError::Unavailable(reason)) if !ever_active && attempt == 0 => {
                return Ended::Unavailable(reason);
            }
            Err(ListenError::Unavailable(reason) | ListenError::Transient(reason)) => reason,
        };
        if active
            .get()
            .is_some_and(|started| started.elapsed() >= Duration::from_secs(60))
        {
            attempt = 0;
        }
        if attempt >= MAX_RETRIES {
            if !keep_retrying() {
                return Ended::Retryable(format!("{reason}; reconnection attempts exhausted"));
            }
            if attempt == MAX_RETRIES {
                eprintln!("waypin: keeping the shortcut connection alive while previews are open");
            }
        }
        let backoff = Duration::from_millis(250 << attempt.min(5));
        eprintln!("waypin: shortcut connection failed ({reason}); reconnecting in {backoff:?}");
        delay(backoff);
        attempt = attempt.saturating_add(1);
    }
    Ended::Stopped
}

// Keep iteration interruptible without polling. Posting an idle source also
// handles cancellation between checking the flag and entering iteration.
fn wake_on_cancel(cancel: &gio::Cancellable, context: &glib::MainContext) -> impl Drop {
    struct Disconnect<F: FnOnce()>(Option<F>);
    impl<F: FnOnce()> Drop for Disconnect<F> {
        fn drop(&mut self) {
            self.0.take().unwrap()();
        }
    }

    let context = context.clone();
    let id = cancel.connect_cancelled(move |_| {
        glib::idle_source_new(None, glib::Priority::HIGH, || glib::ControlFlow::Break)
            .attach(Some(&context));
    });
    let cancel = cancel.clone();
    Disconnect(Some(move || {
        if let Some(id) = id {
            cancel.disconnect_cancelled(id);
        }
    }))
}

fn delay_or_stop(stop: &gio::Cancellable, delay: Duration) {
    let context = glib::MainContext::new();
    let _cancel = wake_on_cancel(stop, &context);
    let timer = glib::timeout_source_new(delay, None, glib::Priority::DEFAULT, || {
        glib::ControlFlow::Break
    });
    timer.attach(Some(&context));
    while !stop.is_cancelled() && !timer.is_destroyed() {
        context.iteration(true);
    }
    timer.destroy();
}

fn socket_source(fd: RawFd) -> glib::Source {
    glib::unix_fd_source_new(
        fd,
        glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
        None,
        glib::Priority::DEFAULT,
        |_, _| glib::ControlFlow::Continue,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnects_after_disconnection_and_unavailability() {
        let stop = gio::Cancellable::new();
        let mut delays = Vec::new();
        let mut attempts = 0;
        let outcome = supervise_with(
            &stop,
            |active| {
                attempts += 1;
                match attempts {
                    1 => {
                        active.set(Some(Instant::now()));
                        Err(ListenError::Transient("disconnected".into()))
                    }
                    2 => Err(ListenError::Unavailable("starting".into())),
                    3 => {
                        stop.cancel();
                        Ok(())
                    }
                    _ => panic!("unexpected attempt"),
                }
            },
            |duration| delays.push(duration),
            || false,
        );
        assert!(matches!(outcome, Ended::Stopped));
        assert_eq!(
            delays,
            [Duration::from_millis(250), Duration::from_millis(500)]
        );
    }

    #[test]
    fn terminal_errors_do_not_retry() {
        let stop = gio::Cancellable::new();
        assert!(matches!(
            supervise_with(
                &stop,
                |_| Err(ListenError::Cancelled),
                |_| panic!("retried cancellation"),
                || false,
            ),
            Ended::Cancelled
        ));
        assert!(matches!(
            supervise_with(
                &stop,
                |_| Err(ListenError::Failed("configuration".into())),
                |_| panic!("retried invalid config"),
                || false,
            ),
            Ended::Failed(_)
        ));
        assert!(matches!(
            supervise_with(
                &stop,
                |_| Err(ListenError::Unavailable("no backend".into())),
                |_| panic!("retried unavailable startup"),
                || false,
            ),
            Ended::Unavailable(_)
        ));
    }

    #[test]
    fn retries_are_bounded() {
        let mut delays = Vec::new();
        let outcome = supervise_with(
            &gio::Cancellable::new(),
            |_| Err(ListenError::Transient("disconnected".into())),
            |d| delays.push(d),
            || false,
        );
        assert!(matches!(outcome, Ended::Retryable(_)));
        assert_eq!(delays.len(), 8);
        assert_eq!(delays[7], Duration::from_secs(8));
    }

    #[test]
    fn keeps_retrying_while_previews_are_open() {
        let mut delays = Vec::new();
        let checks = Cell::new(0);
        let outcome = supervise_with(
            &gio::Cancellable::new(),
            |_| Err(ListenError::Transient("disconnected".into())),
            |d| delays.push(d),
            || {
                checks.set(checks.get() + 1);
                checks.get() <= 4
            },
        );
        assert!(matches!(outcome, Ended::Retryable(_)));
        assert_eq!(delays.len(), 12);
        assert!(delays[7..].iter().all(|&d| d == Duration::from_secs(8)));
    }
}

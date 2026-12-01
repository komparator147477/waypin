//! Session daemon and its GLib event loop.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

use gtk::{gio, glib, prelude::*, Application};
use waypin_lib::Config;

use crate::{instance, preview, shortcut, worker::ClipboardWorker};

/// Exit status for errors a restart cannot fix, such as a shortcut taken by
/// another client. systemd skips restarts for it (RestartPreventExitStatus).
/// Other failures exit 1 and are restarted.
pub const EXIT_PERMANENT: u8 = 2;

pub fn run() -> u8 {
    let config = Config::load();
    if !config.shortcut_enabled {
        eprintln!("waypin: the global shortcut is disabled ([shortcut] enabled=false).");
        return 0;
    }
    let trigger = waypin_lib::Trigger::parse(&config.shortcut_trigger).unwrap_or_else(|e| {
        eprintln!(
            "waypin: [shortcut] trigger: {e}; using {}",
            waypin_lib::DEFAULT_TRIGGER
        );
        waypin_lib::Trigger::parse(waypin_lib::DEFAULT_TRIGGER).expect("valid default trigger")
    });
    let _lock = match instance::lock_current_session() {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => {
            eprintln!("waypin: the background daemon is already running.");
            return 0;
        }
        // Sessions started without pam_systemd/elogind may lack a private
        // XDG_RUNTIME_DIR. The shortcut still works; only duplicate
        // detection is lost, as with the earlier best-effort lock.
        Err(error) => {
            eprintln!(
                "waypin: could not acquire the session lock ({error}); \
                 continuing without duplicate-instance detection"
            );
            None
        }
    };

    #[allow(deprecated)]
    let (results, clipboard_results) = glib::MainContext::channel(glib::Priority::DEFAULT);
    let (worker, clipboard_thread) = match ClipboardWorker::start(Some(results)) {
        Ok(worker) => worker,
        Err(error) => {
            eprintln!("waypin: could not start clipboard worker: {error}");
            return 1;
        }
    };
    let shortcut_worker = worker.clone();
    #[allow(deprecated)]
    let (sender, receiver) = glib::MainContext::channel(glib::Priority::DEFAULT);
    let stop = gio::Cancellable::new();
    let listener_stop = stop.clone();
    let (finished, finished_rx) = mpsc::channel::<()>();
    let previews_open = Arc::new(AtomicBool::new(false));
    let listener_previews = previews_open.clone();
    let shortcut_thread = match std::thread::Builder::new()
        .name("waypin-shortcut".into())
        .spawn(move || {
            let on_pressed: shortcut::OnPressed = Arc::new(move || shortcut_worker.read());
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                shortcut::supervise(on_pressed, &trigger, &listener_stop, &listener_previews)
            }));
            let event = outcome.unwrap_or_else(|_| {
                shortcut::Ended::Retryable("shortcut listener panicked".into())
            });
            let _ = sender.send(event);
            drop(finished);
        }) {
        Ok(thread) => thread,
        Err(error) => {
            eprintln!("waypin: could not start shortcut listener: {error}");
            worker.stop(clipboard_thread);
            return 1;
        }
    };

    // GTK is initialized on the first press that finds something to show, so
    // the idle daemon stays small. Closing previews never ends the daemon.
    let app: Rc<RefCell<Option<Application>>> = Rc::default();
    let exit_code = Rc::new(Cell::new(0));
    let main_loop = glib::MainLoop::new(None, false);
    let listener_ended = Rc::new(Cell::new(false));
    let preview_app = app.clone();
    let preview_loop = main_loop.clone();
    let preview_ended = listener_ended.clone();
    let preview_worker = worker.clone();
    let image_bytes = Rc::default();
    let clipboard_source = clipboard_results.attach(None, move |content| {
        // A result has left the queue. Acknowledge it before presenting the
        // window, so a new press after it appears can queue the next read.
        preview_worker.read_finished();
        if let Some(content) = content {
            let mut app_ref = preview_app.borrow_mut();
            if app_ref.is_none() {
                if let Err(error) = preview::init_gtk(&config) {
                    eprintln!("waypin: {error}");
                    return glib::ControlFlow::Continue;
                }
                let application = Application::new(None, Default::default());
                if let Err(error) = application.register(gio::Cancellable::NONE) {
                    eprintln!("waypin: GTK application: {error}");
                    return glib::ControlFlow::Continue;
                }
                // The listener keeps reconnecting while previews are open,
                // because the daemon cannot exit for a restart until then.
                let open = previews_open.clone();
                application.connect_window_added(move |app, _| {
                    open.store(!app.windows().is_empty(), Ordering::Relaxed);
                });
                let open = previews_open.clone();
                let main_loop = preview_loop.clone();
                let ended = preview_ended.clone();
                application.connect_window_removed(move |app, _| {
                    open.store(!app.windows().is_empty(), Ordering::Relaxed);
                    if ended.get() && app.windows().is_empty() {
                        main_loop.quit();
                    }
                });
                *app_ref = Some(application);
            }
            let app = app_ref
                .as_ref()
                .expect("preview application was initialized");
            preview::show(app, &content, &config, &preview_worker, &image_bytes);
        }
        glib::ControlFlow::Continue
    });
    let shortcut_source = receiver.attach(None, {
        let main_loop = main_loop.clone();
        let exit_code = exit_code.clone();
        move |event| {
            match event {
                shortcut::Ended::Unavailable(reasons) => eprintln!(
                    "waypin: this session offers no global shortcut ({reasons}).\n\
                     Bind the command `waypin` to a key in your system settings instead."
                ),
                shortcut::Ended::Cancelled => {
                    eprintln!("waypin: shortcut registration was cancelled")
                }
                shortcut::Ended::Failed(error) => {
                    eprintln!("waypin: background shortcut listener failed: {error}");
                    exit_code.set(EXIT_PERMANENT);
                }
                shortcut::Ended::Retryable(error) => {
                    eprintln!("waypin: background shortcut listener failed: {error}");
                    exit_code.set(1);
                }
                shortcut::Ended::Stopped => {}
            }
            listener_ended.set(true);
            if app
                .borrow()
                .as_ref()
                .is_none_or(|app| app.windows().is_empty())
            {
                main_loop.quit();
            }
            glib::ControlFlow::Break
        }
    });

    // SIGINT and SIGTERM are delivered on the main context.
    let signals = [2, 15].map(|signal| {
        let main_loop = main_loop.clone();
        glib::unix_signal_add_local(signal, move || {
            main_loop.quit();
            glib::ControlFlow::Continue
        })
    });
    main_loop.run();
    stop.cancel();
    for signal in signals {
        signal.remove();
    }
    if let Some(source) = glib::MainContext::default().find_source_by_id(&shortcut_source) {
        source.destroy();
    }
    clipboard_source.remove();
    worker.stop(clipboard_thread);
    // Native display libraries can block in their initial connection
    // handshake. The normal event loops are cancellable.
    if matches!(
        finished_rx.recv_timeout(Duration::from_secs(2)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ) {
        eprintln!("waypin: shortcut listener did not finish before shutdown");
        exit_code.set(1);
    } else if shortcut_thread.join().is_err() {
        eprintln!("waypin: shortcut listener panicked");
        exit_code.set(1);
    }
    exit_code.get()
}

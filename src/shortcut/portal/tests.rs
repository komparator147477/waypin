use super::*;

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Cancel,
    Missing,
    SessionClosed,
    OwnerReplaced,
    BusClosed(u32),
}

struct TestBus(Child);

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connect(address: &str) -> gio::DBusConnection {
    gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap()
}

fn name(bus: &gio::DBusConnection, acquire: bool, expected: u32) {
    let (method, args) = if acquire {
        ("RequestName", (PORTAL, 0u32).to_variant())
    } else {
        ("ReleaseName", (PORTAL,).to_variant())
    };
    let reply = bus
        .call_sync(
            Some(DBUS),
            DBUS_PATH,
            DBUS,
            method,
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            gio::Cancellable::NONE,
        )
        .unwrap();
    assert_eq!(reply.get::<(u32,)>(), Some((expected,)));
}

fn close_interface(interface: &str) -> gio::DBusInterfaceInfo {
    let xml = format!(
        "<node><interface name=\"{interface}\"><method name=\"Close\"/></interface></node>"
    );
    gio::DBusNodeInfo::for_xml(&xml)
        .unwrap()
        .lookup_interface(interface)
        .unwrap()
}

fn register(bus: &gio::DBusConnection, scenario: Scenario, closed_requests: Arc<AtomicUsize>) {
    let xml = format!(
        r#"<node><interface name="{GLOBAL_SHORTCUTS}">
        <property name="version" type="u" access="read"/>
        <method name="CreateSession"><arg type="a{{sv}}" direction="in"/><arg type="o" direction="out"/></method>
        <method name="BindShortcuts">
            <arg type="o" direction="in"/><arg type="a(sa{{sv}})" direction="in"/>
            <arg type="s" direction="in"/><arg type="a{{sv}}" direction="in"/><arg type="o" direction="out"/>
        </method></interface></node>"#
    );
    let interface = gio::DBusNodeInfo::for_xml(&xml)
        .unwrap()
        .lookup_interface(GLOBAL_SHORTCUTS)
        .unwrap();
    bus.register_object(
        PORTAL_PATH,
        &interface,
        move |bus, sender, _, _, method, args, invocation| {
            let sender_path = sender.trim_start_matches(':').replace('.', "_");
            let mut results = Dict::new();
            let mut active_session = None;
            let options = if method == "CreateSession" {
                let (options,) = args.get::<(Dict,)>().unwrap();
                let token = options["session_handle_token"].str().unwrap();
                let path = format!("{PORTAL_PATH}/session/{sender_path}/{token}");
                results.insert("session_handle".into(), path.to_variant());
                bus.register_object(
                    &path,
                    &close_interface(SESSION),
                    |_, _, _, _, _, _, invocation| invocation.return_value(None),
                    |_, _, _, _, _| unreachable!(),
                    |_, _, _, _, _, _| false,
                )
                .unwrap();
                options
            } else {
                let (session, _, _, options) = args
                    .get::<(ObjectPath, Vec<(String, Dict)>, String, Dict)>()
                    .unwrap();
                active_session = Some(session);
                options
            };
            // Exercise early response delivery and an older portal's differing
            // returned request path.
            let token = options["handle_token"].str().unwrap();
            let path = format!("{PORTAL_PATH}/request/{sender_path}/legacy_{token}");
            let request = ObjectPath::try_from(path.as_str()).unwrap();
            if method == "BindShortcuts" && scenario == Scenario::Missing {
                let closed_requests = closed_requests.clone();
                bus.register_object(
                    &path,
                    &close_interface(REQUEST),
                    move |_, _, _, _, _, _, invocation| {
                        closed_requests.fetch_add(1, Ordering::Relaxed);
                        invocation.return_value(None);
                    },
                    |_, _, _, _, _| unreachable!(),
                    |_, _, _, _, _, _| false,
                )
                .unwrap();
            } else {
                let cancelled =
                    u32::from(method == "BindShortcuts" && scenario == Scenario::Cancel);
                bus.emit_signal(
                    Some(sender),
                    &path,
                    REQUEST,
                    "Response",
                    Some(&(cancelled, results).to_variant()),
                )
                .unwrap();
            }
            invocation.return_value(Some(&(request,).to_variant()));
            if let Some(session) = active_session {
                let sender = sender.to_owned();
                glib::timeout_source_new(
                    Duration::from_millis(40),
                    None,
                    glib::Priority::DEFAULT,
                    move || {
                        match scenario {
                            Scenario::SessionClosed => bus
                                .emit_signal(
                                    Some(&sender),
                                    session.as_str(),
                                    SESSION,
                                    "Closed",
                                    Some(&(Dict::new(),).to_variant()),
                                )
                                .unwrap(),
                            Scenario::OwnerReplaced => {
                                name(&bus, false, 1);
                            }
                            Scenario::BusClosed(pid) => {
                                Command::new("/bin/kill")
                                    .args(["-TERM", &pid.to_string()])
                                    .status()
                                    .unwrap();
                            }
                            _ => {}
                        }
                        glib::ControlFlow::Break
                    },
                )
                .attach(Some(&glib::MainContext::ref_thread_default()));
            }
        },
        |_, _, _, _, _| 1u32.to_variant(),
        |_, _, _, _, _, _| false,
    )
    .unwrap();
}

fn exercise(scenario: Scenario, cancel_pending: bool) -> (Result<(), ListenError>, usize) {
    let mut daemon = TestBus(
        Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon is required for portal tests"),
    );
    let scenario = match scenario {
        Scenario::BusClosed(_) => Scenario::BusClosed(daemon.0.id()),
        _ => scenario,
    };
    let mut address = String::new();
    BufReader::new(daemon.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim();
    let (ready_tx, ready_rx) = mpsc::sync_channel(0);
    let service_stop = gio::Cancellable::new();
    let requests = Arc::new(AtomicUsize::new(0));
    struct StopOnDrop(gio::Cancellable);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let result = std::thread::scope(|scope| {
        let _stop_on_drop = StopOnDrop(service_stop.clone());
        let service = scope.spawn(|| {
            let context = glib::MainContext::new();
            let _wake = wake_on_cancel(&service_stop, &context);
            context
                .with_thread_default(|| {
                    let bus = connect(address);
                    let replacement = if scenario == Scenario::OwnerReplaced {
                        let replacement = connect(address);
                        register(&replacement, Scenario::Cancel, requests.clone());
                        Some(replacement)
                    } else {
                        None
                    };
                    register(&bus, scenario, requests.clone());
                    name(&bus, true, 1);
                    if let Some(replacement) = &replacement {
                        name(replacement, true, 2);
                    }
                    ready_tx.send(()).unwrap();
                    while !service_stop.is_cancelled() {
                        context.iteration(true);
                    }
                })
                .unwrap();
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let context = glib::MainContext::new();
        let stop = gio::Cancellable::new();
        let _wake = wake_on_cancel(&stop, &context);
        let active = Cell::new(None);
        let listener = Listener {
            on_pressed: Arc::new(|| {}),
            stop: &stop,
            active: &active,
        };
        let cancel = stop.clone();
        let deadline = if cancel_pending {
            Duration::from_millis(120)
        } else {
            Duration::from_secs(4)
        };
        glib::timeout_source_new(deadline, None, glib::Priority::DEFAULT, move || {
            cancel.cancel();
            glib::ControlFlow::Break
        })
        .attach(Some(&context));
        let result = context.with_thread_default(|| {
            let client = Session::open(address, &stop).unwrap();
            let result = client.run(
                &context,
                &listener,
                "CTRL+Print",
                Duration::from_secs(1),
                None,
            );
            if scenario == Scenario::OwnerReplaced
                && matches!(result, Err(ListenError::Transient(_)))
            {
                let next = Session::open(address, &stop).unwrap().run(
                    &context,
                    &listener,
                    "CTRL+Print",
                    Duration::from_secs(1),
                    None,
                );
                assert!(matches!(next, Err(ListenError::Cancelled)), "{next:?}");
            }
            result
        });
        service_stop.cancel();
        service.join().unwrap();
        result.unwrap()
    });
    (result, requests.load(Ordering::Relaxed))
}

#[test]
fn early_response_and_user_cancellation() {
    let (result, _) = exercise(Scenario::Cancel, false);
    assert!(matches!(result, Err(ListenError::Cancelled)), "{result:?}");
}

#[test]
fn missing_interactive_response_waits_until_shutdown() {
    // The confirmation dialog may stay open indefinitely; only shutdown
    // (here after four seconds) ends the pending BindShortcuts request.
    let started = std::time::Instant::now();
    let (result, closed) = exercise(Scenario::Missing, false);
    assert!(matches!(result, Err(ListenError::Cancelled)), "{result:?}");
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(closed, 1);
}

#[test]
fn shutdown_cancels_pending_request() {
    let (result, closed) = exercise(Scenario::Missing, true);
    assert!(matches!(result, Err(ListenError::Cancelled)), "{result:?}");
    assert_eq!(closed, 1);
}

#[test]
fn portal_name_replacement_reconnects() {
    let (result, _) = exercise(Scenario::OwnerReplaced, false);
    assert!(
        matches!(result, Err(ListenError::Transient(ref reason)) if reason.contains("disappeared")),
        "{result:?}"
    );
}

#[test]
fn unexpected_session_closed_is_retryable() {
    let (result, _) = exercise(Scenario::SessionClosed, false);
    assert!(
        matches!(result, Err(ListenError::Transient(ref reason)) if reason.contains("closed the shortcut session")),
        "{result:?}"
    );
}

#[test]
fn connection_closure_is_retryable() {
    let (result, _) = exercise(Scenario::BusClosed(0), false);
    assert!(
        matches!(result, Err(ListenError::Transient(ref reason)) if reason.contains("disappeared")),
        "{result:?}"
    );
}

#[test]
fn a_portal_that_cannot_start_is_transient_but_a_missing_one_is_unavailable() {
    let dbus = |name: &str| {
        glib::Error::new(
            gio::IOErrorEnum::DbusError,
            &format!("GDBus.Error:org.freedesktop.DBus.Error.{name}: details"),
        )
    };
    for transient in ["NameHasNoOwner", "Spawn.ChildExited", "NoReply"] {
        assert!(
            matches!(probe_error(&dbus(transient)), ListenError::Transient(_)),
            "{transient}"
        );
    }
    for unavailable in ["ServiceUnknown", "UnknownInterface", "InvalidArgs"] {
        assert!(
            matches!(probe_error(&dbus(unavailable)), ListenError::Unavailable(_)),
            "{unavailable}"
        );
    }
    let timeout = glib::Error::new(gio::IOErrorEnum::TimedOut, "timed out");
    assert!(matches!(probe_error(&timeout), ListenError::Transient(_)));
}

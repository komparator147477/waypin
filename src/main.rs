use gtk::gdk::prelude::GdkPixbufExt;
use gtk::glib;
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow, Box, Button, Orientation, ScrolledWindow, TextView};
use std::{cell::Cell, rc::Rc};
use waypin_lib::image::{self, Image};
use waypin_lib::{
    clipboard, detect_clipboard_content_type, get_image_format_from_types, ClipboardBackend,
    ClipboardContentType, Config,
};

#[cfg(feature = "global-shortcuts")]
mod shortcut;

mod worker;
use worker::ClipboardWorker;

enum ClipboardContent {
    Text(String),
    Image(Image, glib::Bytes, &'static str),
}

/// Reads supported clipboard content without requiring GTK initialization.
fn read_clipboard() -> Option<ClipboardContent> {
    let backend = ClipboardBackend::detect();
    let list_types = backend.list_types_args();
    let types_raw = match clipboard::read_output(&list_types, clipboard::MAX_TYPES) {
        Ok(data) => data,
        Err(error) => {
            if !program_exists(list_types[0]) {
                eprintln!(
                    "waypin needs {} to read the clipboard, but {} is not installed.",
                    backend.tool(),
                    list_types[0]
                );
            }
            eprintln!("Could not retrieve clipboard types or clipboard is empty. {error}");
            return None;
        }
    };
    if types_raw.is_empty() {
        eprintln!("Could not retrieve clipboard types or clipboard is empty.");
        return None;
    }
    let types = String::from_utf8_lossy(&types_raw);
    match detect_clipboard_content_type(&types) {
        ClipboardContentType::File => {
            eprintln!("Clipboard contains a file list, ignoring.");
            None
        }
        ClipboardContentType::Unsupported => {
            eprintln!("Clipboard does not contain supported image or text types.");
            None
        }
        ClipboardContentType::Image => {
            let mime_type = get_image_format_from_types(&types)
                .expect("image clipboard content must have a supported MIME type");
            let image_data = read_payload(backend, Some(mime_type))?;
            match image::decode(&image_data, mime_type) {
                Ok(image) => Some(ClipboardContent::Image(
                    image,
                    glib::Bytes::from_owned(image_data),
                    mime_type,
                )),
                Err(error) => {
                    eprintln!("waypin: {error}");
                    None
                }
            }
        }
        ClipboardContentType::Text => {
            let text = read_payload(backend, None)?;
            if text.is_empty() {
                eprintln!("No text found in clipboard or {} failed.", list_types[0]);
                None
            } else {
                Some(ClipboardContent::Text(
                    String::from_utf8_lossy(&text).into_owned(),
                ))
            }
        }
    }
}

fn read_payload(backend: ClipboardBackend, mime: Option<&str>) -> Option<Vec<u8>> {
    let limit = if mime.is_some() {
        clipboard::MAX_PAYLOAD
    } else {
        clipboard::MAX_TEXT
    };
    match clipboard::read_output(&backend.read_args(mime), limit) {
        Ok(data) => Some(data),
        Err(error) => {
            eprintln!("waypin: could not read clipboard data: {error}");
            None
        }
    }
}

/// Whether `program` is found in `PATH`.
fn program_exists(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Opens a fresh preview window on `app`. Each call builds an independent
/// `ApplicationWindow`, so the daemon can show several previews at once.
fn show_clipboard_content(
    app: &Application,
    content: &ClipboardContent,
    config: &Config,
    worker: &ClipboardWorker,
    image_bytes: &Rc<Cell<usize>>,
) -> bool {
    const MAX_WINDOWS: usize = 8;
    const MAX_IMAGE_BYTES: usize = 128 * 1024 * 1024;
    if app.windows().len() >= MAX_WINDOWS {
        eprintln!("waypin: close a preview before opening another");
        return false;
    }
    match content {
        ClipboardContent::Text(text) => build_text_window(app, text, config, worker),
        ClipboardContent::Image(image, data, mime_type) => {
            let bytes = image.surface_bytes() + if config.copy_button { data.len() } else { 0 };
            if image_bytes.get() + bytes > MAX_IMAGE_BYTES {
                eprintln!("waypin: close an image preview to free memory");
                return false;
            }
            let Some(window) = build_image_window(app, image, data, mime_type, config, worker)
            else {
                return false;
            };
            image_bytes.set(image_bytes.get() + bytes);
            let image_bytes = image_bytes.clone();
            window.connect_destroy(move |_| image_bytes.set(image_bytes.get() - bytes));
        }
    }
    true
}

fn build_text_window(app: &Application, text: &str, config: &Config, worker: &ClipboardWorker) {
    let window = ApplicationWindow::new(app);
    window.set_title("Clipboard Text");
    window.set_default_size(400, 300);
    window.set_type_hint(gtk::gdk::WindowTypeHint::Dialog);
    prepare_window(&window, config.always_on_top);

    let vbox = Box::new(Orientation::Vertical, 10);
    vbox.set_margin_top(16);
    vbox.set_margin_bottom(16);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);

    let scrolled = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    scrolled.set_min_content_height(180);
    scrolled.set_min_content_width(350);
    let text_view = TextView::new();
    text_view.set_wrap_mode(gtk::WrapMode::Word);
    if let Some(buffer) = text_view.buffer() {
        buffer.set_text(text);
    }
    scrolled.add(&text_view);
    vbox.pack_start(&scrolled, true, true, 0);

    if config.copy_button {
        let copy_btn = Button::with_label("Copy to Clipboard");
        copy_btn.set_margin_top(10);
        copy_btn.set_halign(gtk::Align::End);
        let text_view_clone = text_view.clone();
        let worker = worker.clone();
        copy_btn.connect_clicked(move |_| {
            if let Some(buffer) = text_view_clone.buffer() {
                let start = buffer.start_iter();
                let end = buffer.end_iter();
                if let Some(text_to_copy) = buffer.text(&start, &end, false) {
                    if text_to_copy.len() <= clipboard::MAX_TEXT {
                        worker.copy(None, glib::Bytes::from_owned(text_to_copy));
                    } else {
                        eprintln!("waypin: edited text exceeds the clipboard size limit");
                    }
                }
            }
        });
        vbox.pack_start(&copy_btn, false, false, 0);
    }

    window.add(&vbox);
    window.show_all();
    window.present();
}

/// `$XDG_CONFIG_HOME/waypin/style.css`: optional user styling for preview
/// windows, e.g. a translucent background (see README).
fn user_style_path() -> Option<std::path::PathBuf> {
    waypin_lib::config_dir().map(|dir| dir.join("style.css"))
}

/// Load the user stylesheet once per process.
fn load_user_style(screen: &gtk::gdk::Screen) {
    thread_local! {
        static LOADED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if LOADED.with(|loaded| loaded.replace(true)) {
        return;
    }
    let Some(path) = user_style_path().filter(|p| p.exists()) else {
        return;
    };
    let provider = gtk::CssProvider::new();
    match provider.load_from_path(&path.to_string_lossy()) {
        Ok(()) => gtk::StyleContext::add_provider_for_screen(
            screen,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        ),
        Err(error) => eprintln!("waypin: {}: {error}", path.display()),
    }
}

/// Tag the window for user styling and give it an RGBA visual, so a
/// translucent background in style.css works. Without a user style the
/// theme's opaque background is drawn as usual. Esc closes the preview.
///
/// `on_top` asks the window manager to keep the preview above other windows
/// (EWMH `_NET_WM_STATE_ABOVE`); it only takes effect under X11/XWayland, see
/// `choose_gdk_backend`.
fn prepare_window(window: &ApplicationWindow, on_top: bool) {
    window.style_context().add_class("waypin-preview");
    window.set_keep_above(on_top);
    window.connect_key_press_event(|window, event| {
        if event.keyval() == gtk::gdk::keys::constants::Escape {
            window.close();
            return gtk::glib::Propagation::Stop;
        }
        gtk::glib::Propagation::Proceed
    });
    let Some(screen) = GtkWindowExt::screen(window) else {
        return;
    };
    if let Some(visual) = screen.rgba_visual() {
        window.set_visual(Some(&visual));
    }
    load_user_style(&screen);
}

/// Small images open enlarged to at least this long side.
const MIN_PREVIEW_LONG_SIDE: i32 = 400;

/// Largest default window size that fits on every monitor.
fn max_window_size() -> (i32, i32) {
    const FALLBACK: (i32, i32) = (1600, 1000);
    let Some(display) = gtk::gdk::Display::default() else {
        return FALLBACK;
    };
    let mut size: Option<(i32, i32)> = None;
    for i in 0..display.n_monitors() {
        if let Some(monitor) = display.monitor(i) {
            let area = monitor.workarea();
            let (w, h) = (area.width() * 85 / 100, area.height() * 85 / 100);
            size = Some(size.map_or((w, h), |(sw, sh)| (sw.min(w), sh.min(h))));
        }
    }
    size.filter(|&(w, h)| w > 0 && h > 0).unwrap_or(FALLBACK)
}

fn build_image_window(
    app: &Application,
    image: &Image,
    img_data: &glib::Bytes,
    mime_type: &'static str,
    config: &Config,
    worker: &ClipboardWorker,
) -> Option<ApplicationWindow> {
    let pixbuf = image.pixbuf();
    let (width, height) = (pixbuf.width(), pixbuf.height());
    let surface = pixbuf
        .create_surface(1, None::<&gtk::gdk::Window>)
        .filter(|s| s.status().is_ok());
    let Some(surface) = surface else {
        eprintln!("waypin: could not allocate image preview surface");
        return None;
    };
    let window = ApplicationWindow::new(app);
    window.set_title("Clipboard Image");
    window.set_resizable(true);
    window.set_type_hint(gtk::gdk::WindowTypeHint::Dialog);

    prepare_window(&window, config.always_on_top);

    // The image is drawn scaled to whatever size the window has. A drawing
    // area has no size of its own, so the window can grow and shrink freely
    // (a GtkImage holding the scaled picture kept the window at that size).
    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);

    let overlay = gtk::Overlay::new();
    overlay.add(&area);
    if config.copy_button {
        // The button floats over the image's corner instead of taking a strip
        // of its own, so the window can match the image exactly.
        let copy_btn = Button::with_label("Copy to Clipboard");
        copy_btn.set_halign(gtk::Align::End);
        copy_btn.set_valign(gtk::Align::End);
        copy_btn.set_margin_bottom(10);
        copy_btn.set_margin_end(10);
        let data = img_data.clone();
        let worker = worker.clone();
        copy_btn.connect_clicked(move |_| worker.copy(Some(mime_type), data.clone()));
        overlay.add_overlay(&copy_btn);
    }
    window.add(&overlay);

    // Fit the image on screen keeping its aspect ratio; small images are
    // enlarged to a readable size.
    let (max_w, max_h) = max_window_size();
    let (default_w, default_h) =
        waypin_lib::default_preview_size(width, height, max_w, max_h, MIN_PREVIEW_LONG_SIDE);
    window.set_default_size(default_w.max(100), default_h.max(100));
    window.set_size_request(100, 100);

    // Keep one native-size surface and let Cairo sample it at the current
    // device scale. Resizing and scale changes need no replacement buffers.
    area.connect_draw(move |area, cr| {
        let (w, h) = (area.allocated_width(), area.allocated_height());
        let (draw_w, draw_h) = waypin_lib::compute_scaled_dimensions(width, height, w, h, true);
        if draw_w > 0 && draw_h > 0 && cr.save().is_ok() {
            cr.translate(f64::from(w - draw_w) / 2.0, f64::from(h - draw_h) / 2.0);
            cr.scale(
                f64::from(draw_w) / f64::from(width),
                f64::from(draw_h) / f64::from(height),
            );
            if cr.set_source_surface(&surface, 0.0, 0.0).is_ok() {
                cr.source().set_filter(gtk::cairo::Filter::Bilinear);
                cr.source().set_extend(gtk::cairo::Extend::Pad);
                cr.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
                let _ = cr.fill();
            }
            let _ = cr.restore();
        }
        glib::Propagation::Proceed
    });

    window.show_all();
    // Don't start with the floating button focused: its focus ring would sit
    // on top of the image.
    window.set_focus(None::<&gtk::Widget>);
    window.present();
    Some(window)
}

/// Pick the GDK backend before `gtk::init()`. Normally GTK autodetects; with
/// `always-on-top` in a Wayland session it uses XWayland, because GTK3 can't
/// keep a native Wayland window on top (tested on KDE Plasma 6.8).
fn choose_gdk_backend(config: &Config) {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if waypin_lib::use_xwayland_for_on_top(
        config.always_on_top,
        set("WAYLAND_DISPLAY"),
        set("DISPLAY"),
        set("HYPRLAND_INSTANCE_SIGNATURE"),
    ) {
        gtk::gdk::set_allowed_backends("x11");
    }
}

fn init_gtk(config: &Config) {
    choose_gdk_backend(config);
    gtk::init().expect("Failed to initialize GTK");
    load_icon();
}

fn run_one_shot() -> i32 {
    let content = match std::thread::Builder::new()
        .name("waypin-clipboard".into())
        .spawn(read_clipboard)
    {
        Ok(thread) => thread.join().expect("clipboard reader panicked"),
        Err(error) => {
            eprintln!("waypin: could not start clipboard reader: {error}");
            return 1;
        }
    };
    let Some(content) = content else {
        return 1;
    };
    let (worker, thread) = match ClipboardWorker::start(None) {
        Ok(worker) => worker,
        Err(error) => {
            eprintln!("waypin: could not start clipboard worker: {error}");
            return 1;
        }
    };
    let config = Config::load();

    init_gtk(&config);
    let app = Application::new(None, Default::default());
    // `run` fires `activate` once and returns after the last window closes.
    let preview_worker = worker.clone();
    let content = std::cell::RefCell::new(Some(content));
    let image_bytes = Rc::default();
    let failed = Rc::new(Cell::new(false));
    let failed_activation = failed.clone();
    app.connect_activate(move |app| {
        if let Some(content) = content.borrow_mut().take() {
            failed_activation.set(!show_clipboard_content(
                app,
                &content,
                &config,
                &preview_worker,
                &image_bytes,
            ));
        }
    });
    app.run();
    worker.stop(thread);
    i32::from(failed.get())
}

fn load_icon() {
    const ICON: &[u8] = include_bytes!("icon.ico");
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    if loader.write(ICON).is_ok() && loader.close().is_ok() {
        if let Some(icon_pixbuf) = loader.pixbuf() {
            gtk::Window::set_default_icon(&icon_pixbuf);
        }
    }
}

/// One background daemon per user session. Returns `None` if another holds
/// the lock; the lock is released when the process exits.
#[cfg(feature = "global-shortcuts")]
fn single_instance_lock() -> Option<std::fs::File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join("waypin-background.lock");
    let file = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) => {
            eprintln!("waypin: {}: {e}", path.display());
            return None;
        }
    };
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(std::fs::TryLockError::WouldBlock) => None,
        Err(std::fs::TryLockError::Error(e)) => {
            eprintln!("waypin: {}: {e}", path.display());
            Some(file)
        }
    }
}

#[cfg(feature = "global-shortcuts")]
fn run_background() -> i32 {
    use std::cell::RefCell;
    use std::sync::Arc;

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
    let Some(_lock) = single_instance_lock() else {
        eprintln!("waypin: the background daemon is already running.");
        return 0;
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
    let stop = gtk::gio::Cancellable::new();
    let listener_stop = stop.clone();
    let shortcut_thread = match std::thread::Builder::new()
        .name("waypin-shortcut".into())
        .spawn(move || {
            let on_pressed: shortcut::OnPressed = Arc::new(move || shortcut_worker.read());
            let _ = sender.send(shortcut::supervise(on_pressed, &trigger, &listener_stop));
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
    let exit_code = Rc::new(std::cell::Cell::new(0));
    let main_loop = gtk::glib::MainLoop::new(None, false);
    let listener_ended = Rc::new(Cell::new(false));
    let preview_app = app.clone();
    let preview_loop = main_loop.clone();
    let preview_ended = listener_ended.clone();
    let preview_worker = worker.clone();
    let image_bytes = Rc::default();
    let clipboard_source = clipboard_results.attach(None, move |content| {
        if let Some(content) = content {
            let mut app_ref = preview_app.borrow_mut();
            let app = app_ref.get_or_insert_with(|| {
                init_gtk(&config);
                let app = Application::new(None, Default::default());
                if let Err(e) = app.register(None::<&gtk::gio::Cancellable>) {
                    eprintln!("waypin: GTK application: {e}");
                }
                let main_loop = preview_loop.clone();
                let ended = preview_ended.clone();
                app.connect_window_removed(move |app, _| {
                    if ended.get() && app.windows().is_empty() {
                        main_loop.quit();
                    }
                });
                app
            });
            show_clipboard_content(app, &content, &config, &preview_worker, &image_bytes);
        }
        preview_worker.read_finished();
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
    use gtk::gio::prelude::CancellableExt;
    stop.cancel();
    for signal in signals {
        signal.remove();
    }
    if let Some(source) = glib::MainContext::default().find_source_by_id(&shortcut_source) {
        source.destroy();
    }
    clipboard_source.remove();
    worker.stop(clipboard_thread);
    if shortcut_thread.join().is_err() {
        eprintln!("waypin: shortcut listener panicked");
        exit_code.set(1);
    }
    exit_code.get()
}

fn print_usage(prog: &str) {
    eprintln!(
        "Usage: {prog} [--background]\n\
         \n\
         Without arguments: show the clipboard in a window.\n\
         --background: stay running and show the clipboard on every press of\n\
         the shortcut (default Ctrl+Shift+Print).\n\
         Settings: ~/.config/waypin/config"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.len() == 2 && args[1] == "--background" {
        #[cfg(feature = "global-shortcuts")]
        {
            std::process::exit(run_background());
        }
        #[cfg(not(feature = "global-shortcuts"))]
        {
            eprintln!(
                "waypin was built without the `global-shortcuts` feature; \
                 --background is unavailable."
            );
            std::process::exit(2);
        }
    }

    if args.len() > 1 {
        print_usage(&args[0]);
        std::process::exit(1);
    }

    std::process::exit(run_one_shot());
}

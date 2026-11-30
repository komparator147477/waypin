//! GTK3 display setup and preview-window resource accounting.

#[cfg(feature = "top-wayland")]
mod appearance;
mod image;
#[cfg(feature = "top-wayland")]
mod layer;
mod text;

use std::{cell::Cell, rc::Rc};

use gtk::{prelude::*, Application, ApplicationWindow, Widget};
use waypin_lib::{clipboard::ClipboardContent, Config, DisplayBackend};

use crate::worker::ClipboardWorker;

/// Opens a fresh preview window on `app`. Each call builds an independent
/// `ApplicationWindow`, so the daemon can show several previews at once.
pub fn show(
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
        ClipboardContent::Text(text) => text::show(app, text, config, worker),
        ClipboardContent::Image(image, data, mime_type) => {
            let bytes = image.surface_bytes() + if config.copy_button { data.len() } else { 0 };
            if image_bytes.get() + bytes > MAX_IMAGE_BYTES {
                eprintln!("waypin: close an image preview to free memory");
                return false;
            }
            let Some(window) = image::show(app, image, data, mime_type, config, worker) else {
                return false;
            };
            image_bytes.set(image_bytes.get() + bytes);
            let image_bytes = image_bytes.clone();
            window.connect_destroy(move |_| image_bytes.set(image_bytes.get() - bytes));
        }
    }
    true
}

/// Show the same content in a regular preview or in the experimental layer.
fn show_window(
    app: &Application,
    content: &impl IsA<Widget>,
    title: &str,
    size: (i32, i32),
    config: &Config,
    focus_content: bool,
) -> ApplicationWindow {
    let window = ApplicationWindow::new(app);
    window.set_title(title);
    #[cfg(feature = "top-wayland")]
    if config.backend == DisplayBackend::TopWayland && gtk_layer_shell::is_supported() {
        prepare_window(&window, false);
        layer::show(&window, content, title, size);
        if !focus_content {
            window.set_focus(None::<&Widget>);
        }
        return window;
    }

    window.set_default_size(size.0, size.1);
    window.set_size_request(100, 100);
    window.set_type_hint(gtk::gdk::WindowTypeHint::Dialog);
    prepare_window(&window, config.always_on_top);
    window.add(content);
    window.show_all();
    if !focus_content {
        window.set_focus(None::<&Widget>);
    }
    window.present();
    window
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
/// `init_gtk`.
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

/// Set the preview backend before Gtk opens a display. Clipboard and
/// shortcut backends continue to follow the desktop session.
pub fn init_gtk(config: &Config) -> Result<(), String> {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if let Some(backends) = config.backend.gdk_backends(
        config.always_on_top,
        set("WAYLAND_DISPLAY"),
        set("DISPLAY"),
        set("HYPRLAND_INSTANCE_SIGNATURE"),
    ) {
        gtk::gdk::set_allowed_backends(backends);
    }
    gtk::init().map_err(|error| {
        format!(
            "could not open a display with [preview] backend={}: {error}",
            config.backend.as_str(),
        )
    })?;
    if config.backend == DisplayBackend::TopWayland {
        #[cfg(feature = "top-wayland")]
        if gtk_layer_shell::is_supported() {
            appearance::start();
        } else {
            eprintln!("waypin: this compositor lacks Wayland Layer Shell. Opening a regular Wayland preview.");
        }
        #[cfg(not(feature = "top-wayland"))]
        eprintln!(
            "waypin: this build lacks top-wayland support. Opening a regular Wayland preview."
        );
    }
    load_icon();
    Ok(())
}

fn load_icon() {
    const ICON: &[u8] = include_bytes!("../icon.ico");
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    if loader.write(ICON).is_ok() && loader.close().is_ok() {
        if let Some(icon_pixbuf) = loader.pixbuf() {
            gtk::Window::set_default_icon(&icon_pixbuf);
        }
    }
}

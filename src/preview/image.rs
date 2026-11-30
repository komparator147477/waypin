use gtk::gdk::prelude::GdkPixbufExt;
use gtk::{glib, prelude::*, Application, ApplicationWindow, Button};
use waypin_lib::{image::Image, Config};

use super::prepare_window;
use crate::worker::ClipboardWorker;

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

pub(super) fn show(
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

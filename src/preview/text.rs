use gtk::{
    glib, prelude::*, Application, ApplicationWindow, Box, Button, Orientation, ScrolledWindow,
    TextView,
};
use waypin_lib::{clipboard, Config};

use super::prepare_window;
use crate::worker::ClipboardWorker;

pub(super) fn show(app: &Application, text: &str, config: &Config, worker: &ClipboardWorker) {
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

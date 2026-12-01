//! An overlay surface with a window-sized input region.

use std::cell::Cell;
use std::rc::Rc;

use gtk::{cairo, gdk, glib, prelude::*, ApplicationWindow, Widget};
use gtk_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

pub(super) fn show(
    window: &ApplicationWindow,
    content: &impl IsA<Widget>,
    title: &str,
    size: (i32, i32),
) {
    window.set_decorated(false);
    window.init_layer_shell();
    window.set_namespace("waypin-preview");
    window.set_layer(Layer::Overlay);
    window.set_keyboard_mode(KeyboardMode::OnDemand);
    window.set_exclusive_zone(-1);
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        window.set_anchor(edge, true);
    }

    let canvas = gtk::Fixed::new();
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
    panel.style_context().add_class("waypin-layer-panel");
    content.set_size_request(size.0, size.1);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    header.style_context().add_class("waypin-layer-title");
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_margin_start(8);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    header.pack_start(&label, true, true, 0);

    let close = gtk::Button::from_icon_name(Some("window-close-symbolic"), gtk::IconSize::Menu);
    close.style_context().add_class("waypin-layer-close");
    close.set_size_request(28, 26);
    close.set_tooltip_text(Some("Close preview"));
    let close_window = window.downgrade();
    close.connect_clicked(move |_| {
        if let Some(window) = close_window.upgrade() {
            window.close();
        }
    });
    header.pack_end(&close, false, false, 0);
    panel.pack_start(&header, false, false, 0);
    panel.pack_start(content, true, true, 0);
    canvas.put(&panel, 0, 0);
    window.add(&canvas);
    make_canvas_transparent(window);

    // A stationary layer lets GTK report consistent pointer coordinates
    // throughout the drag. Only the visible panel receives pointer input.
    let mapped_panel = panel.clone();
    window.connect_map(move |window| update_input_region(window, &mapped_panel.allocation()));
    let layer_window = window.downgrade();
    panel.connect_size_allocate(move |_, rect| {
        if let Some(window) = layer_window.upgrade() {
            update_input_region(&window, rect);
        }
    });

    let moved = Rc::new(Cell::new(false));
    let centered = moved.clone();
    let first_panel = panel.downgrade();
    let previous_size = Cell::new((0, 0));
    canvas.connect_size_allocate(move |canvas, rect| {
        if previous_size.replace((rect.width(), rect.height())) == (rect.width(), rect.height()) {
            return;
        }
        let canvas = canvas.downgrade();
        let panel = first_panel.clone();
        let moved = centered.clone();
        glib::idle_add_local_once(move || {
            if let (Some(canvas), Some(panel)) = (canvas.upgrade(), panel.upgrade()) {
                let (max_x, max_y) = position_bounds(&canvas, &panel);
                let rect = panel.allocation();
                let (x, y) = if moved.get() {
                    (rect.x().clamp(0, max_x), rect.y().clamp(0, max_y))
                } else {
                    (max_x / 2, max_y / 2)
                };
                canvas.move_(&panel, x, y);
            }
        });
    });

    let gesture = gtk::GestureDrag::new(window);
    gesture.set_button(gdk::BUTTON_PRIMARY);
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    let drag_origin = Rc::new(Cell::new(None));
    let begin_origin = drag_origin.clone();
    let move_canvas = canvas.downgrade();
    let move_panel = panel.downgrade();
    gesture.connect_drag_begin(move |gesture, x, y| {
        begin_origin.set(None);
        let (Some(canvas), Some(panel)) = (move_canvas.upgrade(), move_panel.upgrade()) else {
            return;
        };
        if contains(&header, &canvas, x, y) && !contains(&close, &canvas, x, y) {
            let rect = panel.allocation();
            begin_origin.set(Some((rect.x(), rect.y())));
            gesture.set_state(gtk::EventSequenceState::Claimed);
        } else {
            gesture.set_state(gtk::EventSequenceState::Denied);
        }
    });

    let move_canvas = canvas.downgrade();
    let move_panel = panel.downgrade();
    gesture.connect_drag_update(move |_, dx, dy| {
        if let (Some(canvas), Some(panel), Some((x, y))) = (
            move_canvas.upgrade(),
            move_panel.upgrade(),
            drag_origin.get(),
        ) {
            moved.set(true);
            let (max_x, max_y) = position_bounds(&canvas, &panel);
            canvas.move_(
                &panel,
                (x + dx.round() as i32).clamp(0, max_x),
                (y + dy.round() as i32).clamp(0, max_y),
            );
        }
    });
    // GTK3 event controllers have to be retained by their caller.
    window.connect_destroy(move |_| gesture.reset());
    window.show_all();
}

fn update_input_region(window: &ApplicationWindow, rect: &gtk::Allocation) {
    if let Some(surface) = window.window() {
        let region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
            rect.x(),
            rect.y(),
            rect.width(),
            rect.height(),
        ));
        surface.input_shape_combine_region(&region, 0, 0);
    }
}

fn position_bounds(canvas: &gtk::Fixed, panel: &gtk::Box) -> (i32, i32) {
    (
        (canvas.allocated_width() - panel.allocated_width()).max(0),
        (canvas.allocated_height() - panel.allocated_height()).max(0),
    )
}

fn contains(widget: &impl IsA<Widget>, canvas: &gtk::Fixed, x: f64, y: f64) -> bool {
    widget
        .translate_coordinates(canvas, 0, 0)
        .is_some_and(|(left, top)| {
            (f64::from(left)..f64::from(left + widget.allocated_width())).contains(&x)
                && (f64::from(top)..f64::from(top + widget.allocated_height())).contains(&y)
        })
}

fn make_canvas_transparent(window: &ApplicationWindow) {
    let provider = gtk::CssProvider::new();
    window.style_context().add_class("waypin-layer");
    load_style(
        &provider,
        "
        window.waypin-layer {
            background-color: transparent;
            background-image: none;
            box-shadow: none;
        }
    ",
    );
    window
        .style_context()
        .add_provider(&provider, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
}

pub(super) fn set_colors(provider: &gtk::CssProvider, colors: Option<(&str, &str)>) {
    let (background, foreground) = colors.unwrap_or(("@theme_bg_color", "@theme_fg_color"));
    let css = format!(
        "@define-color waypin_bg {background}; @define-color waypin_fg {foreground}; {PANEL_STYLE}"
    );
    load_style(provider, &css);
}

fn load_style(provider: &gtk::CssProvider, css: &str) {
    if let Err(error) = provider.load_from_data(css.as_bytes()) {
        eprintln!("waypin: could not style the overlay: {error}");
    }
}

const PANEL_STYLE: &str = "
        .waypin-layer-panel {
            background-color: @waypin_bg;
            color: @waypin_fg;
            border: 1px solid shade(@waypin_bg, 0.75);
        }
        .waypin-layer-title {
            background-color: shade(@waypin_bg, 0.92);
            color: @waypin_fg;
            font-weight: 600;
            border-bottom: 1px solid shade(@waypin_bg, 0.8);
        }
        button.waypin-layer-close {
            min-width: 0;
            min-height: 0;
            padding: 0;
            border: 0;
            border-radius: 0;
            background: transparent;
            box-shadow: none;
            color: @waypin_fg;
        }
        button.waypin-layer-close:hover {
            background-color: alpha(@waypin_fg, 0.12);
        }
        button.waypin-layer-close:active {
            background-color: alpha(@waypin_fg, 0.2);
        }
        button.waypin-layer-close:focus {
            outline: 1px solid @waypin_fg;
            outline-offset: -3px;
        }
        .waypin-layer-panel textview,
        .waypin-layer-panel textview text {
            background-color: @waypin_bg;
            color: @waypin_fg;
        }
";

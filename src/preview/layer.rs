//! An overlay surface with a window-sized input region.

use std::cell::Cell;
use std::rc::Rc;

use gtk::{cairo, gdk, glib, prelude::*, ApplicationWindow, Widget};
use gtk_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

const MIN_VISIBLE_TITLE_WIDTH: i32 = 48;
const MIN_VISIBLE_TITLE_HEIGHT: i32 = 12;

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

    // GtkLayout keeps the canvas sized to the output when a child crosses its edge.
    let canvas = gtk::Layout::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    canvas.set_size(1, 1);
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
    let moved = Rc::new(Cell::new(false));
    let queue_reclamp = {
        let canvas = canvas.downgrade();
        let panel = panel.downgrade();
        let title = label.downgrade();
        let moved = moved.clone();
        let pending = Rc::new(Cell::new(false));
        move || {
            if pending.replace(true) {
                return;
            }
            let canvas = canvas.clone();
            let panel = panel.clone();
            let title = title.clone();
            let moved = moved.clone();
            let pending = pending.clone();
            // The title's coordinates relative to the panel settle after allocation.
            glib::idle_add_local_once(move || {
                pending.set(false);
                if let (Some(canvas), Some(panel), Some(title)) =
                    (canvas.upgrade(), panel.upgrade(), title.upgrade())
                {
                    let rect = panel.allocation();
                    let (x, y) = if moved.get() {
                        keep_title_visible(&canvas, &panel, &title, rect.x(), rect.y())
                    } else {
                        (
                            (canvas.allocated_width() - rect.width()).max(0) / 2,
                            (canvas.allocated_height() - rect.height()).max(0) / 2,
                        )
                    };
                    if (x, y) != (rect.x(), rect.y()) {
                        canvas.move_(&panel, x, y);
                    }
                }
            });
        }
    };
    let canvas_reclamp = queue_reclamp.clone();
    let previous_size = Cell::new((0, 0));
    canvas.connect_size_allocate(move |_, rect| {
        let size = (rect.width(), rect.height());
        if previous_size.replace(size) != size {
            canvas_reclamp();
        }
    });
    let title_reclamp = queue_reclamp.clone();
    label.connect_size_allocate(move |_, _| title_reclamp());

    let layer_window = window.downgrade();
    panel.connect_size_allocate(move |_, rect| {
        if let Some(window) = layer_window.upgrade() {
            update_input_region(&window, rect);
        }
        queue_reclamp();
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
            let (x, y) = keep_title_visible(
                &canvas,
                &panel,
                &label,
                x.saturating_add(dx.round() as i32),
                y.saturating_add(dy.round() as i32),
            );
            canvas.move_(&panel, x, y);
        }
    });
    // GTK3 event controllers have to be retained by their caller.
    window.connect_destroy(move |_| gesture.reset());
    window.show_all();
}

fn update_input_region(window: &ApplicationWindow, rect: &gtk::Allocation) {
    if let Some(surface) = window.window() {
        let left = rect.x().max(0);
        let top = rect.y().max(0);
        let right = (rect.x() + rect.width()).min(window.allocated_width());
        let bottom = (rect.y() + rect.height()).min(window.allocated_height());
        let region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
            left,
            top,
            (right - left).max(0),
            (bottom - top).max(0),
        ));
        surface.input_shape_combine_region(&region, 0, 0);
    }
}

fn keep_title_visible(
    canvas: &gtk::Layout,
    panel: &gtk::Box,
    title: &gtk::Label,
    x: i32,
    y: i32,
) -> (i32, i32) {
    // The title label excludes the close button and can always start a new drag.
    let (left, top) = title.translate_coordinates(panel, 0, 0).unwrap_or_default();
    (
        clamp_axis(
            x,
            canvas.allocated_width(),
            left,
            title.allocated_width(),
            MIN_VISIBLE_TITLE_WIDTH,
        ),
        clamp_axis(
            y,
            canvas.allocated_height(),
            top,
            title.allocated_height(),
            MIN_VISIBLE_TITLE_HEIGHT,
        ),
    )
}

fn clamp_axis(position: i32, canvas: i32, start: i32, size: i32, visible: i32) -> i32 {
    let visible = visible.min(canvas).min(size);
    position.clamp(visible - start - size, canvas - start - visible)
}

fn contains(widget: &impl IsA<Widget>, canvas: &gtk::Layout, x: f64, y: f64) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_drag_keeps_part_of_the_title_visible() {
        assert_eq!(clamp_axis(263, 960, 9, 386, MIN_VISIBLE_TITLE_WIDTH), 263);
        assert_eq!(clamp_axis(-400, 960, 9, 386, MIN_VISIBLE_TITLE_WIDTH), -347);
        assert_eq!(clamp_axis(959, 960, 9, 386, MIN_VISIBLE_TITLE_WIDTH), 903);
    }

    #[test]
    fn offscreen_drag_uses_the_available_title_and_canvas_space() {
        assert_eq!(clamp_axis(-30, 5, 1, 26, MIN_VISIBLE_TITLE_HEIGHT), -22);
        assert_eq!(clamp_axis(99, 100, 1, 8, MIN_VISIBLE_TITLE_HEIGHT), 91);
    }
}

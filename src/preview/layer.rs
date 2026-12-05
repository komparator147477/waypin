//! An overlay surface with a window-sized input region.

use std::cell::{Cell, RefCell};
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
    setup_layer(
        window.upcast_ref(),
        "waypin-preview",
        KeyboardMode::OnDemand,
    );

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

    // A stationary layer lets GTK report consistent pointer coordinates
    // throughout the drag. Only the visible panel receives pointer input.
    let mapped_panel = panel.clone();
    window.connect_map(move |window| update_input_region(window, &mapped_panel));
    let moved = Rc::new(Cell::new(false));
    let queue_reclamp = {
        let window = window.downgrade();
        let canvas = canvas.downgrade();
        let panel = panel.downgrade();
        let title = label.downgrade();
        let moved = moved.clone();
        let pending = Rc::new(Cell::new(false));
        move || {
            if pending.replace(true) {
                return;
            }
            let window = window.clone();
            let canvas = canvas.clone();
            let panel = panel.clone();
            let title = title.clone();
            let moved = moved.clone();
            let pending = pending.clone();
            // The title's coordinates relative to the panel settle after allocation.
            glib::idle_add_local_once(move || {
                pending.set(false);
                if let (Some(window), Some(canvas), Some(panel), Some(title)) = (
                    window.upgrade(),
                    canvas.upgrade(),
                    panel.upgrade(),
                    title.upgrade(),
                ) {
                    let rect = panel.allocation();
                    let (x, y) = if moved.get() {
                        // The canvas can still have the old allocation just after a remap.
                        let size = window
                            .monitor()
                            .map_or_else(|| canvas_size(&canvas), |monitor| monitor_size(&monitor));
                        keep_title_visible(size, &panel, &title, (rect.x(), rect.y()))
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
    panel.connect_size_allocate(move |panel, _| {
        if let Some(window) = layer_window.upgrade() {
            update_input_region(&window, panel);
        }
        queue_reclamp();
    });

    window.show_all();
    connect_drag(window, &canvas, &panel, &header, &label, &close, moved);
}

fn connect_drag(
    window: &ApplicationWindow,
    canvas: &gtk::Layout,
    panel: &gtk::Box,
    header: &gtk::Box,
    title: &gtk::Label,
    close: &gtk::Button,
    moved: Rc<Cell<bool>>,
) {
    let gesture = gtk::GestureDrag::new(window);
    gesture.set_button(gdk::BUTTON_PRIMARY);
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    let drag = Rc::new(RefCell::new(None));
    gesture.connect_drag_begin(glib::clone!(@weak window, @weak canvas, @weak panel,
        @weak header, @weak close, @strong drag => move |gesture, x, y| {
        if contains(&header, &canvas, x, y) && !contains(&close, &canvas, x, y) {
            let rect = panel.allocation();
            let monitor = window.window().and_then(|surface| {
                surface.display().monitor_at_window(&surface)
            });
            drag.replace(Some(Drag {
                monitor,
                pointer_start: (x, y),
                panel_start: (rect.x(), rect.y()),
                offset: (0.0, 0.0),
                preview: None,
            }));
            gesture.set_state(gtk::EventSequenceState::Claimed);
        } else {
            gesture.set_state(gtk::EventSequenceState::Denied);
        }
    }));

    gesture.connect_drag_update(glib::clone!(@weak window, @weak canvas, @weak panel,
        @weak title, @strong drag, @strong moved => move |_, dx, dy| {
        let mut drag = drag.borrow_mut();
        let Some(drag) = drag.as_mut() else { return };
        moved.set(true);
        drag.offset = (dx, dy);
        if let Some((target, position)) = drag.destination(dx, dy) {
            if let Some(preview) = drag.preview.as_ref() {
                let position = keep_title_visible(monitor_size(&target), &panel, &title, position);
                preview.move_to(&target, position);
            } else {
                panel.queue_draw();
            }
            return;
        }
        if drag.preview.take().is_some() {
            panel.set_opacity(1.0);
            update_input_region(&window, &panel);
        }
        let (x, y) =
            keep_title_visible(canvas_size(&canvas), &panel, &title, drag.position(dx, dy));
        canvas.move_(&panel, x, y);
    }));

    // GTK rejects widget snapshots with pending allocations. Wait for the
    // source's frame to finish layout and paint before capturing the panel.
    if let Some(clock) = window.frame_clock() {
        clock.connect_after_paint(glib::clone!(@weak window, @weak panel, @weak title,
            @strong drag => move |_| {
            let mut active_drag = drag.borrow_mut();
            let Some(drag) = active_drag.as_mut().filter(|drag| drag.preview.is_none()) else {
                return;
            };
            let (dx, dy) = drag.offset;
            let Some((target, position)) = drag.destination(dx, dy) else { return };
            let position = keep_title_visible(monitor_size(&target), &panel, &title, position);
            if let Some(preview) = DragPreview::new(&window, &panel, &target, position) {
                drag.preview = Some(preview);
                panel.set_opacity(0.0);
                update_input_region(&window, &panel);
            }
        }));
    }

    gesture.connect_cancel(
        glib::clone!(@weak window, @weak panel, @strong drag => move |_, _| {
            if drag.take().is_some_and(|drag| drag.preview.is_some()) {
                panel.set_opacity(1.0);
                update_input_region(&window, &panel);
            }
        }),
    );
    gesture.connect_drag_end(glib::clone!(@weak window, @weak canvas, @weak panel,
        @weak title, @strong drag => move |_, dx, dy| {
        let Some(drag) = drag.take() else { return };
        // Changing the monitor remaps the layer surface and would break the
        // compositor's implicit grab if we did it while the button was down.
        if let Some((target, position)) = drag.destination(dx, dy) {
            moved.set(true);
            let (x, y) = keep_title_visible(monitor_size(&target), &panel, &title, position);
            canvas.move_(&panel, x, y);
            window.set_monitor(&target);
        } else if dx != 0.0 || dy != 0.0 || drag.preview.is_some() {
            moved.set(true);
            let (x, y) =
                keep_title_visible(canvas_size(&canvas), &panel, &title, drag.position(dx, dy));
            canvas.move_(&panel, x, y);
        }
        if drag.preview.is_some() {
            panel.set_opacity(1.0);
            update_input_region(&window, &panel);
        }
    }));
    // GTK3 event controllers have to be retained by their caller.
    window.connect_destroy(move |_| {
        drag.take();
        gesture.reset();
    });
}

struct Drag {
    monitor: Option<gdk::Monitor>,
    pointer_start: (f64, f64),
    panel_start: (i32, i32),
    offset: (f64, f64),
    preview: Option<DragPreview>,
}

impl Drag {
    fn position(&self, dx: f64, dy: f64) -> (i32, i32) {
        (
            self.panel_start.0.saturating_add(dx.round() as i32),
            self.panel_start.1.saturating_add(dy.round() as i32),
        )
    }

    fn destination(&self, dx: f64, dy: f64) -> Option<(gdk::Monitor, (i32, i32))> {
        let source = self.monitor.as_ref()?;
        let origin = source.geometry();
        let pointer = (
            origin.x() + (self.pointer_start.0 + dx).floor() as i32,
            origin.y() + (self.pointer_start.1 + dy).floor() as i32,
        );
        if point_in_rect(pointer, &origin) {
            return None;
        }
        let target = source.display()?.monitor_at_point(pointer.0, pointer.1)?;
        let rect = target.geometry();
        let (x, y) = self.position(dx, dy);
        // GDK also returns a nearby monitor when the point is in a gap.
        point_in_rect(pointer, &rect).then_some((
            target,
            (x + origin.x() - rect.x(), y + origin.y() - rect.y()),
        ))
    }
}

fn point_in_rect((x, y): (i32, i32), rect: &gdk::Rectangle) -> bool {
    (rect.x()..rect.x() + rect.width()).contains(&x)
        && (rect.y()..rect.y() + rect.height()).contains(&y)
}

// Draw a non-interactive copy on the destination until the real window can
// move there. The recording can be replayed at the destination's output scale.
struct DragPreview {
    window: gtk::Window,
    area: gtk::DrawingArea,
    position: Rc<Cell<(i32, i32)>>,
}

impl DragPreview {
    fn new(
        source: &ApplicationWindow,
        panel: &gtk::Box,
        target: &gdk::Monitor,
        position: (i32, i32),
    ) -> Option<Self> {
        let bounds = cairo::Rectangle::new(
            0.0,
            0.0,
            f64::from(panel.allocated_width()),
            f64::from(panel.allocated_height()),
        );
        let recording =
            cairo::RecordingSurface::create(cairo::Content::ColorAlpha, Some(bounds)).ok()?;
        let context = cairo::Context::new(&recording).ok()?;
        panel.draw(&context);
        context.status().ok()?;
        let (_, _, width, height) = recording.ink_extents();
        if width <= 0.0 || height <= 0.0 {
            return None;
        }

        let screen = GtkWindowExt::screen(source)?;
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_screen(&screen);
        window.set_visual(screen.rgba_visual().as_ref());
        setup_layer(&window, "waypin-preview-drag", KeyboardMode::None);
        window.set_monitor(target);
        window.connect_map(|window| {
            if let Some(surface) = window.window() {
                surface.input_shape_combine_region(&cairo::Region::create(), 0, 0);
            }
        });
        let area = gtk::DrawingArea::new();
        window.add(&area);
        let position = Rc::new(Cell::new(position));
        area.connect_draw(glib::clone!(@strong position => move |_, cr| {
            let (x, y) = position.get();
            if cr.set_source_surface(&recording, f64::from(x), f64::from(y)).is_ok() {
                let _ = cr.paint();
            }
            glib::Propagation::Proceed
        }));
        window.show_all();
        Some(Self {
            window,
            area,
            position,
        })
    }

    fn move_to(&self, monitor: &gdk::Monitor, position: (i32, i32)) {
        self.position.set(position);
        if self.window.monitor().as_ref() != Some(monitor) {
            self.window.set_monitor(monitor);
        }
        self.area.queue_draw();
    }
}

impl Drop for DragPreview {
    fn drop(&mut self) {
        self.window.close();
    }
}

fn update_input_region(window: &ApplicationWindow, panel: &gtk::Box) {
    if let Some(surface) = window.window() {
        if panel.opacity() == 0.0 {
            surface.input_shape_combine_region(&cairo::Region::create(), 0, 0);
            return;
        }
        // Wayland clips this region to the surface. Keep the whole panel in it
        // so an output resize also exposes the input region of any revealed controls.
        let rect = panel.allocation();
        let region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
            rect.x(),
            rect.y(),
            rect.width(),
            rect.height(),
        ));
        surface.input_shape_combine_region(&region, 0, 0);
    }
}

fn canvas_size(canvas: &gtk::Layout) -> (i32, i32) {
    (canvas.allocated_width(), canvas.allocated_height())
}

fn monitor_size(monitor: &gdk::Monitor) -> (i32, i32) {
    let rect = monitor.geometry();
    (rect.width(), rect.height())
}

fn keep_title_visible(
    (width, height): (i32, i32),
    panel: &gtk::Box,
    title: &gtk::Label,
    (x, y): (i32, i32),
) -> (i32, i32) {
    // The title label excludes the close button and can always start a new drag.
    let (left, top) = title.translate_coordinates(panel, 0, 0).unwrap_or_default();
    (
        clamp_axis(
            x,
            width,
            left,
            title.allocated_width(),
            MIN_VISIBLE_TITLE_WIDTH,
        ),
        clamp_axis(
            y,
            height,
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

fn setup_layer(window: &gtk::Window, namespace: &str, keyboard_mode: KeyboardMode) {
    window.set_decorated(false);
    window.init_layer_shell();
    window.set_namespace(namespace);
    window.set_layer(Layer::Overlay);
    window.set_keyboard_mode(keyboard_mode);
    window.set_exclusive_zone(-1);
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        window.set_anchor(edge, true);
    }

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

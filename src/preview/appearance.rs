//! Follow the desktop color preference while the Wayland overlay is open.

use std::cell::{Cell, OnceCell};
use std::collections::HashMap;

use gtk::{gdk, gio, glib, prelude::*};

use super::layer;

const NAMESPACE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME: &str = "color-scheme";

thread_local! {
    static APPEARANCE: OnceCell<Appearance> = const { OnceCell::new() };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorScheme {
    Default,
    Dark,
    Light,
}

impl ColorScheme {
    fn from_portal(value: &glib::Variant) -> Option<Self> {
        match value.get::<u32>()? {
            0 => Some(Self::Default),
            1 => Some(Self::Dark),
            2 => Some(Self::Light),
            _ => None,
        }
    }
}

struct Appearance {
    gtk: gtk::Settings,
    css: gtk::CssProvider,
    fallback: Option<gio::Settings>,
    proxy: OnceCell<gio::DBusProxy>,
    portal_scheme: Cell<Option<ColorScheme>>,
    applied: Cell<Option<ColorScheme>>,
    revision: Cell<u64>,
}

impl Appearance {
    fn apply(&self) {
        let scheme = self.portal_scheme.get().unwrap_or_else(|| {
            match self
                .fallback
                .as_ref()
                .map(|settings| settings.string(COLOR_SCHEME))
                .as_deref()
            {
                Some("prefer-dark") => ColorScheme::Dark,
                Some("prefer-light") => ColorScheme::Light,
                _ => ColorScheme::Default,
            }
        });
        if self.applied.replace(Some(scheme)) == Some(scheme) {
            return;
        }
        let colors = match scheme {
            ColorScheme::Default => {
                self.gtk.reset_property("gtk-application-prefer-dark-theme");
                None
            }
            ColorScheme::Dark => {
                self.gtk.set_gtk_application_prefer_dark_theme(true);
                Some(("#252729", "#f5f5f5"))
            }
            ColorScheme::Light => {
                self.gtk.set_gtk_application_prefer_dark_theme(false);
                Some(("#f5f5f5", "#202124"))
            }
        };
        layer::set_colors(&self.css, colors);
    }

    fn change_revision(&self) -> u64 {
        let revision = self.revision.get().wrapping_add(1);
        self.revision.set(revision);
        revision
    }
}

pub(super) fn start() {
    let (Some(gtk), Some(screen)) = (gtk::Settings::default(), gdk::Screen::default()) else {
        return;
    };
    APPEARANCE.with(|slot| {
        slot.get_or_init(|| {
            let css = gtk::CssProvider::new();
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            let fallback = gio::SettingsSchemaSource::default()
                .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
                .filter(|schema| schema.has_key(COLOR_SCHEME))
                .map(|schema| {
                    gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None)
                });
            if let Some(settings) = &fallback {
                settings.connect_changed(Some(COLOR_SCHEME), |_, _| {
                    with_appearance(Appearance::apply)
                });
            }
            let state = Appearance {
                gtk,
                css,
                fallback,
                proxy: OnceCell::new(),
                portal_scheme: Cell::default(),
                applied: Cell::default(),
                revision: Cell::default(),
            };
            state.apply();
            watch_portal();
            state
        });
    });
}

fn with_appearance(update: impl FnOnce(&Appearance)) {
    APPEARANCE.with(|slot| {
        if let Some(state) = slot.get() {
            update(state);
        }
    });
}

fn watch_portal() {
    gio::DBusProxy::for_bus(
        gio::BusType::Session,
        gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES,
        None,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
        gio::Cancellable::NONE,
        |result| {
            let Ok(proxy) = result else { return };
            // A proxy emits these callbacks on the context where it was created.
            proxy.connect_g_signal(|_, _, name, parameters| {
                if name == "SettingChanged" {
                    let Some((namespace, key, value)) =
                        parameters.get::<(String, String, glib::Variant)>()
                    else {
                        return;
                    };
                    if namespace == NAMESPACE && key == COLOR_SCHEME {
                        with_appearance(|state| {
                            state.change_revision();
                            state.portal_scheme.set(ColorScheme::from_portal(&value));
                            state.apply();
                        });
                    }
                }
            });
            proxy.connect_g_name_owner_notify(|proxy| {
                with_appearance(|state| {
                    state.change_revision();
                    if proxy.g_name_owner().is_some() {
                        read_portal(proxy, state);
                    } else {
                        state.portal_scheme.set(None);
                        state.apply();
                    }
                })
            });
            with_appearance(|state| {
                read_portal(&proxy, state);
                let _ = state.proxy.set(proxy);
            });
        },
    );
}

fn read_portal(proxy: &gio::DBusProxy, state: &Appearance) {
    type Settings = HashMap<String, HashMap<String, glib::Variant>>;
    let revision = state.change_revision();
    proxy.call(
        "ReadAll",
        Some(&(vec![NAMESPACE],).to_variant()),
        gio::DBusCallFlags::NONE,
        1_500,
        gio::Cancellable::NONE,
        move |result| {
            with_appearance(|state| {
                // A newer SettingChanged signal or portal owner wins over a read
                // that was already in flight.
                if state.revision.get() == revision {
                    let scheme = result
                        .ok()
                        .and_then(|reply| reply.get::<(Settings,)>())
                        .and_then(|(groups,)| {
                            ColorScheme::from_portal(groups.get(NAMESPACE)?.get(COLOR_SCHEME)?)
                        });
                    state.portal_scheme.set(scheme);
                    state.apply();
                }
            })
        },
    );
}

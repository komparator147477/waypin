use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use gtk::glib;

use crate::DEFAULT_TRIGGER;

/// `$XDG_CONFIG_HOME/waypin`, falling back to `~/.config/waypin`.
pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .map(|config| config.join("waypin"))
}

/// Return the path to the user config, creating it with the defaults if missing.
pub fn ensure_config_file() -> Result<PathBuf, String> {
    let dir =
        config_dir().ok_or("could not find the config directory (set XDG_CONFIG_HOME or HOME)")?;
    let path = dir.join("config");
    create_default_config(&dir, &path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(path)
}

fn create_default_config(dir: &Path, path: &Path) -> io::Result<()> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            let config = Config::default();
            writeln!(
                file,
                "[preview]\n\
                 # Request that previews stay above other windows.\n\
                 always-on-top={}\n\
                 # Preview backend: auto, x11, wayland, or top-wayland.\n\
                 backend={}\n\
                 # Show the Copy to Clipboard button.\n\
                 copy-button={}\n\n\
                 [shortcut]\n\
                 # Set to false to disable the global shortcut.\n\
                 enabled={}\n\
                 # On KDE and GNOME, change the trigger in the system shortcut settings.\n\
                 trigger={}",
                config.always_on_top,
                config.backend.as_str(),
                config.copy_button,
                config.shortcut_enabled,
                config.shortcut_trigger,
            )?;

            // Publish the whole file without replacing a concurrent launch's config.
            match file.persist_noclobber(path) {
                Ok(_) => return Ok(()),
                Err(error) if error.error.kind() == ErrorKind::AlreadyExists => fs::metadata(path)?,
                Err(error) => return Err(error.error),
            }
        }
        Err(error) => return Err(error),
    };
    if metadata.is_file() {
        Ok(())
    } else {
        Err(io::Error::other("expected a regular config file"))
    }
}

/// Display system used for GTK preview windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DisplayBackend {
    #[default]
    Auto,
    Wayland,
    TopWayland,
    X11,
}

impl DisplayBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Wayland => "wayland",
            Self::TopWayland => "top-wayland",
            Self::X11 => "x11",
        }
    }

    pub fn gdk_backends(
        self,
        always_on_top: bool,
        wayland: bool,
        x11: bool,
        hyprland: bool,
    ) -> Option<&'static str> {
        match self {
            Self::Auto if use_xwayland_for_on_top(always_on_top, wayland, x11, hyprland) => {
                Some("x11,*")
            }
            Self::Auto => None,
            Self::Wayland | Self::TopWayland => Some("wayland"),
            Self::X11 => Some("x11"),
        }
    }
}

/// User settings from `$XDG_CONFIG_HOME/waypin/config` (INI syntax):
///
/// ```ini
/// [preview]
/// always-on-top=true
/// backend=auto
/// copy-button=true
///
/// [shortcut]
/// enabled=true
/// trigger=CTRL+SHIFT+Print
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Keep preview windows above other windows (default: true — it's a pin).
    pub always_on_top: bool,
    pub backend: DisplayBackend,
    /// Show the "Copy to Clipboard" button in previews.
    pub copy_button: bool,
    /// Whether `--background` registers a global shortcut at all.
    pub shortcut_enabled: bool,
    /// Shortcut suggested to the portal and grabbed on X11.
    pub shortcut_trigger: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            always_on_top: true,
            backend: DisplayBackend::Auto,
            copy_button: true,
            shortcut_enabled: true,
            shortcut_trigger: DEFAULT_TRIGGER.to_string(),
        }
    }
}

impl Config {
    /// Parse the config file text. Missing keys keep their defaults; invalid
    /// values are reported in the returned warnings and also keep the default.
    pub fn parse(text: &str) -> Result<(Self, Vec<String>), String> {
        let file = glib::KeyFile::new();
        file.load_from_data(text, glib::KeyFileFlags::NONE)
            .map_err(|e| e.to_string())?;
        let mut config = Self::default();
        let mut warnings = Vec::new();
        let mut check = |group: &str, key: &str, result: Result<(), glib::Error>| {
            if let Err(e) = result {
                let missing = e.matches(glib::KeyFileError::KeyNotFound)
                    || e.matches(glib::KeyFileError::GroupNotFound);
                if !missing {
                    warnings.push(format!("[{group}] {key}: {e}"));
                }
            }
        };
        check(
            "preview",
            "always-on-top",
            file.boolean("preview", "always-on-top")
                .map(|v| config.always_on_top = v),
        );
        check(
            "preview",
            "copy-button",
            file.boolean("preview", "copy-button")
                .map(|v| config.copy_button = v),
        );
        check(
            "shortcut",
            "enabled",
            file.boolean("shortcut", "enabled")
                .map(|v| config.shortcut_enabled = v),
        );
        check(
            "shortcut",
            "trigger",
            file.string("shortcut", "trigger").map(|v| {
                let v = v.trim();
                if !v.is_empty() {
                    config.shortcut_trigger = v.to_string();
                }
            }),
        );
        match file.string("preview", "backend") {
            Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
                "auto" => config.backend = DisplayBackend::Auto,
                "wayland" => config.backend = DisplayBackend::Wayland,
                "top-wayland" => config.backend = DisplayBackend::TopWayland,
                "x11" => config.backend = DisplayBackend::X11,
                _ => warnings.push(format!(
                    "[preview] backend: expected auto, x11, wayland, or top-wayland (got {value:?})"
                )),
            },
            Err(error) => check("preview", "backend", Err(error)),
        }
        Ok((config, warnings))
    }

    /// Load the user config, creating it with defaults if missing. Problems
    /// are printed to stderr and never fatal.
    pub fn load() -> Self {
        let path = match ensure_config_file() {
            Ok(path) => path,
            Err(error) => {
                eprintln!("waypin: {error}");
                return Self::default();
            }
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(e) => {
                eprintln!("waypin: {}: {e}", path.display());
                return Self::default();
            }
        };
        match Self::parse(&text) {
            Ok((config, warnings)) => {
                for warning in warnings {
                    eprintln!("waypin: {}: {warning}", path.display());
                }
                config
            }
            Err(e) => {
                eprintln!("waypin: {}: {e}", path.display());
                Self::default()
            }
        }
    }
}

/// Whether GTK should run on XWayland so that keep-above works. GTK3 can't
/// keep a native Wayland window on top, but KWin, Mutter and other X11 window
/// managers honour `_NET_WM_STATE_ABOVE` for XWayland windows. Hyprland is
/// left native: there a window rule pins the preview (see README).
pub fn use_xwayland_for_on_top(
    always_on_top: bool,
    wayland: bool,
    x11_display: bool,
    hyprland: bool,
) -> bool {
    always_on_top && wayland && x11_display && !hyprland
}

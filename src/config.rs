use std::fs;
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use gtk::glib;

use crate::DEFAULT_TRIGGER;

/// `$XDG_CONFIG_HOME/waypin`, falling back to `~/.config/waypin`. Relative
/// values are ignored, as the XDG Base Directory spec requires.
pub fn config_dir() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))
        .map(|config| config.join("waypin"))
}

/// Return the path to the user config, creating it with the defaults if missing.
pub fn ensure_config_file() -> Result<PathBuf, String> {
    let dir = config_dir().ok_or(
        "could not find the config directory (set XDG_CONFIG_HOME or HOME to an absolute path)",
    )?;
    let path = dir.join("config");
    create_default_config(&dir, &path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(path)
}

fn create_default_config(dir: &Path, path: &Path) -> io::Result<()> {
    match fs::metadata(path) {
        Ok(metadata) => return check_config_file(&metadata),
        // A dangling symlink, e.g. a dotfiles link whose target is not there
        // yet. Leave it alone: editing through it creates the target, even
        // when the directory holding the link is read-only.
        Err(error) if error.kind() == ErrorKind::NotFound && is_symlink(path) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::create_dir_all(dir)?;
    // 0644 minus the umask: readable like other config files, but never
    // writable by the group or others, whatever the umask.
    let mut file = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o644))
        .tempfile_in(dir)?;
    file.write_all(default_config_text().as_bytes())?;

    // Publish the whole file without replacing a concurrent launch's config.
    match file.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => match fs::metadata(path) {
            Ok(metadata) => check_config_file(&metadata),
            // A concurrent launch's dangling symlink.
            Err(error) if error.kind() == ErrorKind::NotFound && is_symlink(path) => Ok(()),
            Err(error) => Err(error),
        },
        Err(error) => Err(error.error),
    }
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

fn check_config_file(metadata: &fs::Metadata) -> io::Result<()> {
    if metadata.is_file() {
        Ok(())
    } else {
        Err(io::Error::other("expected a regular config file"))
    }
}

/// The generated config. Every setting is commented out, so a user who never
/// changes one keeps following the built-in default when a release changes it.
fn default_config_text() -> String {
    let config = Config::default();
    format!(
        "# Waypin settings. Remove the leading # from a line to change it.\n\n\
         [preview]\n\
         # Request that previews stay above other windows.\n\
         #always-on-top={}\n\
         # Preview backend: auto, x11, wayland, or top-wayland.\n\
         #backend={}\n\
         # Show the Copy to Clipboard button.\n\
         #copy-button={}\n\n\
         [shortcut]\n\
         # Set to false to disable the global shortcut.\n\
         #enabled={}\n\
         # On KDE and GNOME, change the trigger in the system shortcut settings.\n\
         #trigger={}\n",
        config.always_on_top,
        config.backend.as_str(),
        config.copy_button,
        config.shortcut_enabled,
        config.shortcut_trigger,
    )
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
    /// are printed to stderr and never fatal. A config that is missing and
    /// cannot be created (read-only directory, dangling symlink) silently
    /// means the defaults, as it did before the file was generated.
    pub fn load() -> Self {
        let Some(dir) = config_dir() else {
            return Self::default();
        };
        let path = dir.join("config");
        let _ = create_default_config(&dir, &path);
        // Never open anything but a regular file: reading a FIFO would block.
        match fs::metadata(&path) {
            Ok(metadata) => {
                if let Err(error) = check_config_file(&metadata) {
                    eprintln!("waypin: {}: {error}", path.display());
                    return Self::default();
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::default(),
            Err(e) => {
                eprintln!("waypin: {}: {e}", path.display());
                return Self::default();
            }
        }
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

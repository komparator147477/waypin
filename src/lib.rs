use std::path::PathBuf;

use gtk::glib;

pub mod clipboard;
pub mod image;

/// Desktop-entry / portal app id. The `.desktop` file must carry this name:
/// xdg-desktop-portal refuses GlobalShortcuts to an app it can't find one for.
pub const APP_ID: &str = "io.github.komparator147477.waypin";

/// Default global shortcut (XDG shortcut syntax).
pub const DEFAULT_TRIGGER: &str = "CTRL+SHIFT+Print";

/// `$XDG_CONFIG_HOME/waypin`, falling back to `~/.config/waypin`.
pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|config| config.join("waypin"))
}

/// Display system used for GTK preview windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DisplayBackend {
    #[default]
    Auto,
    Wayland,
    X11,
}

impl DisplayBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Wayland => "wayland",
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
            Self::Wayland => Some("wayland"),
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
                "x11" => config.backend = DisplayBackend::X11,
                _ => warnings.push(format!(
                    "[preview] backend: expected auto, wayland, or x11 (got {value:?})"
                )),
            },
            Err(error) => check("preview", "backend", Err(error)),
        }
        Ok((config, warnings))
    }

    /// Load the user config; a missing file means defaults. Problems are
    /// printed to stderr and never fatal.
    pub fn load() -> Self {
        let Some(path) = config_dir().map(|dir| dir.join("config")) else {
            return Self::default();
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

/// Modifier keys of a shortcut.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

/// A shortcut in XDG shortcut syntax, e.g. `LOGO+SHIFT+v` or `CTRL+ALT+Print`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub modifiers: Modifiers,
    /// XKB keysym name of the key, as written.
    pub key: String,
}

impl Trigger {
    /// Parse `MOD+MOD+key`. Modifiers are case-insensitive; SUPER and META are
    /// accepted as LOGO, CONTROL as CTRL.
    pub fn parse(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let (key, mods) = parts
            .split_last()
            .filter(|(key, _)| !key.is_empty())
            .ok_or_else(|| format!("shortcut {text:?} has no key"))?;
        let mut modifiers = Modifiers::default();
        for m in mods {
            match m.to_ascii_uppercase().as_str() {
                "CTRL" | "CONTROL" => modifiers.ctrl = true,
                "ALT" => modifiers.alt = true,
                "SHIFT" => modifiers.shift = true,
                "LOGO" | "SUPER" | "META" => modifiers.logo = true,
                other => return Err(format!("unknown modifier {other:?} in {text:?}")),
            }
        }
        Ok(Self {
            modifiers,
            key: key.to_string(),
        })
    }

    /// Canonical XDG shortcut string for the portal's `preferred_trigger`.
    pub fn to_portal_string(&self) -> String {
        let m = self.modifiers;
        let mut parts: Vec<&str> = Vec::new();
        if m.ctrl {
            parts.push("CTRL");
        }
        if m.alt {
            parts.push("ALT");
        }
        if m.shift {
            parts.push("SHIFT");
        }
        if m.logo {
            parts.push("LOGO");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// The key's X11 keysym, for the keys a shortcut realistically uses.
    pub fn keysym(&self) -> Option<u32> {
        keysym_from_name(&self.key)
    }
}

/// X11 keysym for an XKB key name: letters, digits, F1–F35 and common named keys.
pub fn keysym_from_name(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_lowercase() as u32);
        }
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=35).contains(&n) {
            return Some(0xffbe + n - 1);
        }
    }
    let keysym = match name.to_ascii_lowercase().as_str() {
        "print" => 0xff61,
        "space" => 0x20,
        "return" => 0xff0d,
        "escape" => 0xff1b,
        "tab" => 0xff09,
        "backspace" => 0xff08,
        "insert" => 0xff63,
        "delete" => 0xffff,
        "home" => 0xff50,
        "end" => 0xff57,
        "page_up" | "prior" => 0xff55,
        "page_down" | "next" => 0xff56,
        "pause" => 0xff13,
        "scroll_lock" => 0xff14,
        "grave" => 0x60,
        "minus" => 0x2d,
        "equal" => 0x3d,
        "comma" => 0x2c,
        "period" => 0x2e,
        "slash" => 0x2f,
        "backslash" => 0x5c,
        "semicolon" => 0x3b,
        "apostrophe" => 0x27,
        "bracketleft" => 0x5b,
        "bracketright" => 0x5d,
        _ => return None,
    };
    Some(keysym)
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

/// The command-line tool used to read and write the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardBackend {
    /// `wl-paste` / `wl-copy` from wl-clipboard.
    Wayland,
    /// `xclip` on the X11 CLIPBOARD selection.
    X11,
}

impl ClipboardBackend {
    /// Wayland when `WAYLAND_DISPLAY` is set, X11 when only `DISPLAY` is.
    pub fn detect() -> Self {
        Self::from_env(
            std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
            std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()),
        )
    }

    pub fn from_env(wayland: bool, x11: bool) -> Self {
        if x11 && !wayland {
            Self::X11
        } else {
            Self::Wayland
        }
    }

    /// The program this backend runs, for error messages.
    pub fn tool(self) -> &'static str {
        match self {
            Self::Wayland => "wl-clipboard (wl-paste/wl-copy)",
            Self::X11 => "xclip",
        }
    }

    /// Command that prints the clipboard's MIME types / X11 targets, one per line.
    pub fn list_types_args(self) -> Vec<&'static str> {
        match self {
            Self::Wayland => vec!["wl-paste", "--list-types"],
            Self::X11 => vec!["xclip", "-selection", "clipboard", "-t", "TARGETS", "-o"],
        }
    }

    /// Command that prints the clipboard content as `mime_type`, or as text.
    pub fn read_args(self, mime_type: Option<&str>) -> Vec<&str> {
        match (self, mime_type) {
            (Self::Wayland, Some(mime)) => vec!["wl-paste", "--no-newline", "--type", mime],
            (Self::Wayland, None) => vec!["wl-paste", "--no-newline"],
            (Self::X11, Some(mime)) => vec!["xclip", "-selection", "clipboard", "-t", mime, "-o"],
            (Self::X11, None) => vec!["xclip", "-selection", "clipboard", "-o"],
        }
    }

    /// Command that takes the new clipboard content on stdin.
    pub fn write_args(self, mime_type: Option<&str>) -> Vec<&str> {
        match (self, mime_type) {
            (Self::Wayland, Some(mime)) => vec!["wl-copy", "--type", mime],
            (Self::Wayland, None) => vec!["wl-copy"],
            (Self::X11, Some(mime)) => vec!["xclip", "-selection", "clipboard", "-t", mime, "-i"],
            (Self::X11, None) => vec!["xclip", "-selection", "clipboard", "-i"],
        }
    }
}

pub fn run_command(args: &[&str]) -> Option<Vec<u8>> {
    clipboard::read_output(args, clipboard::MAX_PAYLOAD).ok()
}

pub fn has_mime_type(types: &str, mime: &str) -> bool {
    types.lines().any(|line| line == mime)
}

pub fn detect_clipboard_content_type(types: &str) -> ClipboardContentType {
    let is_image = get_image_format_from_types(types).is_some();
    let is_text = get_text_format_from_types(types).is_some();
    let is_file = has_mime_type(types, "text/uri-list");

    if is_file {
        ClipboardContentType::File
    } else if is_image {
        ClipboardContentType::Image
    } else if is_text {
        ClipboardContentType::Text
    } else {
        ClipboardContentType::Unsupported
    }
}

#[derive(Debug, PartialEq, Clone)]
pub enum ClipboardContentType {
    Text,
    Image,
    File,
    Unsupported,
}

pub fn get_text_format_from_types(types: &str) -> Option<&'static str> {
    [
        "text/plain;charset=utf-8",
        "UTF8_STRING",
        "text/plain",
        "TEXT",
        "STRING",
    ]
    .into_iter()
    .find(|mime| has_mime_type(types, mime))
}

pub fn get_image_format_from_types(types: &str) -> Option<&'static str> {
    if has_mime_type(types, "image/png") {
        Some("image/png")
    } else if has_mime_type(types, "image/jpeg") {
        Some("image/jpeg")
    } else if has_mime_type(types, "image/gif") {
        Some("image/gif")
    } else {
        None
    }
}

pub fn copy_image_to_clipboard(mime_type: &str, data: &[u8]) -> Result<(), String> {
    if !mime_type.starts_with("image/") {
        return Err("Invalid image MIME type".to_string());
    }

    if data.is_empty() {
        return Err("Empty image data".to_string());
    }

    copy_to_clipboard(Some(mime_type), data)
}

pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    copy_to_clipboard(None, text.as_bytes())
}

fn copy_to_clipboard(mime_type: Option<&str>, data: &[u8]) -> Result<(), String> {
    clipboard::write_bytes(mime_type, &glib::Bytes::from(data)).map_err(|e| e.to_string())
}

/// Compute scaled dimensions for an image to fit within `max_w` x `max_h` while preserving
/// aspect ratio. Returns (width, height) in the same units as inputs. If inputs are invalid
/// (<= 0) returns (0, 0).
///
/// When `allow_upscale` is false the returned dimensions will not exceed the original image size.
pub fn compute_scaled_dimensions(
    orig_w: i32,
    orig_h: i32,
    max_w: i32,
    max_h: i32,
    allow_upscale: bool,
) -> (i32, i32) {
    if orig_w <= 0 || orig_h <= 0 || max_w <= 0 || max_h <= 0 {
        return (0, 0);
    }

    let scale_w = max_w as f64 / orig_w as f64;
    let scale_h = max_h as f64 / orig_h as f64;
    let mut scale = scale_w.min(scale_h);

    if !allow_upscale && scale > 1.0 {
        scale = 1.0;
    }

    let new_w = (orig_w as f64 * scale).round() as i32;
    let new_h = (orig_h as f64 * scale).round() as i32;

    // Ensure we never return negative or zero sizes for valid inputs
    (new_w.max(1), new_h.max(1))
}

/// Default size of an image preview window: the image fit inside
/// `max_w`×`max_h` keeping its aspect ratio. Small images are enlarged so
/// their longer side is at least `min_long` (still within the maximum), so a
/// tiny screenshot crop doesn't open as a postage stamp.
pub fn default_preview_size(
    orig_w: i32,
    orig_h: i32,
    max_w: i32,
    max_h: i32,
    min_long: i32,
) -> (i32, i32) {
    let fit = compute_scaled_dimensions(orig_w, orig_h, max_w, max_h, false);
    if fit.0.max(fit.1) >= min_long {
        return fit;
    }
    let target = compute_scaled_dimensions(orig_w, orig_h, min_long, min_long, true);
    compute_scaled_dimensions(target.0, target.1, max_w, max_h, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_explicit_backend_or_preserves_auto_preferences() {
        for (value, expected) in [
            ("auto", DisplayBackend::Auto),
            ("wayland", DisplayBackend::Wayland),
            ("x11", DisplayBackend::X11),
        ] {
            let (config, warnings) = Config::parse(&format!("[preview]\nbackend={value}")).unwrap();
            assert_eq!(config.backend, expected);
            assert!(warnings.is_empty());
        }
        let (config, warnings) = Config::parse("[preview]\nbackend=invalid").unwrap();
        assert_eq!(config.backend, DisplayBackend::Auto);
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            config.backend.gdk_backends(true, true, true, false),
            Some("x11,*")
        );
        assert_eq!(config.backend.gdk_backends(true, true, true, true), None);
        assert_eq!(config.backend.gdk_backends(false, true, true, false), None);
        assert_eq!(config.backend.gdk_backends(true, true, false, false), None);
        assert_eq!(
            DisplayBackend::Wayland.gdk_backends(true, true, true, false),
            Some("wayland")
        );
        assert_eq!(
            DisplayBackend::X11.gdk_backends(true, false, true, false),
            Some("x11")
        );
    }

    #[test]
    fn extreme_aspect_ratios_keep_a_visible_pixel() {
        assert_eq!(
            compute_scaled_dimensions(32_767, 1, 100, 100, false),
            (100, 1)
        );
        assert_eq!(
            compute_scaled_dimensions(1, 32_767, 100, 100, false),
            (1, 100)
        );
    }

    #[test]
    fn config_defaults_when_empty() {
        let (config, warnings) = Config::parse("").unwrap();
        assert_eq!(config, Config::default());
        assert!(config.always_on_top);
        assert!(config.copy_button);
        assert!(config.shortcut_enabled);
        assert_eq!(config.shortcut_trigger, DEFAULT_TRIGGER);
        assert!(warnings.is_empty());
    }

    #[test]
    fn config_reads_all_keys() {
        let text = "[preview]\nalways-on-top=false\ncopy-button=false\n\n[shortcut]\nenabled=false\ntrigger= CTRL+ALT+Print \n";
        let (config, warnings) = Config::parse(text).unwrap();
        assert!(!config.always_on_top);
        assert!(!config.copy_button);
        assert!(!config.shortcut_enabled);
        assert_eq!(config.shortcut_trigger, "CTRL+ALT+Print");
        assert!(warnings.is_empty());
    }

    #[test]
    fn config_invalid_value_warns_and_keeps_default() {
        let (config, warnings) = Config::parse("[preview]\nalways-on-top=sometimes\n").unwrap();
        assert!(config.always_on_top);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("always-on-top"), "{warnings:?}");
    }

    #[test]
    fn config_rejects_garbage() {
        assert!(Config::parse("this is not an ini file").is_err());
    }

    #[test]
    fn trigger_parses_modifiers_and_key() {
        let t = Trigger::parse("LOGO+SHIFT+v").unwrap();
        assert_eq!(
            t.modifiers,
            Modifiers {
                logo: true,
                shift: true,
                ..Default::default()
            }
        );
        assert_eq!(t.key, "v");
        assert_eq!(t.keysym(), Some(0x76));

        let t = Trigger::parse("super + control + alt + F12").unwrap();
        assert!(t.modifiers.logo && t.modifiers.ctrl && t.modifiers.alt && !t.modifiers.shift);
        assert_eq!(t.keysym(), Some(0xffc9));
        assert_eq!(t.to_portal_string(), "CTRL+ALT+LOGO+F12");

        assert_eq!(Trigger::parse("Print").unwrap().keysym(), Some(0xff61));
    }

    #[test]
    fn trigger_rejects_bad_input() {
        assert!(Trigger::parse("").is_err());
        assert!(Trigger::parse("SHIFT+").is_err());
        assert!(Trigger::parse("HYPER+v").is_err());
        assert_eq!(Trigger::parse("LOGO+XF86Paste").unwrap().keysym(), None);
    }

    #[test]
    fn xwayland_only_when_on_top_is_wanted_and_possible() {
        assert!(use_xwayland_for_on_top(true, true, true, false));
        assert!(!use_xwayland_for_on_top(false, true, true, false));
        assert!(!use_xwayland_for_on_top(true, false, true, false)); // X11 session
        assert!(!use_xwayland_for_on_top(true, true, false, false)); // no XWayland
        assert!(!use_xwayland_for_on_top(true, true, true, true)); // Hyprland
    }

    #[test]
    fn default_preview_size_keeps_normal_images() {
        assert_eq!(
            default_preview_size(1100, 400, 1600, 1000, 400),
            (1100, 400)
        );
        assert_eq!(
            default_preview_size(3200, 1000, 1600, 1000, 400),
            (1600, 500)
        );
    }

    #[test]
    fn default_preview_size_enlarges_small_images() {
        assert_eq!(default_preview_size(120, 40, 1600, 1000, 400), (400, 133));
        assert_eq!(default_preview_size(30, 60, 1600, 1000, 400), (200, 400));
    }

    #[test]
    fn default_preview_size_respects_the_maximum() {
        assert_eq!(default_preview_size(100, 100, 300, 300, 400), (300, 300));
        assert_eq!(default_preview_size(0, 10, 1600, 1000, 400), (0, 0));
    }

    #[test]
    fn backend_prefers_wayland_and_falls_back_to_x11() {
        assert_eq!(
            ClipboardBackend::from_env(true, true),
            ClipboardBackend::Wayland
        );
        assert_eq!(
            ClipboardBackend::from_env(true, false),
            ClipboardBackend::Wayland
        );
        assert_eq!(
            ClipboardBackend::from_env(false, true),
            ClipboardBackend::X11
        );
        // Nothing set: keep the old behaviour and let wl-paste report the error.
        assert_eq!(
            ClipboardBackend::from_env(false, false),
            ClipboardBackend::Wayland
        );
    }

    #[test]
    fn x11_backend_uses_the_clipboard_selection() {
        let x11 = ClipboardBackend::X11;
        assert_eq!(
            x11.list_types_args(),
            ["xclip", "-selection", "clipboard", "-t", "TARGETS", "-o"]
        );
        assert_eq!(
            x11.read_args(Some("image/png")),
            ["xclip", "-selection", "clipboard", "-t", "image/png", "-o"]
        );
        assert_eq!(
            x11.read_args(None),
            ["xclip", "-selection", "clipboard", "-o"]
        );
        assert_eq!(
            x11.write_args(Some("image/png")),
            ["xclip", "-selection", "clipboard", "-t", "image/png", "-i"]
        );
    }

    #[test]
    fn x11_targets_are_detected() {
        let targets = "TIMESTAMP\nTARGETS\nMULTIPLE\nUTF8_STRING\nSTRING\n";
        assert_eq!(
            detect_clipboard_content_type(targets),
            ClipboardContentType::Text
        );
        let image = "TIMESTAMP\nTARGETS\nimage/png\n";
        assert_eq!(
            detect_clipboard_content_type(image),
            ClipboardContentType::Image
        );
    }

    #[test]
    fn test_has_mime_type_single_line() {
        let types = "text/plain";
        assert!(has_mime_type(types, "text/plain"));
        assert!(!has_mime_type(types, "image/png"));
    }

    #[test]
    fn test_has_mime_type_multiple_lines() {
        let types = "text/plain\nimage/png\ntext/html";
        assert!(has_mime_type(types, "text/plain"));
        assert!(has_mime_type(types, "image/png"));
        assert!(has_mime_type(types, "text/html"));
        assert!(!has_mime_type(types, "image/jpeg"));
    }

    #[test]
    fn test_has_mime_type_empty() {
        let types = "";
        assert!(!has_mime_type(types, "text/plain"));
    }

    #[test]
    fn test_detect_clipboard_content_type_text() {
        let types = "text/plain\nUTF8_STRING";
        assert_eq!(
            detect_clipboard_content_type(types),
            ClipboardContentType::Text
        );
    }

    #[test]
    fn test_detect_clipboard_content_type_image() {
        let types = "image/png\nimage/jpeg";
        assert_eq!(
            detect_clipboard_content_type(types),
            ClipboardContentType::Image
        );
    }

    #[test]
    fn test_detect_clipboard_content_type_file() {
        let types = "text/uri-list\ntext/plain";
        assert_eq!(
            detect_clipboard_content_type(types),
            ClipboardContentType::File
        );
    }

    #[test]
    fn test_detect_clipboard_content_type_unsupported() {
        let types = "application/octet-stream\napplication/pdf";
        assert_eq!(
            detect_clipboard_content_type(types),
            ClipboardContentType::Unsupported
        );
    }

    #[test]
    fn test_get_image_format_from_types() {
        assert_eq!(get_image_format_from_types("image/png"), Some("image/png"));
        assert_eq!(
            get_image_format_from_types("image/jpeg"),
            Some("image/jpeg")
        );
        assert_eq!(get_image_format_from_types("image/gif"), Some("image/gif"));
        assert_eq!(get_image_format_from_types("text/plain"), None);
    }

    #[test]
    fn test_get_image_format_priority() {
        // PNG should have priority when multiple formats are available
        let types = "image/jpeg\nimage/png\nimage/gif";
        assert_eq!(get_image_format_from_types(types), Some("image/png"));
    }

    #[test]
    fn test_copy_image_to_clipboard_validation() {
        // Test invalid MIME type
        let result = copy_image_to_clipboard("text/plain", &[1, 2, 3]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), "Invalid image MIME type");

        // Test empty data
        let result = copy_image_to_clipboard("image/png", &[]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), "Empty image data");
    }

    // Tests for the new compute_scaled_dimensions helper

    #[test]
    fn test_compute_scaled_dimensions_downscale() {
        // original bigger than max, exact downscale
        let (w, h) = compute_scaled_dimensions(800, 600, 400, 300, false);
        assert_eq!(w, 400);
        assert_eq!(h, 300);
    }

    #[test]
    fn test_compute_scaled_dimensions_preserve_ratio() {
        // width-limited scaling: 1024x512 -> fit into 500x500 => 500x250
        let (w, h) = compute_scaled_dimensions(1024, 512, 500, 500, false);
        assert_eq!(w, 500);
        assert_eq!(h, 250);
    }

    #[test]
    fn test_compute_scaled_dimensions_no_upscale() {
        // When upscaling is disabled, result shouldn't exceed original
        let (w, h) = compute_scaled_dimensions(200, 100, 800, 800, false);
        assert_eq!(w, 200);
        assert_eq!(h, 100);
    }

    #[test]
    fn test_compute_scaled_dimensions_allow_upscale() {
        // When upscaling is allowed, image should scale up to max dimensions
        let (w, h) = compute_scaled_dimensions(200, 100, 800, 800, true);
        assert_eq!(w, 800);
        assert_eq!(h, 400);
    }

    #[test]
    fn test_compute_scaled_dimensions_invalid_inputs() {
        assert_eq!(compute_scaled_dimensions(0, 100, 100, 100, true), (0, 0));
        assert_eq!(compute_scaled_dimensions(100, -1, 100, 100, true), (0, 0));
        assert_eq!(compute_scaled_dimensions(100, 100, 0, 100, true), (0, 0));
    }
}

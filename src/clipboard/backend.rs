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

<div align="center">

# 📌 Waypin

**A sleek clipboard viewer for Wayland/X11 with GTK3**

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](https://www.gnu.org/licenses/gpl-3.0)
[![Rust](https://img.shields.io/badge/rust-1.70+-orange.svg)](https://www.rust-lang.org)
[![GTK3](https://img.shields.io/badge/GTK-3.0-green.svg)](https://gtk.org)
[![Wayland](https://img.shields.io/badge/Wayland-supported-purple.svg)](https://wayland.freedesktop.org)

*Instantly preview and manage your clipboard content with a beautiful, responsive interface*

</div>

## Running

`waypin` with no arguments reads the clipboard once, shows a preview window,
and exits when you close it (Esc closes it too). Binding this command to a key
works on every desktop and window manager.

On Wayland, waypin uses `wl-paste`/`wl-copy` from wl-clipboard. In an X11 session
(`DISPLAY` set, no `WAYLAND_DISPLAY`) it uses `xclip` instead, so install `xclip` there.

## Global shortcut

`waypin --background` stays running and opens a new preview on every press of
a global shortcut (default **Super+Shift+V**; Super+V belongs to Klipper on
KDE). It picks what the session supports:

| Session | How | Setup |
| --- | --- | --- |
| KDE Plasma, GNOME, other desktops with xdg-desktop-portal GlobalShortcuts | portal | none: the package autostarts the daemon at login; KDE asks once to confirm the key (you can choose another there) |
| Hyprland | Hyprland's global-shortcut protocol | bind it in `hyprland.lua` (below) |
| X11 (any window manager) | key grab on the root window | none with XDG autostart; otherwise start `waypin --background` from your WM's autostart |
| sway, river, labwc, … | — | these have no global-shortcut API for clients: bind the command `waypin` instead |

Tested on KDE Plasma 6.8 (Wayland) and Hyprland 0.57; the X11 grab on
XWayland and Xvfb. GNOME (48+ has the portal) is untested — reports welcome.

The portal identifies waypin by its desktop entry
`io.github.xxanqw.waypin.desktop`; without it installed the portal refuses
the shortcut. Package installs include it; for a manual install copy
`data/io.github.xxanqw.waypin.desktop` to `~/.local/share/applications/`.

The daemon is event-driven and only initializes GTK on the first press. Only
one runs per session; with no shortcut support it prints why and exits with
status 0. Messages go to stderr (`journalctl --user -u waypin.service -f` for
the systemd unit).

### Hyprland

```lua
hl.bind("SUPER + SHIFT + V", hl.dsp.global("waypin:toggle"))
hl.on("hyprland.start", function () hl.exec_cmd("waypin --background") end)
```

Instead of `hl.on`, `systemctl --user enable --now waypin.service` works when
your session starts `graphical-session.target`.

Previews are ordinary windows. To float, center and pin them, add a rule:

```lua
hl.window_rule({
    name = "waypin-preview",
    match = { class = "^waypin$" },
    float = true,
    center = true,
    pin = true,
})
```

## Configuration

`~/.config/waypin/config` (`$XDG_CONFIG_HOME/waypin/config`), all keys optional:

```ini
[preview]
# Keep previews above other windows. Default: true.
always-on-top=true

[shortcut]
# Set to false to keep --background from registering a shortcut.
enabled=true
# XDG shortcut syntax: CTRL, ALT, SHIFT, LOGO + an XKB key name.
# Suggested to the portal, grabbed as-is on X11. Hyprland uses hyprland.lua.
trigger=LOGO+SHIFT+v
```

Restart a running daemon after changing it.

### Always on top

Previews stay above other windows by default. GTK3 can't keep a native
Wayland window on top, so in a Wayland session waypin opens its previews
through XWayland and asks the
window manager to keep them above (EWMH `_NET_WM_STATE_ABOVE`). This works on
KDE Plasma (tested) and other compositors whose XWayland window manager honors
it. On X11 it works directly. On Hyprland previews stay native: use the window
rule above. Set `always-on-top=false` for ordinary native windows (sharper
on fractional scaling, where XWayland windows may be scaled up).

## Look

Image previews open at the image's aspect ratio (fit to the screen, never
upscaled) with the copy button floating in the corner, and are drawn at the
display's scale, so screenshots stay sharp on HiDPI and fractional scaling.

Preview windows use the GTK theme's background. To restyle them, for example
with a translucent background that the compositor can blur, put CSS in
`~/.config/waypin/style.css` (`$XDG_CONFIG_HOME/waypin/style.css`). Windows
have the `waypin-preview` class:

```css
window.waypin-preview { background-color: rgba(18, 22, 36, 0.70); }
window.waypin-preview scrolledwindow,
window.waypin-preview viewport,
window.waypin-preview textview,
window.waypin-preview textview text { background-color: transparent; }
```

## Arch Linux package

The package installs the binary, the desktop entry, an XDG autostart entry for
the daemon and the `waypin.service` user unit. Pacman prints the per-desktop
setup after installation and upgrades.

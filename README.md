<div align="center">

# 📌 Waypin

**Pin your clipboard to the screen — Wayland and X11, GTK3**

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](https://www.gnu.org/licenses/gpl-3.0)
[![Rust](https://img.shields.io/badge/rust-1.89+-orange.svg)](https://www.rust-lang.org)
[![GTK3](https://img.shields.io/badge/GTK-3.0-green.svg)](https://gtk.org)
[![Wayland](https://img.shields.io/badge/Wayland-supported-purple.svg)](https://wayland.freedesktop.org)

</div>

## Installation

**Arch Linux** (AUR):

```bash
yay -S waypin
```

**Other distributions:** install Rust, the GTK 3 and GTK Layer Shell development files, and
wl-clipboard (plus `xclip` if you use X11), then:

```bash
git clone https://github.com/komparator147477/waypin
cd waypin
make && sudo make install
```

Log in again afterwards. `sudo make uninstall` removes it.

## Usage

Press **Ctrl+Shift+Print**: the clipboard's text or image opens in a small
window that can stay on top of other windows. Close it with Esc. Each press opens
another window, so you can pin several things at once. **Copy to Clipboard**
puts the content back into the clipboard.

You can also run `waypin` to show the current clipboard once. Each clipboard
command has three seconds to respond. Waypin accepts up to 32 MiB per image, 1 MiB per text item, and 64 KiB for
the list of offered formats. Images can have up to 16,777,216 pixels and
32,767 pixels on either axis. Animated GIFs display their first frame, and
Copy to Clipboard restores the original GIF. Up to eight previews can be
open, with a combined 128 MiB budget for retained image data. These limits
allow typical screenshots up to 5K while bounding memory and keeping large
text selections from slowing down the editor.

Waypin supports plain text and PNG, JPEG, and GIF images. It ignores file
lists. If the clipboard changes during a read, Waypin can retry once when
it detects a format change or inconsistent data. A new clipboard item that
offers the same format may be indistinguishable from the old one.

## Setup

**KDE Plasma, GNOME, Xfce and other desktops:** install and log in again.
KDE asks once to confirm the shortcut; you can choose another key there.

**Hyprland:** add to `~/.config/hypr/hyprland.lua`:

```lua
hl.bind("CTRL + SHIFT + Print", hl.dsp.global("waypin:toggle"))
hl.on("hyprland.start", function () hl.exec_cmd("waypin --background") end)
```

To keep previews floating and pinned, add a window rule:

```lua
hl.window_rule({
    name = "waypin-preview",
    match = { class = "^waypin$" },
    float = true,
    center = true,
    pin = true,
})
```

**sway, river, labwc and other compositors:** bind the command `waypin` to a
key in your compositor's config, e.g. for sway:

```
bindsym Ctrl+Shift+Print exec waypin
```

**X11 window managers (i3, Openbox, …):** start `waypin --background` with
your session; it listens for Ctrl+Shift+Print. In an X11 session waypin needs
`xclip`.

## Settings

On first launch, Waypin creates `~/.config/waypin/config` listing the defaults
below as comments; remove the leading `#` from a line to change that setting.
Run `waypin config edit` to open it. From a terminal, it uses `$VISUAL` or
`$EDITOR`, like git; otherwise, or if neither is set, it opens your desktop's
default editor through `xdg-open`. If that does not work in a terminal, Waypin
tries `nvim`, `vim`, then `nano`.

```ini
[preview]
# Request that previews stay above other windows.
always-on-top=true
# Preview backend: auto, x11, wayland, or top-wayland.
backend=auto
# Show the Copy to Clipboard button.
copy-button=true

[shortcut]
# Turn the shortcut off.
enabled=true
# Key combination: CTRL, ALT, SHIFT, LOGO (Super) and a key, e.g. LOGO+v.
# On KDE and GNOME change it in the system shortcut settings instead.
trigger=CTRL+SHIFT+Print
```

Log in again (or restart `waypin --background`) after changing it.

With `backend=auto`, Waypin uses your session's display and prefers XWayland
when it is available and `always-on-top=true`. On Hyprland it stays on native
Wayland so the window rule above can pin the preview. Use `backend=wayland`
or `backend=x11` to require a particular display backend. This only changes
the preview windows.

GTK3 cannot keep native Wayland windows above others on its own. Use a
compositor window rule when supported. Native Wayland can render more
sharply under fractional display scaling than XWayland.

Set `backend=top-wayland` to try an always-on-top native Wayland preview
on desktops that support Layer Shell, such as Budgie with labwc. Drag the
titlebar to move the preview. You can drag it partly off-screen and use the
visible part of the titlebar to pull it back. It follows your system’s
light or dark preference. Close it with the titlebar
button or press Esc while it has focus. On a compositor without Layer
Shell, Waypin opens a regular Wayland preview.

## Look

Previews follow your GTK theme. To restyle them, for example with a
translucent background, create `~/.config/waypin/style.css`:

```css
window.waypin-preview { background-color: rgba(18, 22, 36, 0.70); }
window.waypin-preview scrolledwindow,
window.waypin-preview viewport,
window.waypin-preview textview,
window.waypin-preview textview text { background-color: transparent; }
```

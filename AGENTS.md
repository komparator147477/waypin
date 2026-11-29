# AGENTS.md

Compact guidance for OpenCode sessions working in this repo.

## Project

`waypin` — a GTK3 clipboard viewer for Wayland/X11 written in Rust. Reads the clipboard via `wl-paste` and writes via `wl-copy` (from `wl-clipboard`), or via `xclip` in an X11 session (`ClipboardBackend` in `src/lib.rs`), then shows text or image in a GTK dialog. Package has both a binary (`src/main.rs` → `waypin`) and a library (`src/lib.rs` → `waypin_lib`) that holds testable logic.

## System dependencies (required at build and runtime)

GTK3, gdk-pixbuf-2.0, `wl-clipboard` (provides `wl-paste`/`wl-copy`), `xclip` on X11.

- Debian/Ubuntu: `sudo apt-get install -y libgtk-3-dev libgdk-pixbuf-2.0-dev wl-clipboard xclip xvfb`
- Arch: `sudo pacman -S gtk3 gdk-pixbuf2 wl-clipboard pkg-config`

Build will fail at the `system-deps` / `pkg-config` step without the GTK3 dev packages.

## Commands

- Build: `cargo build` (debug) / `cargo build --release`
- The `global-shortcuts` feature (the `--background` daemon) is **on by default** (pulls in `wayland-client`/`wayland-backend`/`wayland-scanner`/`x11rb`). Build without it: `cargo build --no-default-features`.
- Run: `cargo run` (one-shot, no args — read clipboard once, show one window, exit on close).
- Run the background daemon: `cargo run -- --background`.
- Unit tests (no display needed): `cargo test --lib`
- Integration tests (some need an X display): `xvfb-run -a cargo test --test integration_tests`
- Only GTK-display-gated tests require the `gui-tests` feature: `cargo test --features gui-tests` — and only run when `DISPLAY` or `WAYLAND_DISPLAY` is set (tests self-skip otherwise).
- Full local verification mirroring CI: `cargo test --lib && xvfb-run -a cargo test --test integration_tests && cargo build --release && cargo build --no-default-features && cargo fmt --check && cargo clippy --all-targets -- -D warnings`

CI runs `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`.

## Non-obvious facts

- `README.md` and `waypin.install` are for users: what to press and what to set up, nothing about internals, debugging history or env variables. Put developer details here instead. The package installs the README as `/usr/share/doc/waypin/README.md`.
- Default shortcut: `waypin_lib::DEFAULT_TRIGGER` = `CTRL+SHIFT+Print`; keep README, `waypin.install` and usage text in sync with it. On KDE/GNOME the portal keeps the user's binding once confirmed, so changing the default only affects new installs.

- All files under `tests/` are separate integration-test targets. `tests/clipboard_mock.rs` is **not** a helper imported by `integration_tests.rs` — running `cargo test` will compile and run its internal `mod tests` as a standalone suite.
- `[profile.test]` sets `opt-level = 1` — debug tests are partially optimized; don't be surprised by slower compile times.
- The binary **no longer** force-sets `GDK_BACKEND=x11` (was `src/main.rs:203`, removed when the global-shortcut daemon landed). GTK autodetects Wayland/X11. CI's xvfb-only env has no `WAYLAND_DISPLAY` and no `wayland-*` socket in `XDG_RUNTIME_DIR`, so it falls back to X11 cleanly. On a developer Workland machine, `test_empty_clipboard_handling` may fail because `wl-paste` finds the live `wayland-0` socket via `XDG_RUNTIME_DIR` even with `WAYLAND_DISPLAY` unset — run with `XDG_RUNTIME_DIR` pointed at an empty dir to reproduce CI locally.
- `make && sudo make install` installs from source (`PREFIX`, `SYSCONFDIR`, `DESTDIR`, `TARGET_DIR`); `PKGBUILD` calls the same `make`/`make install`, so the file list lives only in the `Makefile`. `rust-version` is 1.89 (`File::try_lock`).
- The AUR package `waypin` is maintained by `xxanqw` and builds whatever is on `restoring` with its own PKGBUILD; changes to features or installed files must be mirrored there.
- `PKGBUILD` builds from the `restoring` git branch with `--locked` (default features); keep `Cargo.toml`, `Cargo.lock` and `pkgver` in sync. It installs `data/io.github.komparator147477.waypin.desktop` to `/usr/share/applications/`, `data/io.github.komparator147477.waypin-autostart.desktop` to `/etc/xdg/autostart/io.github.komparator147477.waypin.desktop` (same file name on purpose), and `systemd/waypin.service`.
- **The portal needs the desktop entry.** Without `io.github.komparator147477.waypin.desktop` installed, `host.portal.Registry.Register` fails with "App info not found" and `GlobalShortcuts.CreateSession` with "An app id is required". This is why earlier portal attempts never worked. App id: `waypin_lib::APP_ID`. Window class stays `waypin` (GTK `Application` has no id) so existing compositor rules keep matching.
- The X11 daemon test (`x11_background_daemon_reacts_to_its_shortcut`) needs a real X server (xvfb) and skips inside a Wayland session: XWayland only receives key events while one of its own windows is focused, so XTEST presses get lost (it passed or failed depending on focus).
- CI listens on `main`, `develop`, and `restoring` (push) and `main`/`restoring` (PR). Active development happens on `restoring`.

## Architecture notes

- `src/lib.rs` contains pure logic (`has_mime_type`, `detect_clipboard_content_type`, `get_image_format_from_types`, `copy_image_to_clipboard`, `compute_scaled_dimensions`, `Config`, `Trigger`, `use_xwayland_for_on_top`) plus its unit tests. Prefer adding new testable logic here rather than to `main.rs`.
- `src/main.rs` is GUI + process orchestration. Two runtime modes:
  - **One-shot** (no args): `run_one_shot()` calls `gtk::init()` immediately, builds a `gtk::Application`, fires `activate` once which calls `show_clipboard(&app)`, and quits when the last window closes (`connect_shutdown` + `windows().is_empty()`).
  - **Background** (`--background`): `run_background()` loads the config, takes a single-instance lock (`$XDG_RUNTIME_DIR/waypin-background.lock`) and spawns a worker thread running `shortcut::listen`, which tries backends in order — Wayland session: Hyprland protocol → portal; X11 session: root-window key grab → portal. A backend that doesn't exist returns `ListenError::Unavailable` and the next is tried; if none exists the daemon prints why and exits 0. The worker signals the GLib main thread via a `MainContext::channel`; GTK is **lazily initialized on the first press that finds clipboard content** (and the `Application` is `register`ed so windows can be added). Closing preview windows does *not* terminate the daemon.
  - `show_clipboard(app)` reads via `wl-paste` and dispatches to `build_text_window` / `build_image_window`. Each call builds a fresh `ApplicationWindow` under one shared `Application`, so the daemon opens multiple simultaneous previews.
- `src/shortcut/` (feature-gated): `hyprland.rs` vendors `protocols/hyprland-global-shortcuts-v1.xml` (shortcut `waypin:toggle`, bound by the user with `hl.dsp.global("waypin:toggle")`; the protocol can't pick a key); `portal.rs` talks to `org.freedesktop.portal.GlobalShortcuts` over gio D-Bus on its own `MainContext` (subscribe to `Response` before each call; `BindShortcuts` in every new session — skipping it when `ListShortcuts` already shows the shortcut leaves it dead on KDE; react to `Activated` only); `x11.rs` grabs the configured trigger with x11rb, also with Caps/Num Lock masks.
- Config: `$XDG_CONFIG_HOME/waypin/config` (GKeyFile/INI), parsed by `waypin_lib::Config`. `[preview] copy-button` (default true) shows the Copy to Clipboard button. `[preview] always-on-top` (default **true**, the app is a pin) → `set_keep_above` and, in a Wayland session except Hyprland, `gdk::set_allowed_backends("x11")` before `gtk::init` (GTK3 can't keep native Wayland windows on top; verified on KDE). There is no layer-shell code any more: it made previews undecorated and impossible to move or close on KDE.
- Image format priority is PNG > JPEG > GIF (`src/lib.rs:49`); text detection accepts several MIME aliases. `text/uri-list` is intentionally ignored as "file list".

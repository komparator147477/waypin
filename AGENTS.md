# AGENTS.md

Compact guidance for OpenCode sessions working in this repo.

## Project

`waypin` — a GTK3 clipboard viewer for Wayland/X11 written in Rust. Reads the clipboard via `wl-paste` and writes via `wl-copy` (from `wl-clipboard`), or via `xclip` in an X11 session (`ClipboardBackend` in `src/lib.rs`), then shows text or image in a GTK dialog. Package has both a binary (`src/main.rs` → `waypin`) and a library (`src/lib.rs` → `waypin_lib`) that holds testable logic.

## System dependencies (required at build and runtime)

GTK3, gdk-pixbuf-2.0, gtk-layer-shell (default-enabled `top-wayland` feature), `wl-clipboard` (provides `wl-paste`/`wl-copy`), `xclip` on X11.

- Debian/Ubuntu: `sudo apt-get install -y libgtk-3-dev libgdk-pixbuf-2.0-dev libgtk-layer-shell-dev wl-clipboard xclip xvfb dbus-daemon`
- Arch: `sudo pacman -S gtk3 gdk-pixbuf2 gtk-layer-shell wl-clipboard pkg-config`

Build will fail at the `system-deps` / `pkg-config` step without the GTK3 dev packages.

## Commands

- Build: `cargo build --locked` or `cargo build --locked --release`.
- Global shortcuts and the experimental Wayland overlay are enabled at build time by default. Use `cargo build --locked --no-default-features` for a one-shot-only binary.
- Run: `cargo run` opens the clipboard once, and `cargo run -- --background` starts the shortcut daemon.
- Unit tests: `cargo test --locked --lib`.
- Headless integration and mocked portal tests: `env -u WAYLAND_DISPLAY WAYPIN_TEST_XVFB=1 xvfb-run -a timeout 6m cargo test --locked --all-features`. Enable the Xvfb flag only on an isolated display because the test temporarily remaps a key.
- In an isolated Wayland session, run `WAYPIN_TEST_WAYLAND=1 cargo test --locked --test integration_tests wayland_preserves_clipboard_ownership -- --ignored` to verify the real `wl-copy` owner.
- CI also tests with `--no-default-features` and runs `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, and `cargo +1.89.0 check --locked --all-targets`.

## Non-obvious facts

- `README.md` and `waypin.install` are for users: what to press and what to set up, nothing about internals, debugging history or env variables. Put developer details here instead. The package installs the README as `/usr/share/doc/waypin/README.md`.
- Default shortcut: `waypin_lib::DEFAULT_TRIGGER` = `CTRL+SHIFT+Print`; keep README, `waypin.install` and usage text in sync with it. On KDE/GNOME the portal keeps the user's binding once confirmed, so changing the default only affects new installs.

- Each Rust file under `tests/` is a standalone integration-test target. `[profile.test]` sets `opt-level = 1`, so test builds can take longer than debug builds.
- `make && sudo make install` installs from source (`PREFIX`, `SYSCONFDIR`, `DESTDIR`, `TARGET_DIR`). The in-repo PKGBUILD uses the same Makefile and pins an immutable Git commit. Keep its `pkgver`, `Cargo.toml`, and `Cargo.lock` in sync. The minimum Rust version is 1.89 (`File::try_lock`).
- The separate AUR `waypin` package is maintained by `xxanqw` and builds `restoring` with its own PKGBUILD. Changes to installed files or feature flags may require updates there. The two installed desktop entries intentionally share the same basename so the portal can recognize an autostarted Waypin instance.
- **The portal needs the desktop entry.** Without `io.github.komparator147477.waypin.desktop` installed, `host.portal.Registry.Register` fails with "App info not found" and `GlobalShortcuts.CreateSession` with "An app id is required". This is why earlier portal attempts never worked. App id: `waypin_lib::APP_ID`. Window class stays `waypin` (GTK `Application` has no id) so existing compositor rules keep matching.
- The X11 daemon test (`x11_background_daemon_reacts_to_its_shortcut`) needs a real X server (xvfb) and skips inside a Wayland session: XWayland only receives key events while one of its own windows is focused, so XTEST presses get lost (it passed or failed depending on focus).
- CI listens on `main`, `develop`, and `restoring` (push) and `main`/`restoring` (PR). Active development happens on `restoring`.

## Architecture notes

- `src/main.rs` handles the CLI and one-shot mode. `src/daemon.rs` coordinates the shortcut listener, clipboard worker, and GLib event loop. The daemon initializes GTK only when the first usable preview arrives. The instance lock is scoped by Wayland socket or X11 server, under the user's private runtime directory.
- `src/clipboard/` owns utility selection, subprocess deadlines, MIME negotiation, and payload limits. It rechecks the offered format after retrieval because the tools expose no owner token. `src/worker.rs` serializes jobs and permits one outstanding shortcut read.
- `src/image.rs` validates supported image headers before decoding with GdkPixbuf. It hands immutable bytes back to the main thread. `src/preview/` owns GTK windows and budgets, and reuses one Cairo surface per open image. `src/lib.rs` re-exports configuration and clipboard entry points.
- `src/config.rs` parses the INI config. `[preview] backend=auto` prefers XWayland for keep-above when available, except on Hyprland where a window rule can pin the native GTK window. Explicit `wayland` and `x11` values affect GTK previews only. `top-wayland` opens the same content in a Layer Shell overlay. `src/preview/layer.rs` keeps the source layer stationary during dragging and restricts input to the visible panel. When the pointer crosses outputs, a temporary input-transparent layer draws the panel on the target output. The live preview remaps to that output on release.
- `src/shortcut/` is feature-gated. The listener tries the native Hyprland protocol or an X11 grab before the portal, and retries transient failures with bounded backoff (unbounded while a preview is open, since the daemon cannot exit for a systemd restart until the last window closes). The portal subscribes before issuing requests and binds each new session so existing KDE shortcuts receive `Activated`. X11 observes XKB and core map changes, retains unaffected grabs, and pauses its grabs while the keymap lacks the trigger instead of exiting.

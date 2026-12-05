use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use tempfile::TempDir;

static X11_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A directory with a mock `program` that runs `script`.
fn mock_program(program: &str, script: &str) -> TempDir {
    let temp_dir = tempfile::tempdir().expect("failed to create temporary directory");
    let path = temp_dir.path().join(program);
    fs::write(&path, script).expect("failed to create mock program");

    let mut permissions = fs::metadata(&path)
        .expect("failed to read mock program metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("failed to make mock program executable");

    temp_dir
}

fn mock_wl_paste(script: &str) -> TempDir {
    mock_program("wl-paste", script)
}

/// waypin in a Wayland session, with only the mock tools on PATH.
fn waypin_command(mock_bin_dir: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_waypin"));
    command
        .env("PATH", mock_bin_dir.path())
        .env("XDG_CONFIG_HOME", mock_bin_dir.path().join("config-home"))
        .env("WAYLAND_DISPLAY", "wayland-mock");
    command
}

/// waypin in an X11 session (no WAYLAND_DISPLAY), with only the mock tools on PATH.
fn waypin_x11_command(mock_bin_dir: &TempDir) -> Command {
    let mut command = waypin_command(mock_bin_dir);
    command.env_remove("WAYLAND_DISPLAY").env("DISPLAY", ":99");
    command
}

#[test]
fn arguments_print_usage_without_initializing_gtk() {
    let output = Command::new(env!("CARGO_BIN_EXE_waypin"))
        .arg("--help")
        .output()
        .expect("failed to execute waypin");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Usage:"));
    assert!(stdout.contains("config edit"));
    assert!(output.stderr.is_empty());
}

/// A pseudo-terminal: the slave end makes waypin's stdin a terminal. Keep the
/// master alive while waypin runs.
fn pty() -> (std::os::fd::OwnedFd, fs::File) {
    use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("open pty master");
    grantpt(&master).expect("grantpt");
    unlockpt(&master).expect("unlockpt");
    let name = ptsname(&master, Vec::new()).expect("ptsname");
    let slave = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .expect("open pty slave");
    (master, slave)
}

/// A directory with a mock editor that prints its name and the file it got.
fn mock_editor(editor: &str, exit: u8) -> TempDir {
    mock_program(
        editor,
        &format!(
            "#!/bin/sh\n[ \"$#\" -eq 1 ] && [ -f \"$1\" ] || exit 1\n\
             printf '%s\\n' '{editor}' \"$1\"\nexit {exit}\n"
        ),
    )
}

/// `waypin config edit` with only `tools` on PATH, in a terminal if `tty`.
/// Keep the returned pty master alive while the command runs.
fn config_edit(
    tools: &[&TempDir],
    config_home: &std::path::Path,
    tty: bool,
) -> (Command, Option<std::os::fd::OwnedFd>) {
    let path = std::env::join_paths(tools.iter().map(|dir| dir.path())).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_waypin"));
    command
        .args(["config", "edit"])
        .env("PATH", path)
        .env("XDG_CONFIG_HOME", config_home)
        .env_remove("VISUAL")
        .env_remove("EDITOR")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    let master = tty.then(|| {
        let (master, slave) = pty();
        command.stdin(slave);
        master
    });
    (command, master)
}

#[test]
fn config_edit_uses_the_first_available_editor() {
    let editors = ["xdg-open", "nvim", "vim", "nano"];
    let tools: Vec<_> = editors
        .iter()
        .map(|editor| mock_editor(editor, 0))
        .collect();
    let temp_dir = tempfile::tempdir().unwrap();
    let config_home = temp_dir.path().join("config home");
    let config_path = config_home.join("waypin/config");

    for (index, editor) in editors.iter().enumerate() {
        let tools: Vec<_> = tools[index..].iter().collect();
        let (mut command, _pty) = config_edit(&tools, &config_home, true);
        let output = command.output().expect("run waypin config edit");

        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            format!("{editor}\n{}\n", config_path.display()).as_bytes()
        );
    }
}

#[test]
fn config_edit_falls_back_when_xdg_open_fails() {
    // xdg-open exits 3 when no handler or desktop is found.
    let xdg_open = mock_editor("xdg-open", 3);
    let nvim = mock_editor("nvim", 0);
    let temp_dir = tempfile::tempdir().unwrap();
    let config_home = temp_dir.path().join("config-home");

    let (mut command, _pty) = config_edit(&[&xdg_open, &nvim], &config_home, true);
    let output = command.output().expect("run waypin config edit");

    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("xdg-open\n"), "{stdout}");
    assert!(stdout.contains("nvim\n"), "{stdout}");
}

#[test]
fn config_edit_in_a_terminal_prefers_visual_and_editor_like_git() {
    let tools = mock_program(
        "hx",
        "#!/bin/sh\n[ \"$1\" = --flag ] && [ -f \"$2\" ] || exit 1\nprintf 'hx\\n'\n",
    );
    let xdg_open = mock_editor("xdg-open", 0);
    let temp_dir = tempfile::tempdir().unwrap();
    let config_home = temp_dir.path().join("config-home");

    for variable in ["VISUAL", "EDITOR"] {
        let (mut command, _pty) = config_edit(&[&tools, &xdg_open], &config_home, true);
        let output = command
            .env(variable, "hx --flag")
            .output()
            .expect("run waypin config edit");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"hx\n");
    }

    // $VISUAL wins over $EDITOR.
    let (mut command, _pty) = config_edit(&[&tools, &xdg_open], &config_home, true);
    let output = command
        .env("VISUAL", "hx --flag")
        .env("EDITOR", "xdg-open")
        .output()
        .expect("run waypin config edit");
    assert_eq!(output.stdout, b"hx\n", "{output:?}");

    // An editor that is not installed is skipped.
    let (mut command, _pty) = config_edit(&[&xdg_open], &config_home, true);
    let output = command
        .env("EDITOR", "not-installed-editor")
        .output()
        .expect("run waypin config edit");
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("xdg-open\n"));
}

#[test]
fn config_edit_without_a_terminal_ignores_editor_and_uses_xdg_open() {
    let xdg_open = mock_editor("xdg-open", 0);
    let nano = mock_editor("nano", 0);
    let temp_dir = tempfile::tempdir().unwrap();
    let config_home = temp_dir.path().join("config-home");

    let (mut command, _pty) = config_edit(&[&xdg_open, &nano], &config_home, false);
    let output = command
        .env("EDITOR", "nano")
        .output()
        .expect("run waypin config edit");
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("xdg-open\n"));
}

#[test]
fn config_edit_without_a_terminal_does_not_start_a_terminal_editor() {
    let nvim = mock_editor("nvim", 0);
    let temp_dir = tempfile::tempdir().unwrap();
    let config_home = temp_dir.path().join("config-home");

    let (mut command, _pty) = config_edit(&[&nvim], &config_home, false);
    let output = command
        .env("EDITOR", "nvim")
        .output()
        .expect("run waypin config edit");

    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no editor available"), "{stderr}");
    assert!(stderr.contains("need a terminal"), "{stderr}");
}

#[test]
fn config_edit_reports_a_missing_editor_and_uses_the_home_config() {
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let path = home.path().join(".config/waypin/config");
    let (mut command, _pty) = config_edit(&[&bin], home.path(), true);
    let output = command
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", home.path())
        .output()
        .expect("run waypin config edit");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no editor available"), "{stderr}");
    assert!(stderr.contains(&*path.to_string_lossy()), "{stderr}");
    assert!(path.is_file());
}

#[test]
fn relative_config_home_is_ignored() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let tools = mock_wl_paste("#!/bin/sh\nexit 1\n");

    let output = waypin_command(&tools)
        .current_dir(cwd.path())
        .env("XDG_CONFIG_HOME", "relative-config")
        .env("HOME", home.path())
        .output()
        .expect("run waypin");

    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("config"),
        "{output:?}"
    );
    assert_eq!(fs::read_dir(cwd.path()).unwrap().count(), 0);
    assert!(home.path().join(".config/waypin/config").is_file());

    // A relative HOME as well leaves no config directory at all.
    let output = waypin_command(&tools)
        .current_dir(cwd.path())
        .env("XDG_CONFIG_HOME", "relative-config")
        .env("HOME", "relative-home")
        .output()
        .expect("run waypin");
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("config"),
        "{output:?}"
    );
    assert_eq!(fs::read_dir(cwd.path()).unwrap().count(), 0);
}

#[test]
fn dangling_config_symlink_is_left_alone() {
    let tools = mock_wl_paste("#!/bin/sh\nexit 1\n");
    let config_dir = tools.path().join("config-home/waypin");
    let target = tools.path().join("dotfiles/waypin-config");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, config_dir.join("config")).unwrap();

    let output = waypin_command(&tools).output().expect("run waypin");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("config"), "{stderr}");
    assert!(!target.exists());

    // `config edit` opens the link, so saving creates the target.
    let editor = mock_program("nvim", "#!/bin/sh\nprintf '[preview]\\n' > \"$1\"\n");
    let (mut command, _pty) = config_edit(&[&editor], &tools.path().join("config-home"), true);
    let output = command.output().expect("run waypin config edit");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "[preview]\n");
}

#[test]
fn generated_config_is_never_writable_by_others() {
    let tools = mock_wl_paste("#!/bin/sh\nexit 1\n");
    let config_path = tools.path().join("config-home/waypin/config");

    for (umask, expected) in [("022", 0o644), ("002", 0o644), ("077", 0o600)] {
        let _ = fs::remove_file(&config_path);
        let output = Command::new("/bin/sh")
            .args([
                "-c",
                &format!("umask {umask} && exec \"$0\""),
                env!("CARGO_BIN_EXE_waypin"),
            ])
            .env("PATH", tools.path())
            .env("XDG_CONFIG_HOME", tools.path().join("config-home"))
            .env("WAYLAND_DISPLAY", "wayland-mock")
            .output()
            .expect("run waypin");

        let mode = fs::metadata(&config_path)
            .unwrap_or_else(|error| panic!("{error}: {output:?}"))
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, expected, "umask {umask}");
    }
}

#[test]
fn a_fifo_at_the_config_path_does_not_block_startup() {
    let tools = mock_wl_paste("#!/bin/sh\nexit 1\n");
    let config_dir = tools.path().join("config-home/waypin");
    fs::create_dir_all(&config_dir).unwrap();
    let status = Command::new("mkfifo")
        .arg(config_dir.join("config"))
        .status()
        .expect("run mkfifo");
    assert!(status.success());

    let mut child = waypin_command(&tools)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run waypin");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("waypin blocked on the FIFO config");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("expected a regular config file"),
        "{stderr}"
    );
}

#[test]
fn config_edit_opens_a_dangling_symlink_in_a_read_only_directory() {
    let temp_dir = tempfile::tempdir().unwrap();
    let config_home = temp_dir.path().join("config-home");
    let config_dir = config_home.join("waypin");
    let target = temp_dir.path().join("dotfiles/config");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, config_dir.join("config")).unwrap();
    fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o555)).unwrap();

    let editor = mock_program("nvim", "#!/bin/sh\nprintf '[preview]\\n' > \"$1\"\n");
    let (mut command, _pty) = config_edit(&[&editor], &config_home, true);
    let output = command.output().expect("run waypin config edit");
    fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "[preview]\n");
}

/// `waypin --background` in a session with no display and no D-Bus, and with
/// isolated config and runtime directories.
#[cfg(feature = "global-shortcuts")]
fn background_command(config: Option<&str>) -> (Command, [TempDir; 2]) {
    let runtime_dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("failed to create runtime directory");
    let config_home = tempfile::tempdir().expect("failed to create config directory");
    if let Some(config) = config {
        fs::create_dir(config_home.path().join("waypin")).expect("failed to create config dir");
        fs::write(config_home.path().join("waypin/config"), config)
            .expect("failed to write config");
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_waypin"));
    command
        .arg("--background")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/waypin-test-bus",
        )
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .env("XDG_CONFIG_HOME", config_home.path());
    (command, [runtime_dir, config_home])
}

#[cfg(feature = "global-shortcuts")]
#[test]
fn background_mode_without_any_shortcut_backend_says_to_bind_the_command() {
    let (mut command, dirs) = background_command(None);
    let output = command.output().expect("failed to execute waypin");

    let stderr = String::from_utf8_lossy(&output.stderr);
    // Exit 0: nothing is broken, and systemd's Restart=on-failure must not loop.
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("this session offers no global shortcut"),
        "unexpected stderr: {stderr}"
    );
    assert!(
        stderr.contains("Bind the command `waypin`"),
        "unexpected stderr: {stderr}"
    );
    assert!(output.stdout.is_empty());
    assert!(dirs[1].path().join("waypin/config").is_file());
}

#[cfg(feature = "global-shortcuts")]
#[test]
fn background_mode_can_be_disabled_in_the_config() {
    let (mut command, _dirs) = background_command(Some("[shortcut]\nenabled=false\n"));
    let output = command.output().expect("failed to execute waypin");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(stderr.contains("disabled"), "unexpected stderr: {stderr}");
}

#[cfg(feature = "global-shortcuts")]
#[test]
fn background_mode_continues_after_lock_failure() {
    let (mut command, directories) = background_command(Some(""));
    let output = command
        .env("XDG_RUNTIME_DIR", directories[0].path().join("missing"))
        .output()
        .expect("run waypin");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The lock is best effort: the daemon goes on to look for a shortcut
    // backend, and this test environment offers none.
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("could not acquire the session lock")
            && stderr.contains("continuing without duplicate-instance detection")
            && stderr.contains("no global shortcut"),
        "{stderr}"
    );
}

#[test]
fn empty_clipboard_is_reported_without_initializing_gtk() {
    let mock_bin_dir = mock_wl_paste("#!/bin/sh\nexit 1\n");
    let output = waypin_command(&mock_bin_dir)
        .output()
        .expect("failed to execute waypin");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("Could not retrieve clipboard types or clipboard is empty."));
}

#[test]
fn first_launch_creates_default_config_and_later_launches_preserve_edits() {
    let tools = mock_wl_paste("#!/bin/sh\nexit 1\n");
    let mut command = waypin_command(&tools);
    let config_path = tools.path().join("config-home/waypin/config");

    command.output().expect("run waypin");
    let generated = fs::read_to_string(&config_path).expect("read generated config");
    assert!(generated.contains("[preview]"));
    assert!(generated.contains("[shortcut]"));
    // Defaults are commented out so they keep following the built-in ones.
    assert!(generated.contains("\n#copy-button=true\n"));
    assert!(generated.contains("\n#trigger=CTRL+SHIFT+Print\n"));
    let (parsed, warnings) = waypin_lib::Config::parse(&generated).expect("parse generated config");
    assert_eq!(parsed, waypin_lib::Config::default());
    assert!(warnings.is_empty());

    let edited = "[preview]\ncopy-button=false\n";
    fs::write(&config_path, edited).unwrap();
    command.output().expect("run waypin again");
    assert_eq!(fs::read_to_string(&config_path).unwrap(), edited);
}

#[test]
fn unsupported_clipboard_is_reported_without_initializing_gtk() {
    let mock_bin_dir = mock_wl_paste("#!/bin/sh\nprintf 'application/pdf\\n'\n");
    let output = waypin_command(&mock_bin_dir)
        .output()
        .expect("failed to execute waypin");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("Clipboard does not contain supported image or text types."));
}

#[test]
fn unavailable_explicit_backend_exits_with_a_diagnostic() {
    let tools = mock_wl_paste(
        "#!/bin/sh\nif [ \"$1\" = --list-types ]; then printf 'text/plain\\n'; else printf text; fi\n",
    );
    let config = tempfile::tempdir().unwrap();
    fs::create_dir(config.path().join("waypin")).unwrap();
    fs::write(
        config.path().join("waypin/config"),
        "[preview]\nbackend=wayland\n",
    )
    .unwrap();
    let output = waypin_command(&tools)
        .env("XDG_CONFIG_HOME", config.path())
        .env("XDG_RUNTIME_DIR", config.path())
        .output()
        .expect("run waypin");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("could not open a display with [preview] backend=wayland"),
        "{stderr}"
    );
}

#[test]
fn invalid_image_does_not_keep_a_one_shot_process_alive() {
    let tools = mock_wl_paste(
        "#!/bin/sh\nif [ \"$1\" = --list-types ]; then printf 'image/png\\n'; else printf bad; fi\n",
    );
    let output = waypin_command(&tools).output().expect("run waypin");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid image data"));
}

#[test]
fn x11_reads_targets_with_xclip() {
    // The mock only answers a TARGETS request on the CLIPBOARD selection.
    let mock_bin_dir = mock_program(
        "xclip",
        "#!/bin/sh\n[ \"$*\" = \"-selection clipboard -t TARGETS -o\" ] || exit 1\n\
         printf 'TARGETS\\napplication/pdf\\n'\n",
    );
    let output = waypin_x11_command(&mock_bin_dir)
        .output()
        .expect("failed to execute waypin");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("Clipboard does not contain supported image or text types."));
}

#[test]
fn x11_without_xclip_says_so() {
    let empty_bin_dir = tempfile::tempdir().expect("failed to create temporary directory");
    let output = waypin_x11_command(&empty_bin_dir)
        .output()
        .expect("failed to execute waypin");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("xclip is not installed"),
        "unexpected stderr: {stderr}"
    );
}

/// End to end on a real X server (CI runs the tests under xvfb): put text on
/// the CLIPBOARD selection with xclip and check that waypin finds it and opens
/// its window instead of reporting an empty clipboard. Skipped inside a
/// Wayland session and when xclip is missing.
#[test]
fn x11_previews_text_set_by_xclip() {
    let _display = X11_TEST.lock().unwrap_or_else(|error| error.into_inner());
    use std::process::Stdio;
    use std::time::Duration;

    if std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipping X11 clipboard test without a native X11 display");
        return;
    }
    if Command::new("xclip").arg("-version").output().is_err() {
        eprintln!("skipping X11 clipboard test without xclip");
        return;
    }
    waypin_lib::copy_text_to_clipboard("hello from x11").expect("waypin could not copy to X11");
    let output = Command::new("xclip")
        .args(["-selection", "clipboard", "-o"])
        .output()
        .expect("could not read the copied text");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"hello from x11");

    let config = tempfile::tempdir().unwrap();
    fs::create_dir(config.path().join("waypin")).unwrap();
    fs::write(
        config.path().join("waypin/config"),
        "[preview]\nbackend=x11\n",
    )
    .unwrap();
    let mut waypin = Command::new(env!("CARGO_BIN_EXE_waypin"))
        .env("XDG_CONFIG_HOME", config.path())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to execute waypin");
    std::thread::sleep(Duration::from_secs(2));
    // Still running means the preview window is open.
    let still_running = waypin.try_wait().expect("try_wait failed").is_none();
    let _ = waypin.kill();
    let output = waypin.wait_with_output().expect("failed to collect output");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(still_running, "waypin exited early; stderr: {stderr}");
    assert!(
        !stderr.contains("Could not retrieve clipboard types"),
        "unexpected stderr: {stderr}"
    );
}

/// Collect a child's stderr lines on a thread so the test can wait for them.
#[cfg(feature = "global-shortcuts")]
fn stderr_lines(child: &mut std::process::Child) -> std::sync::mpsc::Receiver<String> {
    use std::io::BufRead;
    let stderr = child.stderr.take().expect("stderr is piped");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// Wait until a line containing `needle` arrives; returns everything seen.
#[cfg(feature = "global-shortcuts")]
fn wait_for_line(
    rx: &std::sync::mpsc::Receiver<String>,
    needle: &str,
    seen: &mut Vec<String>,
) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(line) => {
                let found = line.contains(needle);
                seen.push(line);
                if found {
                    return true;
                }
            }
            Err(_) => return false,
        }
    }
    false
}

/// Press `keysyms` together through XTEST, then release them.
#[cfg(feature = "global-shortcuts")]
fn press_keys(keysyms: &[u32]) {
    hold_keys(keysyms, std::time::Duration::ZERO);
}

#[cfg(feature = "global-shortcuts")]
fn hold_keys(keysyms: &[u32], duration: std::time::Duration) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
    use x11rb::protocol::xtest::ConnectionExt as _;
    use x11rb::wrapper::ConnectionExt as _;

    let (conn, screen) = x11rb::connect(None).expect("connect to X");
    let root = conn.setup().roots[screen].root;
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let mapping = conn
        .get_keyboard_mapping(min, max - min + 1)
        .unwrap()
        .reply()
        .unwrap();
    let per = usize::from(mapping.keysyms_per_keycode);
    let keycodes: Vec<u8> = keysyms
        .iter()
        .map(|sym| {
            let i = mapping
                .keysyms
                .chunks(per)
                .position(|syms| syms.contains(sym))
                .unwrap_or_else(|| panic!("no keycode for keysym {sym:#x}"));
            min + i as u8
        })
        .collect();
    for &key in &keycodes {
        conn.xtest_fake_input(KEY_PRESS_EVENT, key, 0, root, 0, 0, 0)
            .unwrap();
    }
    conn.sync().unwrap();
    std::thread::sleep(duration);
    for &key in keycodes.iter().rev() {
        conn.xtest_fake_input(KEY_RELEASE_EVENT, key, 0, root, 0, 0, 0)
            .unwrap();
    }
    conn.sync().unwrap();
}

#[cfg(feature = "global-shortcuts")]
fn preview_windows(pid: u32, expected: usize) -> Vec<u32> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, MapState};
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let atom = conn
        .intern_atom(false, b"_NET_WM_PID")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let windows: Vec<_> = conn
            .query_tree(root)
            .unwrap()
            .reply()
            .unwrap()
            .children
            .into_iter()
            .filter(|&window| {
                conn.get_window_attributes(window)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE)
            })
            .filter(|&window| {
                conn.get_property(false, window, atom, AtomEnum::CARDINAL, 0, 1)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .and_then(|reply| reply.value32()?.next())
                    == Some(pid)
            })
            .filter(|&window| {
                conn.get_property(false, window, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 64)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .is_some_and(|reply| reply.value.starts_with(b"Clipboard Text"))
            })
            .collect();
        if windows.len() == expected || std::time::Instant::now() >= deadline {
            return windows;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(feature = "global-shortcuts")]
fn with_remapped_f12(check: impl FnOnce() -> bool) -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;

    let (conn, _) = x11rb::connect(None).unwrap();
    let min = conn.setup().min_keycode;
    let max = conn.setup().max_keycode;
    let map = conn
        .get_keyboard_mapping(min, max - min + 1)
        .unwrap()
        .reply()
        .unwrap();
    let count = map.keysyms_per_keycode;
    let (index, original) = map
        .keysyms
        .chunks(usize::from(count))
        .enumerate()
        .find(|(_, codes)| codes.contains(&0xffc8)) // F11
        .unwrap();
    let keycode = min + index as u8;
    struct Restore<'a>(
        &'a x11rb::rust_connection::RustConnection,
        u8,
        u8,
        &'a [u32],
    );
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            self.0
                .change_keyboard_mapping(1, self.1, self.2, self.3)
                .unwrap()
                .check()
                .unwrap();
        }
    }
    let _restore = Restore(&conn, keycode, count, original);
    let mut new = vec![0; usize::from(count)];
    new[0] = 0xffc9; // F12 on a new physical key
    conn.change_keyboard_mapping(1, keycode, count, &new)
        .unwrap()
        .check()
        .unwrap();
    check()
}

/// End to end on a real X server (CI: xvfb): the daemon grabs the configured
/// key on the root window, a press through XTEST makes it read the clipboard,
/// and a second daemon refuses to start. Skipped without an X display and
/// inside a Wayland session: XWayland only gets key events while one of its
/// own windows has focus, so the fake press would never arrive.
#[cfg(feature = "global-shortcuts")]
#[test]
fn x11_background_daemon_reacts_to_its_shortcut() {
    let _display = X11_TEST.lock().unwrap_or_else(|error| error.into_inner());
    use std::process::Stdio;

    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return;
    }
    let Some(display) = std::env::var_os("DISPLAY").filter(|d| !d.is_empty()) else {
        return;
    };
    // The clipboard holds something waypin can't show, so a press is
    // reported on stderr without opening a window.
    let mock_bin_dir = mock_program(
        "xclip",
        "#!/bin/sh\nprintf 'TARGETS\\napplication/pdf\\n'\n",
    );
    let (mut command, _dirs) = background_command(Some("[shortcut]\ntrigger=CTRL+SHIFT+F12\n"));
    command
        .env("DISPLAY", &display)
        .env("PATH", mock_bin_dir.path())
        .stderr(Stdio::piped());
    let mut daemon = command
        .spawn()
        .expect("failed to start waypin --background");
    let rx = stderr_lines(&mut daemon);
    let mut seen = Vec::new();

    let listening = wait_for_line(&rx, "listening for the X11 global shortcut", &mut seen);
    let pressed = listening && {
        press_keys(&[0xffe3, 0xffe1, 0xffc9]); // Control_L, Shift_L, F12
        wait_for_line(&rx, "Clipboard does not contain supported", &mut seen)
    };

    let mut repeat_ok = true;
    let mut mapping_ok = true;
    let mut conflict_ok = true;
    if pressed && std::env::var_os("WAYPIN_TEST_XVFB").is_some() {
        press_keys(&[0xffe5]); // Caps Lock
        press_keys(&[0xff7f]); // Num Lock
        hold_keys(
            &[0xffe3, 0xffe1, 0xffc9],
            std::time::Duration::from_millis(900),
        );
        repeat_ok = wait_for_line(&rx, "Clipboard does not contain supported", &mut seen);
        press_keys(&[0xff7f]);
        press_keys(&[0xffe5]);
        repeat_ok &= !rx
            .try_iter()
            .any(|line| line.contains("Clipboard does not contain supported"));

        mapping_ok = with_remapped_f12(|| {
            if !wait_for_line(&rx, "listening for the X11 global shortcut", &mut seen) {
                return false;
            }
            press_keys(&[0xffe3, 0xffe1, 0xffc9]);
            wait_for_line(&rx, "Clipboard does not contain supported", &mut seen)
        });
        mapping_ok &= wait_for_line(&rx, "listening for the X11 global shortcut", &mut seen);

        let (mut conflict, _dirs) =
            background_command(Some("[shortcut]\ntrigger=CTRL+SHIFT+F12\n"));
        let conflict = conflict.env("DISPLAY", &display).output().unwrap();
        // A taken key is permanent: exit 2 so systemd does not restart.
        conflict_ok = conflict.status.code() == Some(2)
            && String::from_utf8_lossy(&conflict.stderr).contains("is already taken");
    }

    let (mut second, _second_dirs) = background_command(Some(""));
    let second = second
        .env("DISPLAY", &display)
        // Same runtime dir, so the same lock file.
        .env("XDG_RUNTIME_DIR", _dirs[0].path())
        .output()
        .expect("failed to run a second daemon");

    let mut independent_windows = false;
    let mut preview_counts = Vec::new();
    if pressed {
        use x11rb::protocol::xproto::{ConnectionExt, InputFocus};
        fs::write(mock_bin_dir.path().join("xclip"),
            "#!/bin/sh\ncase \"$*\" in *TARGETS*) printf 'UTF8_STRING\\n';; *) printf 'preview';; esac\n",
        ).unwrap();
        press_keys(&[0xffe3, 0xffe1, 0xffc9]);
        let first = preview_windows(daemon.id(), 1);
        preview_counts.push(first.len());
        if first.len() == 1 {
            press_keys(&[0xffe3, 0xffe1, 0xffc9]);
            let second = preview_windows(daemon.id(), 2);
            preview_counts.push(second.len());
            if second.len() == 2 {
                let (conn, _) = x11rb::connect(None).unwrap();
                conn.set_input_focus(InputFocus::POINTER_ROOT, first[0], 0u32)
                    .unwrap()
                    .check()
                    .unwrap();
                press_keys(&[0xff1b]); // Escape
                let remaining = preview_windows(daemon.id(), 1);
                preview_counts.push(remaining.len());
                independent_windows = remaining.len() == 1 && remaining[0] != first[0];
            }
        }
    }

    let shutdown = Command::new("/bin/kill")
        .args(["-TERM", &daemon.id().to_string()])
        .status()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let shutdown_ok = loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            break shutdown.success() && status.success();
        }
        if std::time::Instant::now() >= deadline {
            let _ = daemon.kill();
            let _ = daemon.wait();
            break false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(shutdown_ok, "daemon did not shut down cleanly");
    assert!(listening, "daemon never grabbed the key; stderr: {seen:?}");
    assert!(pressed, "daemon ignored the key press; stderr: {seen:?}");
    assert!(
        repeat_ok,
        "lock modifiers or auto-repeat suppression failed: {seen:?}"
    );
    assert!(
        mapping_ok,
        "daemon did not refresh its keyboard mapping: {seen:?}"
    );
    assert!(conflict_ok, "a shortcut conflict was not reported");
    assert!(
        independent_windows,
        "expected 1, 2, then 1 preview after Escape, got {preview_counts:?}; stderr: {seen:?}"
    );
    let second_stderr = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(0), "stderr: {second_stderr}");
    assert!(
        second_stderr.contains("already running"),
        "unexpected stderr: {second_stderr}"
    );
}

#[test]
fn a_new_file_list_is_filtered_after_reading_text() {
    let tools = mock_wl_paste(
        "#!/bin/sh\nif [ \"$1\" = --list-types ]; then\n\
         if [ -e \"$STATE\" ]; then printf 'text/uri-list\\ntext/plain\\n'; else printf 'text/plain\\n'; fi\n\
         else [ \"$*\" = '--no-newline --type text/plain' ] || exit 1; : > \"$STATE\"; printf old; fi\n",
    );
    let output = waypin_command(&tools)
        .env("STATE", tools.path().join("state"))
        .output()
        .expect("run waypin");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Clipboard contains a file list"));
}

#[test]
fn inconsistent_utf8_target_retries_once_and_rejects_binary() {
    let tools = mock_wl_paste(
        "#!/bin/sh\nif [ \"$1\" = --list-types ]; then printf 'UTF8_STRING\\ntext/plain\\n';\n\
         else [ \"$*\" = '--no-newline --type UTF8_STRING' ] || exit 1; printf x >> \"$STATE\"; printf '\\377\\000'; fi\n",
    );
    let state = tools.path().join("attempts");
    let output = waypin_command(&tools)
        .env("STATE", &state)
        .output()
        .expect("run waypin");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("does not match the offered text format")
    );
    assert_eq!(fs::read(state).unwrap(), b"xx");
}

#[test]
#[ignore = "requires an isolated Wayland compositor"]
fn wayland_preserves_clipboard_ownership() {
    assert_eq!(std::env::var("WAYPIN_TEST_WAYLAND").as_deref(), Ok("1"));
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_some());
    waypin_lib::copy_text_to_clipboard("hello from Wayland").unwrap();
    assert!(matches!(
        waypin_lib::clipboard::read(),
        Ok(waypin_lib::clipboard::ClipboardContent::Text(text)) if text == "hello from Wayland"
    ));
}

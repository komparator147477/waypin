use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::process::{Command, ExitCode};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::Application;
use waypin_lib::Config;

#[cfg(feature = "global-shortcuts")]
mod daemon;
#[cfg(feature = "global-shortcuts")]
mod instance;
mod preview;
#[cfg(feature = "global-shortcuts")]
mod shortcut;
mod worker;

use worker::{read_clipboard, ClipboardWorker};

fn run_one_shot() -> u8 {
    let config = Config::load();
    let content = match std::thread::Builder::new()
        .name("waypin-clipboard".into())
        .spawn(read_clipboard)
    {
        Ok(thread) => match thread.join() {
            Ok(result) => result,
            Err(_) => {
                eprintln!("waypin: clipboard reader panicked");
                return 1;
            }
        },
        Err(error) => {
            eprintln!("waypin: could not start clipboard reader: {error}");
            return 1;
        }
    };
    let Some(content) = content else {
        return 1;
    };
    if let Err(error) = preview::init_gtk(&config) {
        eprintln!("waypin: {error}");
        return 1;
    }
    let (worker, thread) = match ClipboardWorker::start(
        #[cfg(feature = "global-shortcuts")]
        None,
    ) {
        Ok(worker) => worker,
        Err(error) => {
            eprintln!("waypin: could not start clipboard worker: {error}");
            return 1;
        }
    };

    let app = Application::new(None, Default::default());
    // `run` fires `activate` once and returns after the last window closes.
    let preview_worker = worker.clone();
    let content = RefCell::new(Some(content));
    let image_bytes = Rc::default();
    let failed = Rc::new(Cell::new(false));
    let failed_activation = failed.clone();
    app.connect_activate(move |app| {
        if let Some(content) = content.borrow_mut().take() {
            failed_activation.set(!preview::show(
                app,
                &content,
                &config,
                &preview_worker,
                &image_bytes,
            ));
        }
    });
    let status = app.run();
    worker.stop(thread);
    if failed.get() {
        1
    } else {
        status.value() as u8
    }
}

fn edit_config() -> Result<(), String> {
    let path = waypin_lib::ensure_config_file()?;
    let path =
        std::path::absolute(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    for editor in ["xdg-open", "nvim", "vim", "nano"] {
        match Command::new(editor).arg(&path).status() {
            Ok(status) if status.success() => return Ok(()),
            Ok(status) => return Err(format!("{editor} failed ({status})")),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::PermissionDenied
                ) => {}
            Err(error) => return Err(format!("could not launch {editor}: {error}")),
        }
    }
    Err(format!(
        "no editor available (tried xdg-open, nvim, vim, nano). Config file: {}",
        path.display()
    ))
}

fn usage(program: &str) -> String {
    format!(
        "Usage: {program} [--background | config edit | --help]\n\
         \n\
         Without arguments: show the clipboard in a window.\n\
         --background: stay running and show the clipboard on every press of\n\
         the shortcut (default Ctrl+Shift+Print).\n\
         config edit: open the settings file in your editor.\n\
         Settings: ~/.config/waypin/config"
    )
}

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let program = args.next().unwrap_or_else(|| "waypin".into());
    let program = program.to_string_lossy();
    let Some(option) = args.next() else {
        return run_one_shot().into();
    };
    let subcommand = args.next();
    if args.next().is_none() {
        match (
            option.to_str(),
            subcommand.as_deref().and_then(OsStr::to_str),
        ) {
            (Some("--help" | "-h"), None) => {
                println!("{}", usage(&program));
                return ExitCode::SUCCESS;
            }
            (Some("--background"), None) => {
                #[cfg(feature = "global-shortcuts")]
                return daemon::run().into();
                #[cfg(not(feature = "global-shortcuts"))]
                {
                    eprintln!("waypin was built without the global-shortcuts feature.");
                    return 2.into();
                }
            }
            (Some("config"), Some("edit")) => {
                return match edit_config() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("waypin: {error}");
                        ExitCode::FAILURE
                    }
                };
            }
            _ => {}
        }
    }
    eprintln!("{}", usage(&program));
    ExitCode::FAILURE
}

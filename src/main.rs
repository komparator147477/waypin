use std::cell::{Cell, RefCell};
use std::process::ExitCode;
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
    let config = Config::load();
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

fn usage(program: &str) -> String {
    format!(
        "Usage: {program} [--background | --help]\n\
         \n\
         Without arguments: show the clipboard in a window.\n\
         --background: stay running and show the clipboard on every press of\n\
         the shortcut (default Ctrl+Shift+Print).\n\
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
    if args.next().is_none() {
        match option.to_str() {
            Some("--help" | "-h") => {
                println!("{}", usage(&program));
                return ExitCode::SUCCESS;
            }
            Some("--background") => {
                #[cfg(feature = "global-shortcuts")]
                return daemon::run().into();
                #[cfg(not(feature = "global-shortcuts"))]
                {
                    eprintln!("waypin was built without the global-shortcuts feature.");
                    return 2.into();
                }
            }
            _ => {}
        }
    }
    eprintln!("{}", usage(&program));
    ExitCode::FAILURE
}

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, SyncSender, TrySendError},
    Arc,
};

use gtk::glib;
use waypin_lib::clipboard;

use crate::{read_clipboard, ClipboardContent};

enum Job {
    Read,
    Copy(Option<&'static str>, glib::Bytes),
    Stop,
}

#[derive(Clone)]
pub struct ClipboardWorker {
    jobs: SyncSender<Job>,
    reading: Arc<AtomicBool>,
}

impl ClipboardWorker {
    pub fn start(
        results: Option<glib::Sender<Option<ClipboardContent>>>,
    ) -> std::io::Result<(Self, std::thread::JoinHandle<()>)> {
        let (jobs, receiver) = mpsc::sync_channel(2);
        let worker = std::thread::Builder::new()
            .name("waypin-clipboard".into())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    match job {
                        Job::Read => {
                            if let Some(sender) = &results {
                                if sender.send(read_clipboard()).is_err() {
                                    break;
                                }
                            }
                        }
                        Job::Copy(mime, data) => {
                            if let Err(error) = clipboard::write_bytes(mime, &data) {
                                eprintln!("waypin: failed to copy to clipboard: {error}");
                            }
                        }
                        Job::Stop => break,
                    }
                }
            })?;
        Ok((
            Self {
                jobs,
                reading: Arc::default(),
            },
            worker,
        ))
    }

    pub fn read(&self) {
        if !self.reading.swap(true, Ordering::AcqRel) && self.jobs.try_send(Job::Read).is_err() {
            self.read_finished();
        }
    }

    pub fn read_finished(&self) {
        self.reading.store(false, Ordering::Release);
    }

    pub fn copy(&self, mime: Option<&'static str>, data: glib::Bytes) {
        match self.jobs.try_send(Job::Copy(mime, data)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => eprintln!("waypin: clipboard is busy; try copying again"),
            Err(TrySendError::Disconnected(_)) => eprintln!("waypin: clipboard worker stopped"),
        }
    }

    // Called after the GTK loop ends, so pending copies can finish.
    pub fn stop(&self, worker: std::thread::JoinHandle<()>) {
        let _ = self.jobs.send(Job::Stop);
        if worker.join().is_err() {
            eprintln!("waypin: clipboard worker panicked");
        }
    }
}

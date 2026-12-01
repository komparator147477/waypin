//! Bounded clipboard utility I/O. Run these operations off the GTK thread.

mod backend;
mod content;
mod process;

use gtk::glib;

pub use backend::ClipboardBackend;
pub use content::{read, ClipboardContent, ReadError};
pub use process::CommandError;

pub const MAX_PAYLOAD: usize = 32 * 1024 * 1024;
pub const MAX_TYPES: usize = 64 * 1024;
pub const MAX_TEXT: usize = 1024 * 1024;

pub fn read_output(args: &[&str], limit: usize) -> Result<Vec<u8>, CommandError> {
    process::read(args, limit)
}

pub fn write_bytes(mime_type: Option<&str>, data: &glib::Bytes) -> Result<(), CommandError> {
    let backend = ClipboardBackend::detect();
    let mime_type = mime_type
        .or_else(|| (backend == ClipboardBackend::Wayland).then_some("text/plain;charset=utf-8"));
    process::write(&backend.write_args(mime_type), data)
}

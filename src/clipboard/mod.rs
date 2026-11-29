//! Bounded clipboard utility I/O. Run these operations off the GTK thread.

mod process;

use gtk::glib;

use crate::ClipboardBackend;
pub use process::CommandError;

pub const MAX_PAYLOAD: usize = 32 * 1024 * 1024;
pub const MAX_TYPES: usize = 64 * 1024;
pub const MAX_TEXT: usize = 1024 * 1024;

pub fn read_output(args: &[&str], limit: usize) -> Result<Vec<u8>, CommandError> {
    process::read(args, limit)
}

pub fn write_bytes(mime_type: Option<&str>, data: &glib::Bytes) -> Result<(), CommandError> {
    process::write(&ClipboardBackend::detect().write_args(mime_type), data)
}

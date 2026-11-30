//! Clipboard selection and validation shared by one-shot and daemon reads.

use std::fmt;

use gtk::glib;

use crate::image::{self, Image, ImageError};
use crate::{
    get_image_format_from_types, get_text_format_from_types, has_mime_type, ClipboardBackend,
};

use super::{read_output, CommandError, MAX_PAYLOAD, MAX_TEXT, MAX_TYPES};

pub enum ClipboardContent {
    Text(String),
    Image(Image, glib::Bytes, &'static str),
}

#[derive(Debug)]
pub enum ReadError {
    MissingUtility {
        tool: &'static str,
        program: &'static str,
    },
    Formats(CommandError),
    Empty,
    FileList,
    Unsupported,
    Payload(CommandError),
    InvalidText,
    Image(ImageError),
    Changed,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingUtility { tool, program } => write!(
                f,
                "waypin needs {tool} to read the clipboard, but {program} is not installed."
            ),
            Self::Formats(error) => write!(
                f,
                "Could not retrieve clipboard types or clipboard is empty. {error}"
            ),
            Self::Empty => write!(
                f,
                "Could not retrieve clipboard types or clipboard is empty."
            ),
            Self::FileList => write!(f, "Clipboard contains a file list, ignoring."),
            Self::Unsupported => write!(
                f,
                "Clipboard does not contain supported image or text types."
            ),
            Self::Payload(error) => write!(f, "could not read clipboard data: {error}"),
            Self::InvalidText => write!(f, "clipboard data does not match the offered text format"),
            Self::Image(error) => error.fmt(f),
            Self::Changed => write!(f, "clipboard formats changed during retrieval"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Image(&'static str),
    Text(&'static str),
}

pub fn read() -> Result<ClipboardContent, ReadError> {
    let backend = ClipboardBackend::detect();
    let mut first = formats(backend)?;
    for attempt in 0..2 {
        let mut changed = None;
        let data = match first {
            Format::Image(mime) => read_output(&backend.read_args(Some(mime)), MAX_PAYLOAD),
            Format::Text(mime) => read_output(&backend.read_args(Some(mime)), MAX_TEXT),
        };
        let outcome = match data {
            Ok(data) => {
                // xclip and wl-paste expose the offered targets, but no owner
                // token. Recheck the selected format (including file lists)
                // before accepting bytes from a separate subprocess.
                let current = formats(backend)?;
                if current == first {
                    decode(data, first, attempt == 1)
                } else {
                    changed = Some(current);
                    Err(ReadError::Changed)
                }
            }
            Err(error) => Err(ReadError::Payload(error)),
        };
        if attempt == 0
            && matches!(
                outcome,
                Err(ReadError::Changed
                    | ReadError::InvalidText
                    | ReadError::Empty
                    | ReadError::Payload(CommandError::Exit(_))
                    | ReadError::Image(ImageError::Invalid | ImageError::Decode(_)))
            )
        {
            first = match changed {
                Some(format) => format,
                None => formats(backend)?,
            };
        } else {
            return outcome;
        }
    }
    unreachable!("the final attempt returns its outcome")
}

fn formats(backend: ClipboardBackend) -> Result<Format, ReadError> {
    let args = backend.list_types_args();
    let raw = read_output(&args, MAX_TYPES).map_err(|error| {
        let program = args[0];
        if matches!(error, CommandError::Spawn(_))
            && !std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
            })
        {
            ReadError::MissingUtility {
                tool: backend.tool(),
                program,
            }
        } else {
            ReadError::Formats(error)
        }
    })?;
    if raw.is_empty() {
        return Err(ReadError::Empty);
    }
    let types = String::from_utf8_lossy(&raw);
    if has_mime_type(&types, "text/uri-list") {
        Err(ReadError::FileList)
    } else if let Some(mime) = get_image_format_from_types(&types) {
        Ok(Format::Image(mime))
    } else if let Some(mime) = get_text_format_from_types(&types) {
        Ok(Format::Text(mime))
    } else {
        Err(ReadError::Unsupported)
    }
}

/// Decodes clipboard bytes. Text is shown even when it carries control
/// characters or is not valid UTF-8: only data that looks binary (invalid
/// UTF-8 with NUL bytes) is rejected. Invalid UTF-8 is retried once before
/// `last_attempt` falls back to lossy decoding, in case the owner changed.
fn decode(
    data: Vec<u8>,
    format: Format,
    last_attempt: bool,
) -> Result<ClipboardContent, ReadError> {
    if data.is_empty() {
        return Err(ReadError::Empty);
    }
    match format {
        Format::Text(mime) => {
            // X11 STRING is ISO-8859-1. Other text targets are expected to be UTF-8.
            let text = if mime == "STRING" {
                data.into_iter().map(char::from).collect()
            } else {
                match String::from_utf8(data) {
                    Ok(text) => text,
                    Err(error) => {
                        let bytes = error.into_bytes();
                        if !last_attempt || bytes.contains(&0) {
                            return Err(ReadError::InvalidText);
                        }
                        String::from_utf8_lossy(&bytes).into_owned()
                    }
                }
            };
            // GTK text views cannot hold NUL; some apps terminate selections with one.
            let text = if text.contains('\0') {
                text.replace('\0', "")
            } else {
                text
            };
            if text.is_empty() {
                return Err(ReadError::Empty);
            }
            Ok(ClipboardContent::Text(text))
        }
        Format::Image(mime) => {
            let image = image::decode(&data, mime).map_err(ReadError::Image)?;
            Ok(ClipboardContent::Image(
                image,
                glib::Bytes::from_owned(data),
                mime,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(data: &[u8], mime: &'static str, last_attempt: bool) -> Result<String, ReadError> {
        match decode(data.to_vec(), Format::Text(mime), last_attempt)? {
            ClipboardContent::Text(text) => Ok(text),
            ClipboardContent::Image(..) => unreachable!(),
        }
    }

    #[test]
    fn legacy_string_preserves_latin1() {
        assert_eq!(text(b"caf\xe9", "STRING", false).unwrap(), "café");
        assert_eq!(text(b"a\x00\xff", "STRING", false).unwrap(), "aÿ");
    }

    #[test]
    fn control_characters_are_shown_and_nul_is_dropped() {
        assert_eq!(text(b"a\x0cb", "text/plain", false).unwrap(), "a\u{c}b");
        assert_eq!(
            text(b"x \x1b[31mred\x1b[0m", "UTF8_STRING", false).unwrap(),
            "x \u{1b}[31mred\u{1b}[0m"
        );
        assert_eq!(
            text(b"ends with nul\x00", "text/plain", false).unwrap(),
            "ends with nul"
        );
        assert!(matches!(
            text(b"\x00", "text/plain", true),
            Err(ReadError::Empty)
        ));
    }

    #[test]
    fn invalid_utf8_is_retried_then_shown_unless_binary() {
        assert!(matches!(
            text(b"caf\xe9", "text/plain", false),
            Err(ReadError::InvalidText)
        ));
        assert_eq!(text(b"caf\xe9", "text/plain", true).unwrap(), "caf\u{fffd}");
        assert!(matches!(
            text(b"\xff\x00", "UTF8_STRING", true),
            Err(ReadError::InvalidText)
        ));
    }
}

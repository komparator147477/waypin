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
                    decode(data, first)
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

fn decode(data: Vec<u8>, format: Format) -> Result<ClipboardContent, ReadError> {
    if data.is_empty() {
        return Err(ReadError::Empty);
    }
    match format {
        Format::Text(mime) => {
            // X11 STRING is ISO-8859-1. Other text targets must identify
            // UTF-8 and contain no embedded binary control data.
            let text = if mime == "STRING" {
                data.into_iter().map(char::from).collect()
            } else {
                String::from_utf8(data).map_err(|_| ReadError::InvalidText)?
            };
            if text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
            {
                return Err(ReadError::InvalidText);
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

    #[test]
    fn legacy_string_preserves_latin1_and_rejects_controls() {
        assert!(
            matches!(decode(b"caf\xe9".to_vec(), Format::Text("STRING")), Ok(ClipboardContent::Text(text)) if text == "café")
        );
        assert!(matches!(
            decode(vec![0, 0xff], Format::Text("STRING")),
            Err(ReadError::InvalidText)
        ));
        assert!(matches!(
            decode(vec![0xff], Format::Text("UTF8_STRING")),
            Err(ReadError::InvalidText)
        ));
    }
}

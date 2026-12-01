//! Validate dimensions before giving clipboard data to the native decoders.

use std::fmt;

use gtk::gdk_pixbuf::{Colorspace, Pixbuf, PixbufLoader};
use gtk::glib;
use gtk::prelude::*;

const MAX_PIXELS: usize = 16 * 1024 * 1024;
// Cairo/pixman cannot render source images with larger axes.
const MAX_AXIS: u32 = 32_767;

#[derive(Debug)]
pub enum ImageError {
    Invalid,
    Dimensions(u32, u32),
    Decode(glib::Error),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid => write!(f, "invalid image data"),
            Self::Dimensions(w, h) => {
                write!(f, "image dimensions {w}×{h} exceed the preview limits")
            }
            Self::Decode(error) => write!(f, "could not decode image: {error}"),
        }
    }
}

/// Owns immutable, thread-safe pixel bytes. The native Pixbuf stays on the
/// decoding thread; the main thread constructs its own view of these bytes.
pub struct Image {
    pixels: glib::Bytes,
    alpha: bool,
    width: i32,
    height: i32,
    rowstride: i32,
}

impl Image {
    pub fn pixbuf(&self) -> Pixbuf {
        Pixbuf::from_bytes(
            &self.pixels,
            Colorspace::Rgb,
            self.alpha,
            8,
            self.width,
            self.height,
            self.rowstride,
        )
    }

    pub fn surface_bytes(&self) -> usize {
        // decode() has validated both axes and the RGBA allocation size.
        self.width as usize * self.height as usize * 4
    }
}

pub fn decode(data: &[u8], mime: &str) -> Result<Image, ImageError> {
    let (mut width, mut height) = match mime {
        "image/png" => png_size(data),
        "image/jpeg" => jpeg_size(data),
        "image/gif" => gif_size(data),
        _ => None,
    }
    .ok_or(ImageError::Invalid)?;
    check_size(width, height)?;
    let gif_end = if mime == "image/gif" {
        let (end, frame_right, frame_bottom) =
            gif_first_frame_end(data).ok_or(ImageError::Invalid)?;
        // Many GIFs in the wild draw their first frame past the logical
        // screen; gdk-pixbuf and browsers grow the canvas instead of failing.
        width = width.max(frame_right);
        height = height.max(frame_bottom);
        check_size(width, height)?;
        Some(end)
    } else {
        None
    };

    let loader = PixbufLoader::with_mime_type(mime).map_err(ImageError::Decode)?;
    // The viewer has always shown a static preview. Feed only the first GIF
    // frame so an animation cannot retain an arbitrary number of pixbufs.
    let written = if let Some(end) = gif_end {
        loader
            .write(&data[..end])
            .and_then(|()| loader.write(&[0x3b]))
    } else {
        loader.write(data)
    };
    let closed = loader.close();
    written.and(closed).map_err(ImageError::Decode)?;
    let pixbuf = loader.pixbuf().ok_or(ImageError::Invalid)?;
    let (w, h) = (pixbuf.width(), pixbuf.height());
    if w <= 0 || h <= 0 || w as u32 > width || h as u32 > height {
        return Err(ImageError::Invalid);
    }
    Ok(Image {
        pixels: pixbuf.read_pixel_bytes(),
        alpha: pixbuf.has_alpha(),
        width: w,
        height: h,
        rowstride: pixbuf.rowstride(),
    })
}

fn check_size(w: u32, h: u32) -> Result<(), ImageError> {
    let pixels = (w as usize).checked_mul(h as usize);
    if w == 0
        || h == 0
        || w > MAX_AXIS
        || h > MAX_AXIS
        || pixels.is_none_or(|n| n > MAX_PIXELS || n.checked_mul(4).is_none())
    {
        Err(ImageError::Dimensions(w, h))
    } else {
        Ok(())
    }
}

fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    if !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") {
        return None;
    }
    Some((
        u32::from_be_bytes(data.get(16..20)?.try_into().ok()?),
        u32::from_be_bytes(data.get(20..24)?.try_into().ok()?),
    ))
}

fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut segments = data.strip_prefix(&[0xff, 0xd8])?;
    loop {
        segments = segments.strip_prefix(&[0xff])?;
        while let Some(rest) = segments.strip_prefix(&[0xff]) {
            segments = rest;
        }
        let (&marker, rest) = segments.split_first()?;
        // SOI/EOI/SOS cannot precede the frame header.
        if matches!(marker, 0x00 | 0xd0..=0xda) {
            return None;
        }
        let length = usize::from(u16::from_be_bytes(rest.get(..2)?.try_into().ok()?));
        let segment = rest.get(2..length)?;
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let h = u16::from_be_bytes(segment.get(1..3)?.try_into().ok()?);
            let w = u16::from_be_bytes(segment.get(3..5)?.try_into().ok()?);
            return Some((w.into(), h.into()));
        }
        segments = rest.get(length..)?;
    }
}

fn gif_size(data: &[u8]) -> Option<(u32, u32)> {
    if !data.starts_with(b"GIF87a") && !data.starts_with(b"GIF89a") {
        return None;
    }
    Some((gif_u16(data, 6)?, gif_u16(data, 8)?))
}

fn gif_u16(data: &[u8], offset: usize) -> Option<u32> {
    Some(u16::from_le_bytes(data.get(offset..offset + 2)?.try_into().ok()?).into())
}

fn gif_palette_len(flags: u8) -> usize {
    if flags & 0x80 == 0 {
        0
    } else {
        3 * (2 << (flags & 7))
    }
}

/// Returns the end of the first frame and its right and bottom edges.
fn gif_first_frame_end(data: &[u8]) -> Option<(usize, u32, u32)> {
    fn skip_blocks(data: &[u8], mut index: usize) -> Option<usize> {
        loop {
            let size = usize::from(*data.get(index)?);
            index += 1;
            if size == 0 {
                return Some(index);
            }
            index += size;
        }
    }

    let mut index = 13 + gif_palette_len(*data.get(10)?);
    loop {
        match *data.get(index)? {
            0x21 => index = skip_blocks(data, index + 2)?,
            0x2c => {
                let x = gif_u16(data, index + 1)?;
                let y = gif_u16(data, index + 3)?;
                let w = gif_u16(data, index + 5)?;
                let h = gif_u16(data, index + 7)?;
                if w == 0 || h == 0 {
                    return None;
                }
                let len = gif_palette_len(*data.get(index + 9)?);
                return Some((skip_blocks(data, index + 11 + len)?, x + w, y + h));
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_malformed_and_mismatched_images() {
        for mime in ["image/png", "image/jpeg", "image/gif"] {
            assert!(matches!(
                decode(b"not an image", mime),
                Err(ImageError::Invalid)
            ));
        }
        assert!(decode(b"GIF89a\x01\x00\x01\x00\x00\x00\x00", "image/gif").is_err());
    }

    #[test]
    fn refuses_declared_dimensions_before_decoding() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x20\0\0\0\x20\0";
        let jpeg = b"\xff\xd8\xff\xc0\0\x08\x08\x80\x00\0\x01\x03";
        let gif = b"GIF89a\xff\xff\xff\xff";
        for (data, mime) in [
            (png.as_slice(), "image/png"),
            (jpeg.as_slice(), "image/jpeg"),
            (gif.as_slice(), "image/gif"),
        ] {
            assert!(matches!(
                decode(data, mime),
                Err(ImageError::Dimensions(..))
            ));
        }
        assert!(check_size(1, MAX_AXIS).is_ok());
        assert!(check_size(MAX_AXIS + 1, 1).is_err());
    }

    #[test]
    fn highly_compressed_png_still_obeys_pixel_limit() {
        let pixbuf = Pixbuf::new(Colorspace::Rgb, false, 8, 4097, 4096).unwrap();
        pixbuf.fill(0x448866ff);
        let png = pixbuf.save_to_bufferv("png", &[]).unwrap();
        assert!(png.len() < 512 * 1024);
        assert!(matches!(
            decode(&png, "image/png"),
            Err(ImageError::Dimensions(4097, 4096))
        ));
    }

    #[test]
    fn static_gif_preview_keeps_transparency_and_bounds_frames() {
        let data = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x21\xf9\x04\x01\x00\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";
        let image = decode(data, "image/gif").unwrap();
        assert_eq!(image.surface_bytes(), 4);
        assert!(image.alpha);
        assert_eq!(image.pixels[3], 0);
        let mut oversized_frame = data.to_vec();
        oversized_frame[29] = 0xff;
        assert!(decode(&oversized_frame, "image/gif").is_err());
        // A first frame larger than the logical screen grows the canvas.
        let mut small_screen = data.to_vec();
        small_screen[30] = 1; // first frame at y=1 on a 1x1 screen
        assert!(decode(&small_screen, "image/gif").is_ok());
    }
}

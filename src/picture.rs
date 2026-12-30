//! Images that are made as small as they are shown, so that photos take little memory.

use anyhow::{Context, Result};
use gpui::{Pixels, RenderImage, Size, px, size};
use image::{DynamicImage, Frame, ImageDecoder, ImageReader, imageops::FilterType};
use std::{io::Cursor, sync::Arc};

/// The largest size that an image is shown in.
const MAX_SIZE: (f32, f32) = (420., 320.);

/// Screens can have this many pixels for each unit of length.
const DENSITY: f32 = 2.;

/// How many pixels a side of a face has, which is enough for the largest text.
const FACE: u32 = 128;

#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub size: Size<Pixels>,
}

impl Picture {
    /// Reads the first frame. This takes a while, so run it off the UI thread.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut image = read(bytes)?;
        let (width, height) = (image.width() as f32, image.height() as f32);
        let scale = (MAX_SIZE.0 / width).min(MAX_SIZE.1 / height).min(1.);
        if scale * DENSITY < 1. {
            let side = |length: f32| (length * scale * DENSITY).round().max(1.) as u32;
            image = image.thumbnail_exact(side(width), side(height));
        }
        let length = |length: f32| px((length * scale).max(1.));
        Ok(Self { image: render(image), size: size(length(width), length(height)) })
    }

    /// The middle of a photo of a face, in the size of a small round picture. This takes a while too.
    pub fn face(bytes: &[u8]) -> Result<Arc<RenderImage>> {
        Ok(render(read(bytes)?.resize_to_fill(FACE, FACE, FilterType::Triangle)))
    }
}

fn read(bytes: &[u8]) -> Result<DynamicImage> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()
        .context("This is not an image that the app can show.")?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn render(image: DynamicImage) -> Arc<RenderImage> {
    let mut pixels = image.into_rgba8();
    // GPUI wants blue first.
    pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Arc::new(RenderImage::new([Frame::new(pixels)]))
}

/// The type of an image that Hermes takes, from its first bytes.
pub fn mime_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [b'B', b'M', ..] => Some("image/bmp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbaImage};

    #[test]
    fn shrinks_large_images() {
        let mut bytes = Cursor::new(Vec::new());
        let image = RgbaImage::from_pixel(2000, 1000, image::Rgba([1, 2, 3, 255]));
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        assert_eq!(mime_type(bytes.get_ref()), Some("image/png"));
        let picture = Picture::decode(bytes.get_ref()).unwrap();
        assert_eq!(picture.size, size(px(420.), px(210.)));
        assert_eq!(picture.image.size(0).width.0, 840);
        assert_eq!(picture.image.as_bytes(0).unwrap()[..4], [3, 2, 1, 255]);
        assert!(Picture::decode(b"text").is_err());
        // A face is cut to its middle.
        let face = Picture::face(bytes.get_ref()).unwrap();
        assert_eq!((face.size(0).width.0, face.size(0).height.0), (128, 128));
        assert!(Picture::face(b"text").is_err());
        assert_eq!(mime_type(b"text"), None);
    }
}

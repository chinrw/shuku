use crate::{Error, Result, images::too_many_pixels};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

pub(crate) fn is_jxl(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xff\x0a") || bytes.starts_with(b"\x00\x00\x00\x0cJXL \x0d\x0a\x87\x0a")
}

fn check_pixels(width: u32, height: u32, max_pixels: u64) -> Result<()> {
    if u64::from(width) * u64::from(height) > max_pixels {
        return Err(too_many_pixels());
    }
    Ok(())
}

pub(crate) struct DecodedImage {
    pub(crate) image: DynamicImage,
    pub(crate) icc_profile: Option<Vec<u8>>,
}

pub(crate) fn decode(bytes: &[u8], max_pixels: u64) -> Result<DynamicImage> {
    Ok(decode_with_icc(bytes, max_pixels)?.image)
}

pub(crate) fn decode_with_icc(bytes: &[u8], max_pixels: u64) -> Result<DecodedImage> {
    if is_jxl(bytes) {
        let mut decoder = jxl_oxide::integration::JxlDecoder::new(Cursor::new(bytes))?;
        let (width, height) = decoder.dimensions();
        check_pixels(width, height, max_pixels)?;
        decoder.set_limits(Limits::default())?;
        let icc_profile = decoder
            .icc_profile()
            .ok()
            .flatten()
            .filter(|p| !p.is_empty());
        return Ok(DecodedImage {
            image: DynamicImage::from_decoder(decoder)?,
            icc_profile,
        });
    }
    if image::guess_format(bytes)? != ImageFormat::Avif {
        // 浏览器显示原图时按 EXIF 方向转正，缩出来的 JPEG 不带 EXIF，要在这里转好。
        let mut decoder = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()?
            .into_decoder()?;
        let (width, height) = decoder.dimensions();
        check_pixels(width, height, max_pixels)?;
        let orientation = decoder.orientation()?;
        let icc_profile = decoder
            .icc_profile()
            .ok()
            .flatten()
            .filter(|p| !p.is_empty());
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        return Ok(DecodedImage { image, icc_profile });
    }
    // image 的内置 AVIF 解码器需要系统 dav1d；这里使用 Rust 解码器。
    macro_rules! convert {
        ($pixels:expr, $variant:ident) => {{
            let (pixels, width, height) = $pixels.into_contiguous_buf();
            check_pixels(width as u32, height as u32, max_pixels)?;
            let buffer = image::ImageBuffer::from_raw(
                width as u32,
                height as u32,
                bytemuck::cast_slice(&pixels).to_vec(),
            )
            .ok_or_else(|| Error::File("AVIF 解码结果与图片尺寸不符".into()))?;
            DynamicImage::$variant(buffer)
        }};
    }
    let image = match avif_decode::Decoder::from_avif(bytes)?.to_image()? {
        avif_decode::Image::Rgb8(pixels) => convert!(pixels, ImageRgb8),
        avif_decode::Image::Rgb16(pixels) => convert!(pixels, ImageRgb16),
        avif_decode::Image::Rgba8(pixels) => convert!(pixels, ImageRgba8),
        avif_decode::Image::Rgba16(pixels) => convert!(pixels, ImageRgba16),
        avif_decode::Image::Gray8(pixels) => convert!(pixels, ImageLuma8),
        avif_decode::Image::Gray16(pixels) => convert!(pixels, ImageLuma16),
    };
    Ok(DecodedImage {
        image,
        icc_profile: None,
    })
}

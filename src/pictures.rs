//! Making pictures smaller and changing their type.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::ops::free_path;
use crate::task::{Outcome, cannot_read, cannot_write, stem, write_file};

/// Types the picture tools can read.
pub const READABLE: [&str; 11] = ["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff", "heic", "heif", "avif"];

pub fn is_readable(path: &Path) -> bool {
    path.extension().is_some_and(|e| READABLE.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Only Windows can read these, with an extension that most computers already have.
fn needs_windows(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["heic", "heif", "avif"].iter().any(|w| e.eq_ignore_ascii_case(w)))
}

fn open_with_windows(path: &Path) -> windows::core::Result<DynamicImage> {
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode,
    };
    use windows::Storage::{FileAccessMode, StorageFile};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let file = StorageFile::GetFileFromPathAsync(&windows::core::HSTRING::from(path.as_os_str()))?.join()?;
    let decoder = BitmapDecoder::CreateAsync(&file.OpenAsync(FileAccessMode::Read)?.join()?)?.join()?;
    let pixels = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Straight,
            &BitmapTransform::new()?,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )?
        .join()?
        .DetachPixelData()?;
    let picture = image::RgbaImage::from_raw(decoder.OrientedPixelWidth()?, decoder.OrientedPixelHeight()?, pixels.to_vec());
    // A photo has no transparent parts, and without them it can become a JPG as it is.
    picture.map(|p| DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(p).to_rgb8())).ok_or_else(windows::core::Error::empty)
}

/// Reads a picture the right way up.
pub fn open(path: &Path) -> Outcome<DynamicImage> {
    if needs_windows(path) {
        return open_with_windows(path).map_err(|_| {
            cannot_read(path, "Windows belum punya HEIF Image Extensions dari Microsoft Store")
        });
    }
    let read = || -> image::ImageResult<DynamicImage> {
        let mut reader = ImageReader::open(path)?.with_guessed_format()?;
        let mut limits = Limits::default();
        limits.max_alloc = Some(1 << 30);
        reader.limits(limits);
        let mut decoder = reader.into_decoder()?;
        let orientation = decoder.orientation()?;
        let mut picture = DynamicImage::from_decoder(decoder)?;
        picture.apply_orientation(orientation);
        Ok(picture)
    };
    read().map_err(|e| cannot_read(path, e))
}

/// A photo that came over the network. Too large ones are refused.
pub fn from_bytes(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(300 << 20);
    reader.limits(limits);
    reader.decode().ok()
}

/// Width and height as shown, read from the start of the file only.
pub fn measures(path: &Path) -> Option<(u32, u32)> {
    if !is_readable(path) || needs_windows(path) {
        return None;
    }
    let mut decoder = ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    // A phone stores an upright photo lying down, with a note to turn it.
    use image::metadata::Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
    let turned = matches!(decoder.orientation().ok()?, Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH);
    Some(if turned { (height, width) } else { (width, height) })
}

pub fn fit(picture: DynamicImage, longest: u32) -> DynamicImage {
    if picture.width().max(picture.height()) <= longest {
        return picture;
    }
    picture.resize(longest, longest, image::imageops::FilterType::Triangle)
}

/// JPEG has no transparency, so see-through parts become white, like paper.
fn on_white(picture: DynamicImage) -> DynamicImage {
    if !picture.color().has_alpha() {
        return if picture.color().has_color() { picture.to_rgb8().into() } else { picture.to_luma8().into() };
    }
    let picture = picture.to_rgba8();
    image::RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
        let [r, g, b, a] = picture.get_pixel(x, y).0.map(u32::from);
        image::Rgb([r, g, b].map(|c| ((c * a + 255 * (255 - a)) / 255) as u8))
    })
    .into()
}

pub fn to_jpeg(picture: &DynamicImage, quality: u8) -> image::ImageResult<Vec<u8>> {
    let mut bytes = Vec::new();
    picture.write_with_encoder(JpegEncoder::new_with_quality(&mut bytes, quality))?;
    Ok(bytes)
}

/// How many colors the file itself has. `image` calls a four color JPEG (for printing
/// presses) a normal RGB one, so this reads the header.
pub fn jpeg_channels(bytes: &[u8]) -> Option<u8> {
    let mut at = 2;
    loop {
        let marker = *bytes.get(at + 1)?;
        if bytes[at] != 0xFF {
            return None;
        }
        if marker == 0xFF {
            at += 1; // padding
            continue;
        }
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            return bytes.get(at + 9).copied();
        }
        at += 2 + u16::from_be_bytes([*bytes.get(at + 2)?, *bytes.get(at + 3)?]) as usize;
    }
}

pub struct Jpeg {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub gray: bool,
}

/// A photo that is already a plain JPEG goes in as it is, without losing quality.
pub fn jpeg_for_pdf(path: &Path) -> Outcome<Jpeg> {
    let bytes = fs::read(path).map_err(|e| cannot_read(path, e))?;
    if image::guess_format(&bytes).is_ok_and(|f| f == ImageFormat::Jpeg)
        && let Ok(mut decoder) = image::codecs::jpeg::JpegDecoder::new(Cursor::new(&bytes))
        && decoder.orientation().is_ok_and(|o| o == Orientation::NoTransforms)
        && let Some(channels @ (1 | 3)) = jpeg_channels(&bytes)
    {
        let (width, height) = decoder.dimensions();
        return Ok(Jpeg { bytes, width, height, gray: channels == 1 });
    }
    let picture = on_white(open(path)?);
    let bytes = to_jpeg(&picture, 90).map_err(|e| cannot_read(path, e))?;
    let gray = !picture.color().has_color();
    Ok(Jpeg { bytes, width: picture.width(), height: picture.height(), gray })
}

/// Small enough for e-mail and chat. `None` if it would not get smaller.
pub fn shrink(path: &Path) -> Outcome<Option<PathBuf>> {
    let picture = on_white(fit(open(path)?, 1920));
    let bytes = to_jpeg(&picture, 80).map_err(|e| cannot_read(path, e))?;
    let before = fs::metadata(path).map_err(|e| cannot_read(path, e))?.len();
    if bytes.len() as u64 * 100 > before * 95 {
        return Ok(None);
    }
    let folder = path.parent().unwrap_or(Path::new(""));
    let target = free_path(folder, &format!("{} (kecil)", stem(path)), "jpg");
    write_file(&target, |out| out.write_all(&bytes).map_err(cannot_write)).map(Some)
}

/// A copy whose longest side is `longest` pixels. `None` when it is not bigger than that.
pub fn resize(path: &Path, longest: u32) -> Outcome<Option<PathBuf>> {
    let picture = open(path)?;
    if picture.width().max(picture.height()) <= longest {
        return Ok(None);
    }
    let small = fit(picture, longest);
    // Only a PNG can be transparent, so it stays one.
    let is_png = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let bytes = if is_png { to_png(&small) } else { to_jpeg(&on_white(small), 90) }.map_err(|e| cannot_read(path, e))?;
    let folder = path.parent().unwrap_or(Path::new(""));
    let target = free_path(folder, &format!("{} ({longest})", stem(path)), if is_png { "png" } else { "jpg" });
    write_file(&target, |out| out.write_all(&bytes).map_err(cannot_write)).map(Some)
}

fn to_png(picture: &DynamicImage) -> image::ImageResult<Vec<u8>> {
    let mut bytes = Cursor::new(Vec::new());
    picture.write_to(&mut bytes, ImageFormat::Png).map(|()| bytes.into_inner())
}

pub fn convert(path: &Path, as_png: bool) -> Outcome<PathBuf> {
    let picture = open(path)?;
    let bytes = if as_png { to_png(&picture) } else { to_jpeg(&on_white(picture), 90) }.map_err(|e| cannot_read(path, e))?;
    let folder = path.parent().unwrap_or(Path::new(""));
    let target = free_path(folder, &stem(path), if as_png { "png" } else { "jpg" });
    write_file(&target, |out| out.write_all(&bytes).map_err(cannot_write))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a photo as an iPhone does, and reads it. Needs the HEVC extension of Windows.
    #[test]
    #[ignore]
    fn iphone_photo() {
        use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapEncoder, BitmapPixelFormat};
        use windows::Storage::{FileAccessMode, StorageFile};
        let path = std::env::temp_dir().join(format!("laci-{}.heic", std::process::id()));
        fs::write(&path, "").unwrap();
        let file = StorageFile::GetFileFromPathAsync(&windows::core::HSTRING::from(path.as_os_str())).unwrap().join().unwrap();
        let stream = file.OpenAsync(FileAccessMode::ReadWrite).unwrap().join().unwrap();
        let encoder = BitmapEncoder::CreateAsync(BitmapEncoder::HeifEncoderId().unwrap(), &stream).unwrap().join().unwrap();
        let pixels: Vec<u8> = (0..640 * 480).flat_map(|_| [200, 40, 30, 255]).collect();
        encoder.SetPixelData(BitmapPixelFormat::Rgba8, BitmapAlphaMode::Ignore, 640, 480, 96.0, 96.0, &pixels).unwrap();
        encoder.FlushAsync().unwrap().join().unwrap();
        stream.Close().unwrap();
        let jpg = convert(&path, false).unwrap();
        let picture = image::open(&jpg).unwrap().to_rgb8();
        println!("{:?} {:?}", picture.dimensions(), picture.get_pixel(300, 200));
        assert_eq!(picture.dimensions(), (640, 480));
        assert!(picture.get_pixel(300, 200)[0] > 170 && picture.get_pixel(300, 200)[1] < 80);
        let _ = (fs::remove_file(path), fs::remove_file(jpg));
    }

    #[test]
    fn shrink_and_convert() {
        let root = std::env::temp_dir().join(format!("laci-gambar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let png = root.join("a.png");
        image::RgbaImage::from_fn(2400, 1200, |x, y| image::Rgba([x as u8, y as u8, (x * y) as u8, 0]))
            .save(&png)
            .unwrap();
        let small = image::open(shrink(&png).unwrap().unwrap()).unwrap().to_rgb8();
        assert_eq!(small.dimensions(), (1920, 960));
        assert!(small.get_pixel(900, 500).0.iter().all(|&c| c > 250), "transparent must become white");

        let half = resize(&png, 1200).unwrap().unwrap();
        assert_eq!((half.file_name().unwrap().to_str(), image::image_dimensions(&half).unwrap()), (Some("a (1200).png"), (1200, 600)));
        assert_eq!(image::open(&half).unwrap().to_rgba8().get_pixel(5, 5)[3], 0, "must stay transparent");
        assert!(resize(&png, 2400).unwrap().is_none());

        let jpg = convert(&png, false).unwrap();
        assert_eq!(image::image_dimensions(&jpg).unwrap(), (2400, 1200));
        assert_eq!(jpeg_channels(&fs::read(&jpg).unwrap()), Some(3));
        assert_eq!(jpeg_channels(&[0xFF, 0xD8, 0xFF, 0xC0, 0, 20, 8, 0, 9, 0, 9, 4]), Some(4));
        assert_eq!(jpeg_channels(b"\xFF\xD8\xFF"), None);
        assert_eq!(convert(&jpg, true).unwrap(), root.join("a (2).png"), "must not replace a.png");
        fs::write(root.join("palsu.jpg"), "bukan gambar").unwrap();
        assert!(shrink(&root.join("palsu.jpg")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}

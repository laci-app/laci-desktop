//! PDF tools. The result is always a new file beside the original.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use image::DynamicImage;
use lopdf::{Dictionary, Document, LoadOptions, Object, ObjectId, Stream, Writer, dictionary};
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{GUID, HSTRING};

use crate::ops::free_path;
use crate::pictures;
use crate::task::{Outcome, Progress, cannot_read, cannot_write, stem, write_file};

/// Images inside a PDF are made at most this wide or high when making it smaller.
/// That is about 200 dots per inch on A4, still sharp on paper.
const LONGEST_SIDE: u32 = 1700;
const QUALITY: u8 = 72;

fn load(path: &Path) -> Outcome<Document> {
    open(path, None)
}

pub fn open(path: &Path, password: Option<&str>) -> Outcome<Document> {
    let document = match password {
        Some(password) => open_locked(path, password),
        None => Document::load(path),
    };
    let document = document.map_err(|e| match e {
        lopdf::Error::InvalidPassword => locked(path),
        e => cannot_read(path, e),
    })?;
    if document.trailer.has(b"Encrypt") {
        return Err(locked(path));
    }
    Ok(document)
}

pub fn open_locked(path: &Path, password: &str) -> lopdf::Result<Document> {
    let mut bytes = fs::read(path)?;
    // Some programs write the lock into the trailer itself, where lopdf does not look for it.
    // An addition at the end, as PDF allows, has it as an object of its own.
    let mut trailer = Document::load_mem(&bytes)?.trailer;
    let start = bytes.windows(9).rposition(|w| w == b"startxref").map(|at| String::from_utf8_lossy(&bytes[at + 9..]).into_owned());
    if let (Ok(lock @ Object::Dictionary(_)), Some(start)) = (trailer.get(b"Encrypt").cloned(), start)
        && let (Ok(id), Some(Ok(previous))) = (trailer.get(b"Size").and_then(Object::as_i64), start.split_whitespace().next().map(str::parse::<i64>))
    {
        trailer.set("Encrypt", (id as u32, 0));
        trailer.set("Size", id + 1);
        trailer.set("Prev", previous);
        let object = bytes.len() + 1;
        write!(bytes, "\n{id} 0 obj\n")?;
        Writer::write_object(&mut bytes, &lock)?;
        let table = bytes.len() + 8;
        write!(bytes, "\nendobj\nxref\n{id} 1\n{object:010} 00000 n \ntrailer\n")?;
        Writer::write_object(&mut bytes, &Object::Dictionary(trailer))?;
        write!(bytes, "\nstartxref\n{table}\n%%EOF\n")?;
    }
    Document::load_mem_with_options(&bytes, LoadOptions::with_password(password))
}

fn locked(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    format!("{name} dikunci dengan kata sandi. Buka dulu dan simpan tanpa kata sandi.")
}

fn save(mut document: Document, target: &Path) -> Outcome<PathBuf> {
    write_file(target, |out| {
        document.save_modern(out).map_err(|e| format!("PDF tidak bisa disimpan. File aslinya tidak berubah. ({e})"))
    })
}

/// Looks a page property up, also in the page tree above it.
fn inherited(document: &Document, page: ObjectId, key: &[u8]) -> Option<Object> {
    let mut seen = HashSet::new();
    let mut id = page;
    while seen.insert(id) {
        let node = document.get_dictionary(id).ok()?;
        match node.get(key) {
            Ok(value) if !matches!(value, Object::Null) => return Some(value.clone()),
            _ => id = node.get(b"Parent").ok()?.as_reference().ok()?,
        }
    }
    None
}

/// Builds one PDF from the picked pages, in that order. A pick is (document, page from 0).
/// Merging, splitting, taking out and reordering are all this.
pub fn assemble(sources: Vec<Document>, picks: &[(usize, usize)]) -> Outcome<Document> {
    let mut out = Document::with_version("1.7");
    let mut pages: Vec<Vec<ObjectId>> = Vec::new();
    let mut first = None;
    for mut source in sources {
        for page in source.get_pages().into_values() {
            let found: Vec<_> = [&b"Resources"[..], b"MediaBox", b"CropBox", b"Rotate"]
                .into_iter()
                .filter_map(|key| Some((key, inherited(&source, page, key)?)))
                .collect();
            if let Ok(dictionary) = source.get_dictionary_mut(page) {
                for (key, value) in found {
                    dictionary.set(key, value);
                }
            }
        }
        source.renumber_objects_with(out.max_id + 1);
        out.max_id = source.max_id;
        first = first.or_else(|| source.catalog().ok().cloned());
        pages.push(source.get_pages().into_values().collect());
        out.objects.append(&mut source.objects);
    }

    let tree = out.new_object_id();
    let mut kids = Vec::new();
    let mut used = HashSet::new();
    for &(source, page) in picks {
        let Some(&id) = pages.get(source).and_then(|p| p.get(page)) else {
            return Err(format!("Halaman {} tidak ada.", page + 1));
        };
        // A page that is used twice needs an object of its own.
        let id = if used.insert(id) {
            id
        } else {
            let copy = out.get_object(id).cloned().map_err(|e| e.to_string())?;
            out.add_object(copy)
        };
        out.get_dictionary_mut(id).map_err(|e| e.to_string())?.set("Parent", tree);
        kids.push(Object::Reference(id));
    }
    // Without the first of these, layers that are switched off would show up. The others also
    // know what was on pages that are left out, so they stay only with all pages.
    let whole = pages.first().is_some_and(|p| p.iter().all(|id| used.contains(id)));
    let keep: &[&str] = if whole { &["OCProperties", "Lang", "AcroForm", "Outlines", "Names", "Dests"] } else { &["OCProperties", "Lang"] };
    let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => tree };
    for key in keep {
        if let Some(value) = first.as_ref().and_then(|f| f.get(key.as_bytes()).ok()) {
            catalog.set(*key, value.clone());
        }
    }
    // Links can still point at pages that were left out. Without this their content
    // would stay hidden in the new file.
    for id in pages.into_iter().flatten().filter(|id| !used.contains(id)) {
        out.objects.remove(&id);
    }
    let count = kids.len() as i64;
    out.set_object(tree, dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count });
    let catalog = out.add_object(catalog);
    out.trailer.set("Root", catalog);
    out.prune_objects();
    out.renumber_objects();
    out.compress();
    Ok(out)
}

pub fn page_count(path: &Path) -> Outcome<usize> {
    Ok(load(path)?.get_pages().len())
}

pub fn merge(files: &[PathBuf], progress: &Progress) -> Outcome<PathBuf> {
    let mut sources = Vec::new();
    for (i, file) in files.iter().enumerate() {
        progress.at(i as u64, files.len() as u64 + 1)?;
        sources.push(load(file)?);
    }
    let picks: Vec<_> = sources
        .iter()
        .enumerate()
        .flat_map(|(i, source)| (0..source.get_pages().len()).map(move |page| (i, page)))
        .collect();
    let folder = files[0].parent().unwrap_or(Path::new(""));
    let target = free_path(folder, &format!("{} (gabungan)", stem(&files[0])), "pdf");
    save(assemble(sources, &picks)?, &target)
}

/// One new PDF with the given pages (from 0), in that order.
pub fn take(file: &Path, pages: &[usize]) -> Outcome<PathBuf> {
    let picks: Vec<_> = pages.iter().map(|&page| (0, page)).collect();
    let folder = file.parent().unwrap_or(Path::new(""));
    let target = free_path(folder, &format!("{} (halaman pilihan)", stem(file)), "pdf");
    save(assemble(vec![load(file)?], &picks)?, &target)
}

/// Every page becomes its own file, together in a new folder.
pub fn split(file: &Path, progress: &Progress) -> Outcome<PathBuf> {
    let source = load(file)?;
    let count = source.get_pages().len();
    in_new_folder(file, "per halaman", |folder| {
        let digits = count.to_string().len();
        for page in 0..count {
            progress.at(page as u64, count as u64)?;
            let target = folder.join(format!("{} {:0digits$}.pdf", stem(file), page + 1));
            save(assemble(vec![source.clone()], &[(0, page)])?, &target)?;
        }
        Ok(())
    })
}

/// Makes a folder beside `file`. If `fill` fails, the folder goes away again.
fn in_new_folder(file: &Path, what: &str, fill: impl FnOnce(&Path) -> Outcome<()>) -> Outcome<PathBuf> {
    let parent = file.parent().unwrap_or(Path::new(""));
    let folder = free_path(parent, &format!("{} ({what})", stem(file)), "");
    fs::create_dir(&folder).map_err(cannot_write)?;
    match fill(&folder) {
        Ok(()) => Ok(folder),
        Err(error) => {
            let _ = fs::remove_dir_all(&folder);
            Err(error)
        }
    }
}

/// Returns `None` if the file cannot be made at least 5% smaller.
pub fn shrink(file: &Path, progress: &Progress) -> Outcome<Option<PathBuf>> {
    let mut document = load(file)?;
    let count = document.objects.len() as u64;
    for (i, object) in document.objects.values_mut().enumerate() {
        progress.at(i as u64, count)?;
        if let Object::Stream(stream) = object
            && stream.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Image")
        {
            shrink_image(stream);
        }
    }
    document.prune_objects();
    document.compress();
    let mut bytes = Vec::new();
    document.save_modern(&mut bytes).map_err(|e| e.to_string())?;
    let before = fs::metadata(file).map_err(|e| cannot_read(file, e))?.len();
    if bytes.len() as u64 * 100 > before * 95 {
        return Ok(None);
    }
    let folder = file.parent().unwrap_or(Path::new(""));
    let target = free_path(folder, &format!("{} (kecil)", stem(file)), "pdf");
    write_file(&target, |out| out.write_all(&bytes).map_err(cannot_write)).map(Some)
}

/// Leaves the image alone when its kind is not certain: a wrong guess ruins the page.
fn shrink_image(stream: &mut Stream) -> Option<()> {
    let number = |stream: &Stream, key: &[u8]| stream.dict.get(key).and_then(Object::as_i64).ok();
    if stream.content.len() < 30_000
        || stream.dict.has(b"Decode")
        || stream.dict.has(b"Mask")
        || number(stream, b"BitsPerComponent") != Some(8)
    {
        return None;
    }
    let (width, height) = (number(stream, b"Width")? as u32, number(stream, b"Height")? as u32);
    if width == 0 || height == 0 || width as u64 * height as u64 > 200_000_000 {
        return None;
    }
    let picture = match stream.filters().ok()?.as_slice() {
        // Four color JPEGs are for printing presses and would change color.
        [b"DCTDecode"] if matches!(pictures::jpeg_channels(&stream.content), Some(1 | 3)) => {
            image::load_from_memory_with_format(&stream.content, image::ImageFormat::Jpeg).ok()?
        }
        [b"FlateDecode"] => {
            let space = stream.dict.get(b"ColorSpace").and_then(Object::as_name).ok()?;
            let channels = if space == b"DeviceRGB" { 3 } else if space == b"DeviceGray" { 1 } else { return None };
            let size = width as usize * height as usize * channels;
            let raw = stream.decompressed_content_with_limit(size + 1).ok()?;
            if raw.len() != size {
                return None;
            }
            match channels {
                3 => DynamicImage::ImageRgb8(image::RgbImage::from_raw(width, height, raw)?),
                _ => DynamicImage::ImageLuma8(image::GrayImage::from_raw(width, height, raw)?),
            }
        }
        _ => return None,
    };
    if !matches!(picture, DynamicImage::ImageRgb8(_) | DynamicImage::ImageLuma8(_)) {
        return None;
    }
    let picture = pictures::fit(picture, LONGEST_SIDE);
    let bytes = pictures::to_jpeg(&picture, QUALITY).ok()?;
    if bytes.len() * 10 > stream.content.len() * 9 {
        return None;
    }
    stream.dict.set("Width", picture.width() as i64);
    stream.dict.set("Height", picture.height() as i64);
    stream.dict.set("Filter", "DCTDecode");
    stream.dict.remove(b"DecodeParms");
    stream.set_content(bytes);
    stream.allows_compression = false;
    Some(())
}

pub fn from_pictures(files: &[PathBuf], progress: &Progress) -> Outcome<PathBuf> {
    let folder = files[0].parent().unwrap_or(Path::new(""));
    pictures_into(files, &free_path(folder, &stem(&files[0]), "pdf"), progress)
}

pub fn pictures_into(files: &[PathBuf], target: &Path, progress: &Progress) -> Outcome<PathBuf> {
    save(pictures_document(files, progress)?, target)
}

/// One A4 page per picture, turned to fit the picture.
pub fn pictures_document(files: &[PathBuf], progress: &Progress) -> Outcome<Document> {
    let mut document = Document::with_version("1.7");
    let tree = document.new_object_id();
    let mut kids = Vec::new();
    for (i, file) in files.iter().enumerate() {
        progress.at(i as u64, files.len() as u64)?;
        let picture = pictures::jpeg_for_pdf(file)?;
        let (width, height) = (picture.width as f32, picture.height as f32);
        let (page_width, page_height) = if width > height { (842.0, 595.0) } else { (595.0f32, 842.0f32) };
        let scale = (page_width / width).min(page_height / height);
        let (w, h) = (width * scale, height * scale);
        let (x, y) = ((page_width - w) / 2.0, (page_height - h) / 2.0);
        let image = Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => picture.width as i64, "Height" => picture.height as i64,
                "ColorSpace" => if picture.gray { "DeviceGray" } else { "DeviceRGB" },
                "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            picture.bytes,
        )
        .with_compression(false);
        let image = document.add_object(image);
        let content = format!("q {w:.2} 0 0 {h:.2} {x:.2} {y:.2} cm /Gambar Do Q");
        let content = document.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => tree,
            "MediaBox" => vec![0.into(), 0.into(), page_width.into(), page_height.into()],
            "Contents" => content,
            "Resources" => dictionary! { "XObject" => dictionary! { "Gambar" => image } },
        });
        kids.push(Object::Reference(page));
    }
    let count = kids.len() as i64;
    document.set_object(tree, dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count });
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    document.trailer.set("Root", catalog);
    Ok(document)
}

/// What Windows answers when a password is missing or wrong.
pub const WRONG_PASSWORD: windows::core::HRESULT = windows::core::HRESULT(0x8007052Bu32 as i32);

/// Opens a file with the PDF reader that is part of Windows.
pub fn view(file: &Path, password: Option<&str>) -> windows::core::Result<PdfDocument> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(file.as_os_str()))?.join()?;
    match password {
        Some(password) => PdfDocument::LoadFromFileWithPasswordAsync(&file, &HSTRING::from(password))?.join(),
        None => PdfDocument::LoadFromFileAsync(&file)?.join(),
    }
}

/// One JPG per page.
pub fn to_pictures(file: &Path, progress: &Progress) -> Outcome<PathBuf> {
    let error = |e: windows::core::Error| cannot_read(file, e.message());
    let document = view(file, None).map_err(|e| if e.code() == WRONG_PASSWORD { locked(file) } else { error(e) })?;
    let count = document.PageCount().map_err(error)?;
    in_new_folder(file, "gambar", |folder| {
        let digits = count.to_string().len();
        for page in 0..count {
            progress.at(page as u64, count as u64)?;
            let bytes = draw_page(&document, page).map_err(error)?;
            let target = folder.join(format!("{} {:0digits$}.jpg", stem(file), page + 1));
            write_file(&target, |out| out.write_all(&bytes).map_err(cannot_write))?;
        }
        Ok(())
    })
}

fn draw_page(document: &PdfDocument, index: u32) -> windows::core::Result<Vec<u8>> {
    const JPEG_ENCODER: GUID = GUID::from_u128(0x1a34f5c1_4a5a_46dc_b644_1f4567e7a676);
    const DOTS_PER_INCH: f32 = 200.0;
    // The page size is in units of 1/96 inch.
    let width = document.GetPage(index)?.Size()?.Width / 96.0 * DOTS_PER_INCH;
    draw(document, index, width, JPEG_ENCODER)
}

/// Draws a page so many pixels wide.
pub fn draw(document: &PdfDocument, index: u32, width: f32, encoder: GUID) -> windows::core::Result<Vec<u8>> {
    let page = document.GetPage(index)?;
    let options = PdfPageRenderOptions::new()?;
    // The limit is for posters.
    options.SetDestinationWidth(width.clamp(1.0, 6000.0) as u32)?;
    options.SetBitmapEncoderId(encoder)?;
    let stream = InMemoryRandomAccessStream::new()?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)?.join()?;
    let mut bytes = vec![0; stream.Size()? as usize];
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(bytes.len() as u32)?.join()?;
    reader.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

/// Reads "1-3, 5, 9-7" as pages counted from 0. The order counts, so it also reorders.
pub fn parse_pages(text: &str, count: usize) -> Outcome<Vec<usize>> {
    let mut pages = Vec::new();
    for part in text.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let number = |text: &str| match text.trim().parse::<usize>() {
            Ok(n) if (1..=count).contains(&n) => Ok(n - 1),
            Ok(n) => Err(format!("Halaman {n} tidak ada. PDF ini punya {count} halaman.")),
            Err(_) => Err(format!("\"{part}\" bukan nomor halaman. Contoh: 1-3, 5, 8")),
        };
        match part.split_once('-') {
            None => pages.push(number(part)?),
            Some((from, to)) => match (number(from)?, number(to)?) {
                (from, to) if from <= to => pages.extend(from..=to),
                (from, to) => pages.extend((to..=from).rev()),
            },
        }
        if pages.len() > 10_000 {
            return Err("Terlalu banyak halaman.".into());
        }
    }
    if pages.is_empty() { Err("Tulis nomor halamannya. Contoh: 1-3, 5, 8".into()) } else { Ok(pages) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("laci-pdf-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// Page size and font are inherited from the page tree, as many real files do.
    fn sample(path: &Path, texts: &[&str]) {
        let mut d = Document::with_version("1.4");
        let tree = d.new_object_id();
        let font = d.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let ids: Vec<ObjectId> = texts.iter().map(|_| d.new_object_id()).collect();
        for (i, text) in texts.iter().enumerate() {
            let content = format!("BT /F1 40 Tf 60 400 Td ({text}) Tj ET");
            let content = d.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
            // Every page links to the last one.
            let link = d.add_object(dictionary! {
                "Type" => "Annot", "Subtype" => "Link", "Rect" => vec![0.into(), 0.into(), 9.into(), 9.into()],
                "Dest" => vec![Object::Reference(*ids.last().unwrap()), "Fit".into()],
            });
            d.set_object(ids[i], dictionary! {
                "Type" => "Page", "Parent" => tree, "Contents" => content, "Annots" => vec![link.into()],
            });
        }
        let kids: Vec<Object> = ids.iter().map(|&id| id.into()).collect();
        d.set_object(tree, dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => texts.len() as i64,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        });
        let catalog = d.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
        d.trailer.set("Root", catalog);
        d.save(path).unwrap();
    }

    fn texts(path: &Path) -> Vec<String> {
        let d = Document::load(path).unwrap();
        let count = d.get_pages().len() as u32;
        (1..=count).map(|n| d.extract_text(&[n]).unwrap().trim().to_owned()).collect()
    }

    #[test]
    fn merge_take_and_split() {
        let root = folder("susun");
        let (a, b) = (root.join("a.pdf"), root.join("b.pdf"));
        sample(&a, &["satu", "dua", "RAHASIA"]);
        sample(&b, &["empat"]);
        let before = fs::read(&a).unwrap();
        let progress = Progress::default();

        let merged = merge(&[a.clone(), b.clone()], &progress).unwrap();
        assert_eq!(texts(&merged), ["satu", "dua", "RAHASIA", "empat"]);
        assert_ne!(merge(&[a.clone(), b], &progress).unwrap(), merged, "overwrote an earlier result");

        let taken = take(&a, &[1, 0, 1]).unwrap();
        assert_eq!(texts(&taken), ["dua", "satu", "dua"]);
        let mut left = Document::load(&taken).unwrap();
        left.decompress();
        for object in left.objects.values() {
            if let Object::Stream(s) = object {
                assert!(!s.content.windows(7).any(|w| w == b"RAHASIA"), "a removed page is still inside");
            }
        }

        let parts = split(&a, &progress).unwrap();
        assert_eq!(texts(&parts.join("a 3.pdf")), ["RAHASIA"]);
        assert_eq!(fs::read_dir(parts).unwrap().count(), 3);
        assert_eq!(fs::read(&a).unwrap(), before, "the original changed");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pictures_to_pdf_and_back_and_smaller() {
        let root = folder("gambar");
        let photo = image::RgbImage::from_fn(3000, 2000, |x, y| {
            image::Rgb([(x * 7 + y * 3) as u8, (x / 12) as u8, (y / 8 + x * 5 % 37) as u8])
        });
        let (jpg, png) = (root.join("foto.jpg"), root.join("layar.png"));
        fs::write(&jpg, pictures::to_jpeg(&photo.clone().into(), 98).unwrap()).unwrap();
        image::RgbaImage::from_pixel(400, 900, image::Rgba([255, 0, 0, 128])).save(&png).unwrap();
        let progress = Progress::default();

        let pdf = from_pictures(&[jpg, png], &progress).unwrap();
        assert_eq!(page_count(&pdf).unwrap(), 2);
        let small = shrink(&pdf, &progress).unwrap().expect("smaller");
        assert!(fs::metadata(&small).unwrap().len() * 2 < fs::metadata(&pdf).unwrap().len());

        // Windows itself must be able to draw both, with the picture in the right place.
        for file in [&pdf, &small] {
            let pages = to_pictures(file, &progress).unwrap();
            let name = |n| pages.join(format!("{} {n}.jpg", stem(file)));
            let first = image::open(name(1)).unwrap();
            assert!(first.width() > first.height(), "landscape page");
            let second = image::open(name(2)).unwrap().to_rgb8();
            let [r, g, b] = second.get_pixel(second.width() / 2, second.height() / 2).0;
            assert!(r > 240 && (100..160).contains(&g) && (100..160).contains(&b), "{r} {g} {b}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancelling_and_broken_files_leave_nothing() {
        let root = folder("batal");
        let (a, broken) = (root.join("a.pdf"), root.join("rusak.pdf"));
        sample(&a, &["satu", "dua"]);
        fs::write(&broken, "bukan pdf").unwrap();
        let progress = Progress::default();
        progress.stop();
        assert!(split(&a, &progress).is_err());
        assert!(merge(&[a, broken.clone()], &Progress::default()).is_err());
        assert!(to_pictures(&broken, &Progress::default()).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn page_numbers() {
        assert_eq!(parse_pages("1-3, 5", 5).unwrap(), [0, 1, 2, 4]);
        assert_eq!(parse_pages("3-1;2", 5).unwrap(), [2, 1, 0, 1]);
        for bad in ["", "0", "6", "a", "1-", "-1", "1-9999999999999999999999"] {
            assert!(parse_pages(bad, 5).is_err(), "{bad}");
        }
    }
}

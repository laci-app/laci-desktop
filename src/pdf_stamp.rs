//! Text and pictures on top of PDF pages: how they look on screen, and how they get into
//! the new file. Both go through `stamp`, so what is seen is what is saved.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::{DynamicImage, RgbaImage, imageops};
use lopdf::content::Content;
use lopdf::encryption::crypt_filters::{Aes128CryptFilter, CryptFilter};
use lopdf::{Dictionary, Document, EncryptionState, EncryptionVersion, Object, ObjectId, Permissions, Stream, dictionary};
use windows::Data::Pdf::PdfDocument;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::GUID;

use crate::task::{Outcome, Progress, cannot_read, write_file};
use crate::{pdf, phone, pictures};

/// From one line to the next, and from the top of a line to its letters' feet.
pub const LINE: f32 = 1.2;
const FEET: f32 = 0.95;
/// Some letters stick out a little at the sides.
const SIDE: f32 = 0.05;

/// A PDF whose pages can be used. Pages hold on to it, so it goes away with the last of them.
pub struct Source {
    from: From,
    pub document: PdfDocument,
    /// Width and height of every page as it is shown, in points (1/72 inch).
    pub sizes: Vec<(f32, f32)>,
}

enum From {
    File(PathBuf, Option<String>),
    /// Made from a picture or an unusual file, only in memory.
    Bytes(Vec<u8>),
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

const UNKNOWN_LOCK: windows::core::HRESULT = windows::core::HRESULT(0x80048040u32 as i32);

/// Why a file cannot be opened.
pub enum Problem {
    /// It needs a password, or another one.
    Locked,
    Other(String),
}

impl Source {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, Problem> {
        let error = |e: windows::core::Error| match e.code() {
            pdf::WRONG_PASSWORD => Problem::Locked,
            _ => Problem::Other(cannot_read(path, e.message())),
        };
        if pictures::is_readable(path) {
            let made = pdf::pictures_document(&[path.to_owned()], &Progress::default()).map_err(Problem::Other)?;
            return Self::in_memory(made).map_err(|e| Problem::Other(cannot_read(path, e)));
        }
        let document = match pdf::view(path, password) {
            // Windows does not know the newest kind of password. The other reader does.
            Err(e) if e.code() == UNKNOWN_LOCK => {
                return match pdf::open_locked(path, password.unwrap_or_default()) {
                    Ok(document) if !document.trailer.has(b"Encrypt") => Self::in_memory(document).map_err(|e| Problem::Other(cannot_read(path, e))),
                    Ok(_) | Err(lopdf::Error::InvalidPassword) => Err(Problem::Locked),
                    Err(e) => Err(Problem::Other(cannot_read(path, e))),
                };
            }
            other => other.map_err(error)?,
        };
        let source = Self::new(From::File(path.to_owned(), password.map(str::to_owned)), document).map_err(error)?;
        // Better now than after an hour of work: the saving is done by another reader.
        let count = source.read().map_err(Problem::Other)?.get_pages().len();
        if count != source.sizes.len() || count == 0 {
            return Err(Problem::Other(cannot_read(path, "daftar halamannya rusak")));
        }
        Ok(source)
    }

    fn in_memory(mut document: Document) -> Outcome<Self> {
        let mut bytes = Vec::new();
        document.save_modern(&mut bytes).map_err(|e| e.to_string())?;
        let document = view_bytes(&bytes).map_err(|e| e.message())?;
        Self::new(From::Bytes(bytes), document).map_err(|e| e.message())
    }

    fn new(from: From, document: PdfDocument) -> windows::core::Result<Self> {
        let size = |i| document.GetPage(i)?.Size().map(|s| (s.Width * 0.75, s.Height * 0.75));
        let sizes = (0..document.PageCount()?).map(size).collect::<windows::core::Result<_>>()?;
        Ok(Self { from, document, sizes })
    }

    fn read(&self) -> Outcome<Document> {
        match &self.from {
            From::File(path, password) => pdf::open(path, password.as_deref()),
            From::Bytes(bytes) => Document::load_mem(bytes).map_err(|e| e.to_string()),
        }
    }
}

/// A picture to put on pages, such as a signature.
pub struct Stamp {
    plain: RgbaImage,
    /// The same without its white paper.
    clear: RgbaImage,
    /// Without see-through parts of its own.
    pub solid: bool,
    /// Mostly white, so probably ink on paper.
    pub on_paper: bool,
}

impl PartialEq for Stamp {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Stamp {
    pub fn open(path: &Path) -> Outcome<Self> {
        // Sharp on paper at 10 cm wide, and a phone photo of a signature stays small.
        let plain = fill_empty(pictures::fit(pictures::open(path)?, 1600).to_rgba8());
        let solid = plain.pixels().all(|p| p[3] == 255);
        let paper = paper(&plain);
        Ok(Self { clear: fill_empty(without_paper(&plain, paper)), plain, solid, on_paper: solid && paper > 190.0 })
    }

    fn picture(&self, clear: bool) -> &RgbaImage {
        if clear { &self.clear } else { &self.plain }
    }

    /// Height of a picture that is one wide.
    pub fn shape(&self) -> f32 {
        self.plain.height() as f32 / self.plain.width() as f32
    }
}

fn light(p: &image::Rgba<u8>) -> u8 {
    p[0].min(p[1]).min(p[2])
}

/// How light the paper is. Most of a signature is paper, so the middle one of all pixels is.
fn paper(picture: &RgbaImage) -> f32 {
    let mut count = [0u32; 256];
    picture.pixels().for_each(|p| count[light(p) as usize] += 1);
    let half = picture.width() * picture.height() / 2;
    let mut sum = 0;
    let middle = count.iter().position(|n| {
        sum += n;
        sum > half
    });
    middle.unwrap_or(255).max(128) as f32
}

/// Makes the paper around ink see-through. Works on photos too, where paper is light gray.
// ponytail: one brightness for the whole sheet; a hard shadow across it stays visible.
fn without_paper(picture: &RgbaImage, paper: f32) -> RgbaImage {
    let (none, full) = (paper * 0.88, paper * 0.55);
    let mut out = picture.clone();
    for p in out.pixels_mut() {
        let ink = ((none - light(p) as f32) / (none - full)).clamp(0.0, 1.0);
        for c in 0..3 {
            // Takes the paper out of the half covered edges, which would be a pale rim.
            p[c] = ((p[c] as f32 - (1.0 - ink) * paper) / ink.max(0.01)).clamp(0.0, 255.0) as u8;
        }
        p[3] = (p[3] as f32 * ink) as u8;
    }
    out
}

/// Gives see-through parts the color of the rest. Readers scale color and transparency
/// apart, so white in there would make thin ink pale.
fn fill_empty(mut picture: RgbaImage) -> RgbaImage {
    let mut sum = [0u64; 4];
    for p in picture.pixels() {
        (0..3).for_each(|c| sum[c] += p[c] as u64 * p[3] as u64);
        sum[3] += p[3] as u64;
    }
    let [r, g, b, all] = sum;
    let color = [r, g, b].map(|c| (c / all.max(1)) as u8);
    for p in picture.pixels_mut().filter(|p| p[3] == 0) {
        *p = image::Rgba([color[0], color[1], color[2], 0]);
    }
    picture
}

#[derive(Clone, PartialEq)]
pub enum What {
    Text { text: String, size: f32 },
    Picture { stamp: Arc<Stamp>, clear: bool },
}

impl What {
    /// Width and height that a text needs, in points. A picture can have any.
    pub fn text_size(&self) -> Option<(f32, f32)> {
        let What::Text { text, size } = self else { return None };
        let width = |line: &str| encode(line).0.iter().map(|&b| WIDTHS[b as usize - 32] as f32).sum::<f32>() / 1000.0;
        let widest = text.split('\n').map(width).fold(0.0, f32::max);
        Some(((widest + 2.0 * SIDE) * size, text.split('\n').count() as f32 * LINE * size))
    }
}

/// Something that the user put on a page. The place is where it is on the page as the
/// original file shows it, in points from the top left. Turning the page turns it along.
#[derive(Clone, PartialEq)]
pub struct Mark {
    pub what: What,
    /// x, y, width, height
    pub at: [f32; 4],
    /// Quarter turns to the right.
    pub turn: u8,
}

#[derive(Clone, PartialEq)]
pub struct Page {
    pub source: Arc<Source>,
    pub index: usize,
    /// Quarter turns to the right that the user added.
    pub turn: u8,
    pub marks: Vec<Mark>,
}

impl Page {
    /// Before the turns of the user.
    pub fn size(&self) -> (f32, f32) {
        self.source.sizes[self.index]
    }

    pub fn shown_size(&self) -> (f32, f32) {
        swap(self.size(), self.turn)
    }
}

fn swap((w, h): (f32, f32), turns: u8) -> (f32, f32) {
    if turns % 2 == 1 { (h, w) } else { (w, h) }
}

/// Where a box on a sheet is after the sheet was turned to the right.
pub fn turned(at: [f32; 4], sheet: (f32, f32), turns: u8) -> [f32; 4] {
    let ([x, y, w, h], (width, height)) = (at, sheet);
    match turns % 4 {
        0 => at,
        1 => [height - y - h, x, h, w],
        2 => [width - x - w, height - y - h, w, h],
        _ => [y, width - x - w, h, w],
    }
}

/// The same for drawing: turns a sheet whose top left corner is at 0, 0 and keeps the new
/// top left corner there. In a PDF y goes up, so everything on the sheet has a negative y.
fn turn_matrix(turns: u8, (w, h): (f32, f32)) -> String {
    match turns % 4 {
        0 => String::new(),
        1 => format!("0 -1 1 0 {h:.3} 0 cm "),
        2 => format!("-1 0 0 -1 {w:.3} {:.3} cm ", -h),
        _ => format!("0 1 -1 0 0 {:.3} cm ", -w),
    }
}

/// The letters of a PDF font without a file of its own, and what it does not have.
pub fn encode(text: &str) -> (Vec<u8>, Vec<char>) {
    const SPECIAL: &str = "€\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\0‘’“”•–—˜™š›œ\0žŸ";
    let (mut bytes, mut missing) = (Vec::new(), Vec::new());
    for c in text.chars() {
        match c {
            ' '..='~' | '\u{a0}'..='\u{ff}' => bytes.push(c as u8),
            '\t' => bytes.extend(b"    "),
            '\n' | '\r' | '\0' => {}
            _ => match SPECIAL.chars().position(|s| s == c) {
                Some(at) => bytes.push(0x80 + at as u8),
                None if missing.contains(&c) => {}
                None => missing.push(c),
            },
        }
    }
    (bytes, missing)
}

/// How wide the letters of Helvetica are, from the space on. The size is 1000.
#[rustfmt::skip]
const WIDTHS: [u16; 224] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, 0,
    556, 350, 222, 556, 333, 1000, 556, 556, 333, 1000, 667, 333, 1000, 350, 611, 350,
    350, 222, 222, 333, 333, 350, 556, 1000, 333, 1000, 500, 333, 944, 350, 500, 667,
    278, 333, 556, 556, 556, 556, 260, 556, 333, 737, 370, 556, 584, 333, 737, 552,
    400, 549, 333, 333, 333, 576, 537, 333, 333, 333, 365, 556, 834, 834, 834, 611,
    667, 667, 667, 667, 667, 667, 1000, 722, 667, 667, 667, 667, 278, 278, 278, 278,
    722, 722, 778, 778, 778, 778, 778, 584, 778, 722, 722, 722, 722, 667, 667, 611,
    556, 556, 556, 556, 556, 556, 889, 500, 556, 556, 556, 556, 278, 278, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 549, 611, 556, 556, 556, 556, 500, 556, 500,
];

/// Left, bottom, right and top of what is shown of a page.
fn shown_box(document: &Document, page: &Dictionary) -> [f32; 4] {
    let read = |key: &[u8]| -> Option<[f32; 4]> {
        let (_, value) = document.dereference(page.get(key).ok()?).ok()?;
        let number = |o: &Object| document.dereference(o).ok()?.1.as_float().ok();
        let [a, b, c, d] = value.as_array().ok()?.iter().map(number).collect::<Option<Vec<_>>>()?[..] else { return None };
        Some([a.min(c), b.min(d), a.max(c), b.max(d)]).filter(|b| b[2] > b[0] && b[3] > b[1])
    };
    let media = read(b"MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let crop = read(b"CropBox").unwrap_or(media);
    let both = [crop[0].max(media[0]), crop[1].max(media[1]), crop[2].min(media[2]), crop[3].min(media[3])];
    if both[2] > both[0] && both[3] > both[1] { both } else { media }
}

/// Quarter turns to the right that the page itself asks for.
fn own_turn(document: &Document, page: &Dictionary) -> u8 {
    let turn = page.get(b"Rotate").and_then(|r| document.dereference(r)).and_then(|r| r.1.as_float());
    ((turn.unwrap_or(0.0) / 90.0).round() as i32).rem_euclid(4) as u8
}

/// What has to come before and after the old content, so that nothing it leaves behind
/// (a moved origin, a clip, a text or hidden part without an end) reaches the marks.
fn close_off(content: &[u8]) -> (String, String) {
    let (mut depth, mut lowest, mut parts, mut text) = (0i32, 0, 0i32, false);
    // ponytail: what cannot be read ends the count; such a page is damaged anyway.
    for operation in Content::decode_iter(content).map_while(Result::ok) {
        match operation.operator.as_str() {
            "q" => depth += 1,
            "Q" => depth -= 1,
            "BT" => text = true,
            "ET" => text = false,
            "BMC" | "BDC" => parts += 1,
            "EMC" => parts = (parts - 1).max(0),
            _ => {}
        }
        lowest = lowest.min(depth);
    }
    let before = 1 - lowest;
    let end = if text { "ET\n" } else { "" };
    let after = format!("\n{end}{}{}", "EMC\n".repeat(parts as usize), "Q\n".repeat((before + depth) as usize));
    ("q\n".repeat(before as usize), after)
}

/// Pictures that are in the file already. The same signature on many pages is there once.
type Known = HashMap<(*const Stamp, bool), ObjectId>;

fn add_picture(document: &mut Document, picture: &RgbaImage) -> Outcome<ObjectId> {
    let (width, height) = (picture.width() as i64, picture.height() as i64);
    let base = |space: &str| dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => width, "Height" => height,
        "ColorSpace" => space, "BitsPerComponent" => 8,
    };
    if picture.pixels().all(|p| p[3] == 255) {
        let bytes = pictures::to_jpeg(&DynamicImage::ImageRgba8(picture.clone()).to_rgb8().into(), 92).map_err(|e| e.to_string())?;
        let mut dictionary = base("DeviceRGB");
        dictionary.set("Filter", "DCTDecode");
        return Ok(document.add_object(Stream::new(dictionary, bytes).with_compression(false)));
    }
    let mask = Stream::new(base("DeviceGray"), picture.pixels().map(|p| p[3]).collect());
    let mask = document.add_object(mask);
    let mut dictionary = base("DeviceRGB");
    dictionary.set("SMask", mask);
    let colors = picture.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
    Ok(document.add_object(Stream::new(dictionary, colors)))
}

/// Puts a name for `object` into a part of the resources that no name of the page uses yet.
fn name_in(resources: &mut Dictionary, document: &Document, part: &str, object: ObjectId) -> String {
    // A copy, because other pages may use the same resources.
    let old = resources.get(part.as_bytes()).and_then(|p| document.dereference(p)).and_then(|p| p.1.as_dict());
    let mut names = old.cloned().unwrap_or_default();
    let name = (1..).map(|n| format!("Laci{n}")).find(|n| !names.has(n.as_bytes())).expect("an unused number exists");
    names.set(name.as_str(), object);
    resources.set(part, names);
    name
}

fn stamp(document: &mut Document, id: ObjectId, marks: &[Mark], size: (f32, f32), known: &mut Known) -> Outcome<()> {
    let broken = |e: lopdf::Error| format!("Halaman ini rusak. File aslinya tidak berubah. ({e})");
    let page = document.get_dictionary(id).map_err(broken)?.clone();
    let [left, bottom, right, top] = shown_box(document, &page);
    let turn = own_turn(document, &page);
    // As shown, and in the units of the page, which are nearly always points.
    let shown = swap((right - left, top - bottom), turn);
    let scale = shown.0 / size.0;

    let resources = page.get(b"Resources").and_then(|r| document.dereference(r)).and_then(|r| r.1.as_dict());
    let mut resources = resources.cloned().unwrap_or_default();
    let mut font = None;
    // From here on 0, 0 is the top left corner of the page as it is shown.
    let mut ours = format!("q 1 0 0 1 {left:.3} {top:.3} cm {}{scale:.5} 0 0 {scale:.5} 0 0 cm\n", turn_matrix(4 - turn, shown));
    for mark in marks {
        let [x, y, w, h] = mark.at;
        let (w, h) = swap((w, h), mark.turn);
        ours += &format!("q 1 0 0 1 {x:.3} {:.3} cm {}", -y, turn_matrix(mark.turn, (w, h)));
        match &mark.what {
            What::Text { text, size } => {
                let font = font.get_or_insert_with(|| {
                    let font = document.add_object(dictionary! {
                        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
                    });
                    name_in(&mut resources, document, "Font", font)
                });
                ours += &format!("BT /{font} {size:.2} Tf 0 g\n");
                for (i, line) in text.split('\n').enumerate() {
                    let letters: String = encode(line).0.iter().map(|b| format!("{b:02x}")).collect();
                    ours += &format!("1 0 0 1 {:.3} {:.3} Tm <{letters}> Tj\n", SIDE * size, -(i as f32 * LINE + FEET) * size);
                }
                ours += "ET Q\n";
            }
            What::Picture { stamp, clear } => {
                let key = (Arc::as_ptr(stamp), *clear);
                let object = match known.get(&key) {
                    Some(&object) => object,
                    None => add_picture(document, stamp.picture(*clear))?,
                };
                known.insert(key, object);
                let name = name_in(&mut resources, document, "XObject", object);
                ours += &format!("{w:.3} 0 0 {h:.3} 0 {:.3} cm /{name} Do Q\n", -h);
            }
        }
    }
    ours += "Q\n";

    // The old content stays as it is, because other pages may use it too.
    let old = document.get_page_contents(id);
    let (before, after) = close_off(&document.get_page_content(id));
    let mut add = |text: String| Object::Reference(document.add_object(Stream::new(Dictionary::new(), text.into_bytes())));
    let mut contents = vec![add(before)];
    contents.extend(old.into_iter().map(Object::Reference));
    contents.push(add(after + &ours));
    let page = document.get_dictionary_mut(id).map_err(broken)?;
    page.set("Contents", contents);
    page.set("Resources", resources);
    Ok(())
}

/// Writes the pages in their order to a new file. `main` is the file that is edited.
pub fn write(main: &Arc<Source>, pages: &[Page], password: Option<&str>, target: &Path, progress: &Progress) -> Outcome<PathBuf> {
    let mut sources: Vec<&Arc<Source>> = pages.iter().map(|p| &p.source).filter(|s| *s == main).take(1).collect();
    let mut picks = Vec::new();
    for page in pages {
        let at = sources.iter().position(|s| **s == page.source).unwrap_or_else(|| {
            sources.push(&page.source);
            sources.len() - 1
        });
        picks.push((at, page.index));
    }
    progress.at(1, 100)?;
    let documents = sources.iter().map(|s| s.read()).collect::<Outcome<Vec<_>>>()?;
    progress.at(30, 100)?;
    let mut document = pdf::assemble(documents, &picks)?;
    let ids: Vec<ObjectId> = document.page_iter().collect();
    if ids.len() != pages.len() {
        return Err("Daftar halaman PDF ini rusak. File aslinya tidak berubah.".into());
    }
    let mut known = Known::new();
    for (i, (page, id)) in pages.iter().zip(ids).enumerate() {
        progress.at(60 + 30 * i as u64 / pages.len() as u64, 100)?;
        if !page.marks.is_empty() {
            stamp(&mut document, id, &page.marks, page.size(), &mut known)?;
        }
        if page.turn > 0 {
            let error = |e: lopdf::Error| e.to_string();
            let turn = own_turn(&document, document.get_dictionary(id).map_err(error)?) + page.turn;
            document.get_dictionary_mut(id).map_err(error)?.set("Rotate", i64::from(turn % 4) * 90);
        }
    }
    document.compress();
    progress.at(90, 100)?;
    let failed = |e: &dyn std::fmt::Display| format!("PDF tidak bisa disimpan. File aslinya tidak berubah. ({e})");
    if let Some(password) = password {
        lock(&mut document, password).map_err(|e| failed(&e))?;
    }
    // Without a password this packs more, and with one it does the same as `save_to`.
    write_file(target, |out| document.save_modern(out).map_err(|e| failed(&e)))
}

/// AES with 128 bits. PDF also has 256, but the reader in Windows cannot open that, and
/// neither can older ones.
fn lock(document: &mut Document, password: &str) -> Result<(), String> {
    let mut id = [0u8; 16];
    phone::random(&mut id)?;
    // The key depends on it.
    let id = Object::String(id.to_vec(), lopdf::StringFormat::Hexadecimal);
    document.trailer.set("ID", vec![id.clone(), id]);
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes128CryptFilter);
    let name = b"StdCF".to_vec();
    let state = EncryptionState::try_from(EncryptionVersion::V4 {
        document,
        encrypt_metadata: true,
        crypt_filters: [(name.clone(), filter)].into(),
        stream_filter: name.clone(),
        string_filter: name,
        owner_password: password,
        user_password: password,
        permissions: Permissions::all(),
    });
    document.encrypt(&state.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

pub fn view_bytes(bytes: &[u8]) -> windows::core::Result<PdfDocument> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    PdfDocument::LoadFromStreamAsync(&stream)?.join()
}

fn draw(document: &PdfDocument, index: usize, width: u32) -> Option<RgbaImage> {
    const BMP_ENCODER: GUID = GUID::from_u128(0x69be8bb4_d66d_47c8_865a_ed1589433782);
    let bytes = pdf::draw(document, index as u32, width as f32, BMP_ENCODER).ok()?;
    Some(image::load_from_memory_with_format(&bytes, image::ImageFormat::Bmp).ok()?.to_rgba8())
}

fn turn_picture(picture: RgbaImage, turns: u8) -> RgbaImage {
    match turns % 4 {
        0 => picture,
        1 => imageops::rotate90(&picture),
        2 => imageops::rotate180(&picture),
        _ => imageops::rotate270(&picture),
    }
}

/// A mark alone, as it is on the page, so many pixels wide and high.
pub fn draw_mark(what: &What, turn: u8, width: u32, height: u32) -> Option<RgbaImage> {
    let (w, h) = if turn % 2 == 1 { (height, width) } else { (width, height) };
    let (w, h) = (w.clamp(1, 4000), h.clamp(1, 4000));
    let picture = match what {
        What::Picture { stamp, clear } => imageops::resize(stamp.picture(*clear), w, h, imageops::FilterType::Triangle),
        What::Text { .. } => {
            // A page of just this text, drawn by the same reader as the pages.
            let size = what.text_size()?;
            let mut document = Document::with_version("1.7");
            let page = document.add_object(dictionary! {
                "Type" => "Page", "MediaBox" => vec![0.into(), 0.into(), size.0.into(), size.1.into()],
            });
            let tree = document.add_object(dictionary! { "Type" => "Pages", "Kids" => vec![Object::from(page)], "Count" => 1 });
            document.get_dictionary_mut(page).ok()?.set("Parent", tree);
            let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
            document.trailer.set("Root", catalog);
            let mark = Mark { what: what.clone(), at: [0.0, 0.0, size.0, size.1], turn: 0 };
            stamp(&mut document, page, &[mark], size, &mut Known::new()).ok()?;
            let mut bytes = Vec::new();
            document.save_to(&mut bytes).ok()?;
            let mut picture = draw(&view_bytes(&bytes).ok()?, 0, w)?;
            // Black on white becomes black on nothing.
            picture.pixels_mut().for_each(|p| *p = image::Rgba([0, 0, 0, 255 - p[1]]));
            picture
        }
    };
    Some(turn_picture(picture, turn))
}

/// A page as it will be, so many pixels wide. The marks can be left out.
pub fn draw_page(page: &Page, width: u32, marks: bool) -> Option<RgbaImage> {
    let (w, h) = page.size();
    let width = if page.turn % 2 == 1 { (width as f32 * w / h).round() as u32 } else { width };
    let mut picture = draw(&page.source.document, page.index, width.max(1))?;
    let scale = picture.width() as f32 / w;
    for mark in page.marks.iter().filter(|_| marks) {
        let [x, y, w, h] = mark.at.map(|v| (v * scale).round());
        if let Some(mark) = draw_mark(&mark.what, mark.turn, w as u32, h as u32) {
            imageops::overlay(&mut picture, &mark, x as i64, y as i64);
        }
    }
    Some(turn_picture(picture, page.turn))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const A4: (f32, f32) = (595.0, 842.0);

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("laci-stempel-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// Four pages, all with the same content and resources objects. The content leaves a
    /// moved and clipped origin, an unfinished text and one Q too many. The pages are turned,
    /// and their boxes do not start at 0. Page 1 has everything from the page tree.
    fn hard(path: &Path) {
        let mut d = Document::with_version("1.4");
        let tree = d.new_object_id();
        let font = d.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let resources = d.add_object(dictionary! { "Font" => dictionary! { "Laci1" => font } });
        let content = b"0 1 0 rg 300 300 40 20 re f Q 0.5 0 0 0.5 90 90 cm q 0 0 9 9 re W n BT /Laci1 9 Tf 5 Tr".to_vec();
        let content = d.add_object(Stream::new(Dictionary::new(), content));
        let numbers = |n: [i64; 4]| n.map(Object::from).to_vec();
        let mut kids = Vec::new();
        for (turn, crop) in [(0, None), (90, None), (180, Some([50, 100, 450, 700])), (-90, Some([-60, -20, 440, 700]))] {
            let mut page = dictionary! { "Type" => "Page", "Parent" => tree, "Contents" => content };
            if turn != 0 {
                page.set("Rotate", turn);
            }
            if let Some(crop) = crop {
                page.set("MediaBox", numbers([-100, -50, 500, 750]));
                page.set("CropBox", numbers(crop));
            }
            kids.push(Object::from(d.add_object(page)));
        }
        d.set_object(tree, dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => 4, "MediaBox" => numbers([0, 0, 595, 842]), "Resources" => resources,
        });
        let catalog = d.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
        d.trailer.set("Root", catalog);
        d.save(path).unwrap();
    }

    fn open(path: &Path, password: Option<&str>) -> Arc<Source> {
        match Source::open(path, password) {
            Ok(source) => Arc::new(source),
            Err(Problem::Locked) => panic!("locked"),
            Err(Problem::Other(error)) => panic!("{error}"),
        }
    }

    fn pages(source: &Arc<Source>) -> Vec<Page> {
        (0..source.sizes.len()).map(|index| Page { source: source.clone(), index, turn: 0, marks: Vec::new() }).collect()
    }

    fn rounded(source: &Source) -> Vec<(f32, f32)> {
        source.sizes.iter().map(|s| (s.0.round(), s.1.round())).collect()
    }

    /// Red at the left, blue at the right, and see-through at the bottom.
    fn flag(root: &Path) -> Arc<Stamp> {
        let path = root.join("bendera.png");
        let picture = RgbaImage::from_fn(60, 40, |x, y| match (x < 30, y < 20) {
            (true, true) => image::Rgba([255, 0, 0, 255]),
            (false, true) => image::Rgba([0, 0, 255, 255]),
            _ => image::Rgba([0, 0, 0, 0]),
        });
        picture.save(&path).unwrap();
        Arc::new(Stamp::open(&path).unwrap())
    }

    fn color(picture: &RgbaImage, x: f32, y: f32) -> char {
        match picture.get_pixel(x as u32, y as u32).0 {
            [200..=255, 0..60, 0..60, _] => 'r',
            [0..60, 0..60, 200..=255, _] => 'b',
            [0..60, 200..=255, 0..60, _] => 'g',
            [240..=255, 240..=255, 240..=255, _] => '-',
            _ => '?',
        }
    }

    fn difference(a: &RgbaImage, b: &RgbaImage) -> f32 {
        assert_eq!(a.dimensions(), b.dimensions());
        let sum: u64 = a.as_raw().iter().zip(b.as_raw()).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        sum as f32 / a.as_raw().len() as f32
    }

    #[test]
    fn marks_land_where_they_are_on_screen() {
        let root = folder("tempat");
        let path = root.join("sulit.pdf");
        hard(&path);
        let before = fs::read(&path).unwrap();
        let source = open(&path, None);
        assert_eq!(rounded(&source), [A4, (842.0, 595.0), (400.0, 600.0), (720.0, 500.0)]);
        let stamp = flag(&root);
        for extra in 0..4 {
            let mut pages = pages(&source);
            for (i, page) in pages.iter_mut().enumerate() {
                page.turn = extra;
                let picture = What::Picture { stamp: stamp.clone(), clear: false };
                page.marks.push(Mark { what: picture.clone(), at: [30.0, 60.0, 60.0, 40.0], turn: 0 });
                page.marks.push(Mark { what: picture, at: [130.0, 60.0, 40.0, 60.0], turn: 1 });
                let text = What::Text { text: "Hormat kami,\n“Café” – é".into(), size: 14.0 };
                let (w, h) = text.text_size().unwrap();
                let (at, turn) = if i % 2 == 0 { ([200.0, 200.0, w, h], 0) } else { ([200.0, 200.0, h, w], 3) };
                page.marks.push(Mark { what: text, at, turn });
            }
            let made = write(&source, &pages, None, &root.join(format!("jadi {extra}.pdf")), &Progress::default()).unwrap();
            let saved = open(&made, None);
            for (page, new) in pages.iter().zip(super::tests::pages(&saved)) {
                let (w, h) = page.shown_size();
                assert!((new.size().0 - w).abs() + (new.size().1 - h).abs() < 0.01);
                let after = draw_page(&new, w as u32, false).unwrap();
                let look = |x: f32, y: f32| {
                    let [x, y, ..] = turned([x, y, 0.0, 0.0], page.size(), extra);
                    color(&after, x, y)
                };
                // Upright, then the one that was turned to the right: its left is on top.
                let seen: String = [(45.0, 70.0), (75.0, 70.0), (45.0, 90.0), (25.0, 70.0), (95.0, 70.0), (45.0, 55.0)].map(|(x, y)| look(x, y)).iter().collect();
                assert_eq!(seen, "rb----", "page {} turned {extra}", page.index);
                let seen: String = [(160.0, 75.0), (160.0, 105.0), (140.0, 75.0)].map(|(x, y)| look(x, y)).iter().collect();
                assert_eq!(seen, "rb-", "page {} turned {extra}", page.index);
                // The rest too, the text above all.
                let screen = draw_page(page, w as u32, true).unwrap();
                let off = difference(&screen, &after);
                assert!(off < 0.35, "page {} turned {extra}: {off}", page.index);
                let bare = draw_page(&Page { marks: Vec::new(), ..page.clone() }, w as u32, true).unwrap();
                assert!(difference(&bare, &after) > off * 3.0);
            }
        }
        assert_eq!(fs::read(&path).unwrap(), before, "the original changed");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn other_pages_stay_and_files_mix() {
        let root = folder("campur");
        let path = root.join("sulit.pdf");
        hard(&path);
        let photo = root.join("foto.jpg");
        image::RgbImage::from_pixel(80, 40, image::Rgb([0, 0, 255])).save(&photo).unwrap();
        let (source, photo) = (open(&path, None), open(&photo, None));
        let mut wanted = pages(&source);
        let what = What::Picture { stamp: flag(&root), clear: false };
        wanted[1].marks.push(Mark { what, at: [30.0, 60.0, 60.0, 40.0], turn: 0 });
        wanted.swap(0, 1);
        wanted.insert(1, pages(&photo).remove(0));
        wanted.remove(3);
        let made = write(&source, &wanted, None, &root.join("jadi.pdf"), &Progress::default()).unwrap();
        let saved = open(&made, None);
        assert_eq!(rounded(&saved), [(842.0, 595.0), (842.0, 595.0), A4, (720.0, 500.0)]);
        let new = pages(&saved);
        assert_eq!(color(&draw_page(&new[0], 842, false).unwrap(), 45.0, 70.0), 'r');
        assert_eq!(color(&draw_page(&new[1], 842, false).unwrap(), 400.0, 300.0), 'b');
        for (new, old) in [(2, 0), (3, 3)] {
            let width = saved.sizes[new].0 as u32;
            let (a, b) = (draw_page(&pages(&saved)[new], width, false).unwrap(), draw_page(&pages(&source)[old], width, false).unwrap());
            assert!(difference(&a, &b) < 0.01, "page {new} changed");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn password_is_needed_and_enough() {
        let root = folder("sandi");
        let path = root.join("sulit.pdf");
        hard(&path);
        let source = open(&path, None);
        for password in ["rahasia 123", "kopi é"] {
            let made = write(&source, &pages(&source), Some(password), &root.join(format!("{password}.pdf")), &Progress::default()).unwrap();
            for wrong in [None, Some("salah"), Some("")] {
                match Source::open(&made, wrong) {
                    Err(Problem::Locked) => {}
                    Err(Problem::Other(error)) => panic!("{wrong:?}: {error}"),
                    Ok(_) => panic!("{wrong:?} opens it"),
                }
            }
            let locked = open(&made, Some(password));
            assert_eq!(color(&draw_page(&pages(&locked)[0], 595, false).unwrap(), 310.0, 842.0 - 310.0), 'g');
            // A lock that is written into the trailer itself, as some programs do.
            let mut other = pdf::assemble(vec![source.read().unwrap()], &[(0, 0)]).unwrap();
            lock(&mut other, password).unwrap();
            let id = other.trailer.get(b"Encrypt").unwrap().as_reference().unwrap();
            let lock = other.objects.remove(&id).unwrap();
            other.trailer.set("Encrypt", lock);
            let path = root.join("lain.pdf");
            other.save(&path).unwrap();
            assert_eq!(open(&path, Some(password)).sizes.len(), 1);
            assert!(matches!(Source::open(&path, Some("salah")), Err(Problem::Locked)));
            // And back to a file without one.
            let free = write(&locked, &pages(&locked), None, &root.join(format!("{password} bebas.pdf")), &Progress::default()).unwrap();
            open(&free, None);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn letters() {
        assert_eq!(encode("a€–“é\tŸ"), (vec![b'a', 0x80, 0x96, 0x93, 0xe9, 32, 32, 32, 32, 0x9f], vec![]));
        assert_eq!(encode("1 → 你你\n"), (vec![b'1', b' ', b' '], vec!['→', '你']));
        let text = What::Text { text: "WWW\ni".into(), size: 10.0 };
        assert_eq!(text.text_size().unwrap(), (28.32 + 1.0, 24.0));
    }

    #[test]
    fn paper_goes_and_ink_stays() {
        let root = folder("kertas");
        let path = root.join("ttd.png");
        image::RgbImage::from_fn(100, 50, |x, y| {
            // Gray paper that is a little darker at one side, with a blue line.
            if (20..24).contains(&y) { image::Rgb([20, 30, 140]) } else { image::Rgb([225 - (x / 10) as u8, 222, 215]) }
        }).save(&path).unwrap();
        let stamp = Stamp::open(&path).unwrap();
        assert!(stamp.solid && stamp.on_paper);
        assert!(stamp.clear.enumerate_pixels().all(|(_, y, p)| p[3] == if (20..24).contains(&y) { 255 } else { 0 }));
        assert_eq!(stamp.clear.get_pixel(5, 21).0, [20, 30, 140, 255]);
        assert_eq!(stamp.clear.get_pixel(5, 5).0, [20, 30, 140, 0]);
        fs::remove_dir_all(root).unwrap();
    }
}

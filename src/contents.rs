//! Looking for words inside of documents.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use zip::ZipArchive;

use crate::cleanup::{entry, files_below, is_on_disk};
use crate::entry::Entry;
use crate::task::{Outcome, Progress};

/// Bigger ones are skipped, and no part of a document may unpack to more than this.
const MAX_BYTES: u64 = 64 << 20;

const PLAIN: [&str; 9] = ["txt", "csv", "md", "log", "json", "xml", "html", "htm", "ini"];
const PACKED: [&str; 5] = ["docx", "docm", "xlsx", "xlsm", "pptx"];

/// All files below `root` whose text has every word. Also counts the ones that could
/// not be read, because "nothing found" must not hide them.
pub fn find(root: &Path, words: &str, progress: &Progress) -> Outcome<(Vec<Entry>, usize)> {
    let words: Vec<String> = words.split_whitespace().map(str::to_lowercase).collect();
    let mut all = Vec::new();
    files_below(root, progress, |path, meta| {
        if is_on_disk(&meta) && is_readable(&path) {
            all.push(entry(path, &meta));
        }
    })?;
    let total = all.len() as u64;
    let (mut found, mut unread) = (Vec::new(), 0);
    for (i, file) in all.into_iter().enumerate() {
        progress.at(i as u64, total)?;
        // A broken PDF can make its reader panic. The others still count.
        let text = std::panic::catch_unwind(|| text_of(&file.path)).ok().flatten();
        match text.filter(|_| file.size <= MAX_BYTES) {
            Some(text) => {
                let text = text.to_lowercase();
                if words.iter().all(|w| text.contains(w)) {
                    found.push(file);
                }
            }
            None => unread += 1,
        }
    }
    Ok((found, unread))
}

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn is_readable(path: &Path) -> bool {
    let end = extension(path);
    end == "pdf" || PLAIN.contains(&end.as_str()) || PACKED.contains(&end.as_str())
}

fn text_of(path: &Path) -> Option<String> {
    if path.metadata().ok()?.len() > MAX_BYTES {
        return None;
    }
    let end = extension(path);
    if end == "pdf" {
        let document = lopdf::Document::load(path).ok()?;
        let pages: Vec<u32> = document.get_pages().into_keys().collect();
        return document.extract_text(&pages).ok();
    }
    if PLAIN.contains(&end.as_str()) {
        return Some(decode(&fs::read(path).ok()?));
    }
    let mut zip = ZipArchive::new(File::open(path).ok()?).ok()?;
    let mut text = String::new();
    for i in 0..zip.len() {
        let part = zip.by_index(i).ok()?;
        let name = part.name().ok()?.into_owned();
        let wanted = name.starts_with("word/") || name.starts_with("ppt/slides/") || name == "xl/sharedStrings.xml" || name.starts_with("xl/worksheets/");
        if wanted && name.ends_with(".xml") {
            let mut xml = Vec::new();
            part.take(MAX_BYTES).read_to_end(&mut xml).ok()?;
            strip(&String::from_utf8_lossy(&xml), &mut text);
        }
    }
    Some(text)
}

/// The beginning of a text file, for the pane at the right.
pub fn beginning(path: &Path) -> Option<String> {
    if !PLAIN.contains(&extension(path).as_str()) {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(1200).read_to_end(&mut bytes).ok()?;
    let text = decode(&bytes);
    // A letter that was cut in half.
    Some(text.trim_end_matches('\u{fffd}').trim_end().to_owned())
}

fn decode(bytes: &[u8]) -> String {
    let wide = |rest: &[u8], make: fn([u8; 2]) -> u16| {
        let letters: Vec<u16> = rest.chunks_exact(2).map(|b| make([b[0], b[1]])).collect();
        String::from_utf16_lossy(&letters)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => wide(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// The text between the tags. Word cuts words into pieces, so only the end of a
/// paragraph or a cell separates them.
fn strip(xml: &str, out: &mut String) {
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        push_text(&rest[..start], out);
        let Some(length) = rest[start..].find('>') else { return };
        let tag = rest[start + 1..start + length].trim_end_matches('/');
        let name = tag.split_whitespace().next().unwrap_or_default();
        if matches!(name, "/w:p" | "/a:p" | "/si" | "/c" | "w:tab" | "w:br" | "a:br") {
            out.push(' ');
        }
        rest = &rest[start + length + 1..];
    }
    push_text(rest, out);
}

fn push_text(text: &str, out: &mut String) {
    if text.contains('&') {
        let text = text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
        out.push_str(&text.replace("&amp;", "&"));
    } else {
        out.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn finds_words_in_documents() {
        let root = std::env::temp_dir().join(format!("laci-isi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("dalam")).unwrap();
        fs::write(root.join("a.txt"), "Rapat anggaran, Jumat").unwrap();
        let wide: Vec<u8> = [0xfeff].into_iter().chain("ANGGARAN rapat".encode_utf16()).flat_map(u16::to_le_bytes).collect();
        fs::write(root.join("dalam/b.csv"), wide).unwrap();
        fs::write(root.join("anggaran rapat.jpg"), "only the name").unwrap();
        fs::write(root.join("rusak.pdf"), "%PDF-1.4 rusak").unwrap();
        let mut zip = zip::ZipWriter::new(File::create(root.join("c.docx")).unwrap());
        zip.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
        zip.write_all(b"<w:p a=\"rapat\"><w:t>Angg</w:t><w:t>aran R&amp;D</w:t></w:p><w:p><w:t>selesai</w:t></w:p>").unwrap();
        zip.finish().unwrap();

        let names = |words: &str| {
            let (found, unread) = find(&root, words, &Progress::default()).unwrap();
            assert_eq!(unread, 1);
            let mut names: Vec<_> = found.into_iter().map(|e| e.name).collect();
            names.sort();
            names
        };
        assert_eq!(names("anggaran"), ["a.txt", "b.csv", "c.docx"]);
        assert_eq!(names("rapat ANGGARAN"), ["a.txt", "b.csv"], "attributes are no text");
        assert_eq!(names("r&d selesai"), ["c.docx"]);
        assert_eq!(beginning(&root.join("a.txt")).unwrap(), "Rapat anggaran, Jumat");
        fs::remove_dir_all(root).unwrap();
    }
}

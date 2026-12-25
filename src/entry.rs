//! Reading one folder.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{fs, io};

#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy {
    Name,
    Modified,
    Size,
    Kind,
    Created,
}

/// What people call a type of file. The order is the order of the filter buttons.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Group {
    Folder,
    Word,
    Excel,
    Pdf,
    Slides,
    Text,
    Picture,
    Video,
    Music,
    Archive,
    App,
    Other,
}

const EXTENSIONS: [(Group, &[&str]); 10] = [
    (Group::Word, &["doc", "docx", "docm", "rtf", "odt"]),
    (Group::Excel, &["xls", "xlsx", "xlsm", "xlsb", "csv", "ods"]),
    (Group::Pdf, &["pdf"]),
    (Group::Slides, &["ppt", "pptx", "ppsx", "odp"]),
    (Group::Text, &["txt"]),
    (Group::Picture, &["jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "svg", "avif"]),
    (Group::Video, &["mp4", "mov", "mkv", "avi", "webm", "wmv", "3gp"]),
    (Group::Music, &["mp3", "wav", "m4a", "flac", "ogg", "aac", "wma", "opus"]),
    (Group::Archive, &["zip", "rar", "7z", "tar", "gz", "iso"]),
    (Group::App, &["exe", "msi", "apk", "msix", "appx"]),
];

impl Group {
    pub fn of(name: &str, is_dir: bool) -> Self {
        if is_dir {
            return Group::Folder;
        }
        let end = extension(name);
        EXTENSIONS.iter().find(|(_, list)| list.contains(&end.as_str())).map_or(Group::Other, |g| g.0)
    }

    /// The line icon in the list.
    pub fn icon(self) -> &'static str {
        match self {
            Group::Folder => "folder",
            Group::Excel => "sheet",
            Group::Slides => "slides",
            Group::Picture => "picture",
            Group::Video => "video",
            Group::Music => "music",
            Group::Archive => "zip",
            Group::App => "app-file",
            _ => "document",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Group::Folder => "Folder",
            Group::Word => "Word",
            Group::Excel => "Excel",
            Group::Pdf => "PDF",
            Group::Slides => "PowerPoint",
            Group::Text => "Teks",
            Group::Picture => "Gambar",
            Group::Video => "Video",
            Group::Music => "Musik",
            Group::Archive => "Arsip",
            Group::App => "Aplikasi",
            Group::Other => "Lainnya",
        }
    }
}

/// In lower case, "" if there is none. In "Rapat 1. Awal" the dot is part of the name.
fn extension(name: &str) -> String {
    let end = Path::new(name).extension().unwrap_or_default().to_string_lossy().to_lowercase();
    if end.contains(' ') { String::new() } else { end }
}

/// "Folder", "Word", "Gambar JPG", "File DAT".
pub fn kind_name(entry: &Entry) -> String {
    let group = Group::of(&entry.name, entry.is_dir);
    let end = extension(&entry.name).to_uppercase();
    match group {
        Group::Picture | Group::Video | Group::Music | Group::Archive => format!("{} {end}", group.label()),
        Group::Other if end == "LNK" => "Shortcut".into(),
        // A long "extension" is only a dot in the name.
        Group::Other if end.is_empty() || end.len() > 5 => "File".into(),
        Group::Other => format!("File {end}"),
        _ => group.label().into(),
    }
}

/// How the list is split into parts with a title.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Parts {
    /// Only folders and files.
    #[default]
    None,
    Kind,
    Date,
    Size,
    Letter,
}

/// The part that a file belongs to: its place in the order, and its title.
pub fn part(entry: &Entry, by: Parts) -> (u32, String) {
    let pick = |rank: usize, names: &[&str]| (rank as u32, names[rank].to_owned());
    match by {
        Parts::None if entry.is_dir => (0, "Folder".into()),
        Parts::None => (1, "File".into()),
        Parts::Kind => {
            let group = Group::of(&entry.name, entry.is_dir);
            (group as u32, group.label().into())
        }
        Parts::Date => {
            let names = ["Hari ini", "Kemarin", "7 hari terakhir", "30 hari terakhir", "1 tahun terakhir", "Lebih lama"];
            let days = entry.modified.and_then(crate::system::days_ago).unwrap_or(i64::MAX);
            pick([0, 1, 7, 30, 365].iter().position(|&limit| days <= limit).unwrap_or(5), &names)
        }
        Parts::Size if entry.is_dir => (0, "Folder".into()),
        Parts::Size => {
            let names = ["Folder", "Kosong", "Kecil, di bawah 1 MB", "Sedang, 1 sampai 100 MB", "Besar, 100 MB sampai 1 GB", "Sangat besar, di atas 1 GB"];
            let limits = [0, (1 << 20) - 1, 100 << 20, 1 << 30];
            pick(1 + limits.iter().position(|&limit| entry.size <= limit).unwrap_or(4), &names)
        }
        Parts::Letter => match entry.name.chars().next().and_then(|c| c.to_uppercase().next()) {
            Some(c) if c.is_alphabetic() => (c as u32, c.into()),
            Some(c) if c.is_ascii_digit() => (1, "0-9".into()),
            _ => (0, "Lainnya".into()),
        },
    }
}

/// What the filter buttons let through.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Filter {
    pub group: Option<Group>,
    /// Changed in the last so many days. 0 is any time.
    pub days: u32,
    /// A search looks only in the open folder and below.
    pub inside: bool,
}

impl Filter {
    pub fn is_recent(&self, entry: &Entry) -> bool {
        let Some(age) = (self.days > 0).then_some(u64::from(self.days) * 86_400) else { return true };
        // A time in the future counts as recent.
        entry.modified.is_some_and(|m| m.elapsed().map_or(true, |e| e.as_secs() <= age))
    }

    pub fn allows(&self, entry: &Entry) -> bool {
        self.group.is_none_or(|g| g == Group::of(&entry.name, entry.is_dir)) && self.is_recent(entry)
    }
}

/// Lists a folder, folders first. Entries that vanish while reading are skipped,
/// but a folder that cannot be opened is an error: it must not look empty.
pub fn list_dir(dir: &Path, show_hidden: bool) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        // On Windows this comes from the directory listing itself, so no file is
        // opened and OneDrive placeholders are not downloaded.
        let Ok(meta) = item.metadata() else { continue };
        if !show_hidden && is_hidden(&meta) {
            continue;
        }
        let path = item.path();
        // A junction or folder link reports itself as a link, so ask for its target.
        let is_dir = meta.is_dir() || (meta.file_type().is_symlink() && path.is_dir());
        out.push(Entry {
            name: item.file_name().to_string_lossy().into_owned(),
            path,
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            modified: meta.modified().ok(),
            created: meta.created().ok(),
        });
    }
    sort(&mut out, SortBy::Name, false);
    Ok(out)
}

#[cfg(windows)]
pub fn is_hidden(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    meta.file_attributes() & (HIDDEN | SYSTEM) != 0
}

pub fn sort(entries: &mut [Entry], by: SortBy, descending: bool) {
    entries.sort_by(|a, b| {
        let within = match by {
            SortBy::Name => natural_cmp(&a.name, &b.name),
            SortBy::Modified => a.modified.cmp(&b.modified),
            SortBy::Created => a.created.cmp(&b.created),
            SortBy::Size => a.size.cmp(&b.size),
            SortBy::Kind => Group::of(&a.name, a.is_dir)
                .cmp(&Group::of(&b.name, b.is_dir))
                .then_with(|| extension(&a.name).cmp(&extension(&b.name))),
        };
        let within = if descending { within.reverse() } else { within };
        // Equal ones stay in the order of their names, whatever the direction.
        let within = within.then_with(|| natural_cmp(&a.name, &b.name));
        // Folders stay on top in both directions.
        b.is_dir.cmp(&a.is_dir).then(within)
    });
}

/// Compares names the way people count: "Surat 2" comes before "Surat 10".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b), // equal but for case: keep the order stable
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let (m, n) = (take_number(&mut x), take_number(&mut y));
                let order = m.len().cmp(&n.len()).then_with(|| m.cmp(&n));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// The digits of a number without leading zeros, so any length can be compared.
fn take_number(chars: &mut std::iter::Peekable<std::str::Chars>) -> String {
    let mut digits = String::new();
    while let Some(c) = chars.next_if(char::is_ascii_digit) {
        if !(digits.is_empty() && c == '0') {
            digits.push(c);
        }
    }
    digits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_sort_by_value() {
        let mut names = ["Surat 10", "surat 2", "Surat 1", "Surat 002b", "Arsip"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["Arsip", "Surat 1", "surat 2", "Surat 002b", "Surat 10"]);
    }

    #[test]
    fn folders_first_in_both_directions() {
        let make = |name: &str, is_dir, size| Entry {
            name: name.into(),
            path: name.into(),
            is_dir,
            size,
            modified: None,
            created: None,
        };
        let mut list = vec![make("b.txt", false, 5), make("z", true, 0), make("a.txt", false, 9)];
        sort(&mut list, SortBy::Size, true);
        let names: Vec<_> = list.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["z", "a.txt", "b.txt"]);
    }

    #[test]
    fn groups_and_filters() {
        let make = |name: &str, is_dir, days: u64| Entry {
            name: name.into(),
            path: name.into(),
            is_dir,
            size: 1,
            modified: SystemTime::now().checked_sub(std::time::Duration::from_secs(days * 86_400 + 60)),
            created: None,
        };
        let list = [make("Surat.PDF", false, 0), make("map.pdf", true, 0), make("a.jpeg", false, 9), make("Rapat 1. Awal", false, 9)];
        let names: Vec<_> = list.iter().map(kind_name).collect();
        assert_eq!(names, ["PDF", "Folder", "Gambar JPEG", "File"]);
        let count = |group, days| list.iter().filter(|e| Filter { group, days, inside: false }.allows(e)).count();
        assert_eq!((count(None, 0), count(Some(Group::Pdf), 0), count(None, 7), count(Some(Group::Picture), 7)), (4, 1, 2, 0));
        let mut sorted = list.to_vec();
        sort(&mut sorted, SortBy::Kind, false);
        assert_eq!(sorted[1].name, "Surat.PDF");
    }

    #[test]
    fn parts() {
        let make = |name: &str, is_dir, size, days: u64| Entry {
            name: name.into(),
            path: name.into(),
            is_dir,
            size,
            modified: SystemTime::now().checked_sub(std::time::Duration::from_secs(days * 86_400)),
            created: None,
        };
        let title = |entry: &Entry, by| part(entry, by).1;
        let (map, file) = (make("Map", true, 0, 0), make("2 surat.pdf", false, 5 << 20, 1));
        assert_eq!([title(&map, Parts::None), title(&file, Parts::None)], ["Folder", "File"]);
        assert_eq!([title(&map, Parts::Date), title(&file, Parts::Date)], ["Hari ini", "Kemarin"]);
        assert_eq!([title(&file, Parts::Kind), title(&file, Parts::Letter)], ["PDF", "0-9"]);
        assert_eq!([title(&map, Parts::Size), title(&file, Parts::Size)], ["Folder", "Sedang, 1 sampai 100 MB"]);
        assert!(part(&make("x", false, 0, 9000), Parts::Date).0 == 5 && title(&make("x", false, 0, 0), Parts::Size) == "Kosong");
    }

    #[test]
    fn missing_folder_is_an_error_not_an_empty_list() {
        assert!(list_dir(Path::new(r"C:\tidak-ada-folder-ini-9137"), false).is_err());
    }
}

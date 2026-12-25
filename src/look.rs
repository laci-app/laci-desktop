//! Lets a phone look into the laptop and copy files out of it. Only reading: nothing in
//! here creates, changes or removes a file, and there is no way in for that.
//! Paths look like "Documents/Surat/a.pdf" or "C:/Data/a.pdf" and start with the key of a place.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use crate::entry::{Entry, SortBy, is_hidden, list_dir, sort};
use crate::system::{format_size, format_time};
use crate::task::Outcome;

/// Where a phone can start.
pub struct Root {
    /// Without a slash, the start of its paths.
    pub key: String,
    pub name: String,
    pub path: PathBuf,
}

/// The best matches and how many there are.
type Found = Outcome<(Vec<PathBuf>, usize)>;
type Find = dyn Fn(&str, Option<&Path>) -> Found + Send + Sync;

pub struct Desk {
    /// Asked each time, because a flash drive comes and goes.
    pub places: Box<dyn Fn() -> Vec<Root> + Send + Sync>,
    /// Searches names, everywhere or below a folder.
    pub find: Box<Find>,
    /// Files that were opened lately, newest first.
    pub recent: Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    /// Folders in the sidebar.
    pub pins: Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
}

pub struct Item {
    pub name: String,
    pub path: String,
    pub about: String,
    pub folder: bool,
}

const GONE: &str = "Ini tidak ada lagi di laptop, atau tidak boleh dibuka dari HP.";

/// Hidden files and those with a dot in front: passwords of programs, .ssh, .env.
fn is_secret(name: &str, path: &Path) -> bool {
    name.starts_with('.') || fs::symlink_metadata(path).map_or(true, |m| is_hidden(&m))
}

/// The only way from what a phone asks to a place on the disk.
fn real(places: &[Root], path: &str) -> Outcome<PathBuf> {
    let (key, rest) = path.split_once('/').unwrap_or((path, ""));
    let root = &places.iter().find(|p| p.key == key).ok_or(GONE)?.path;
    let mut full = root.clone();
    for part in rest.split('/').filter(|p| !p.is_empty()) {
        full.push(part);
        // "." and ".." start with a dot too.
        if part.contains(['\\', ':']) || is_secret(part, &full) {
            return Err(GONE.into());
        }
    }
    // A link inside may lead anywhere.
    let inside = |full: &Path| Some(full.canonicalize().ok()?.starts_with(root.canonicalize().ok()?));
    if inside(&full) == Some(true) { Ok(full) } else { Err(GONE.into()) }
}

/// The places, or what is in a folder: folders by name, then the newest files first.
pub fn list(desk: &Desk, path: &str) -> Outcome<Vec<Item>> {
    let places = (desk.places)();
    if path.is_empty() {
        let item = |p: Root| Item { name: p.name, path: p.key, about: String::new(), folder: true };
        return Ok(places.into_iter().map(item).collect());
    }
    let mut entries = list_dir(&real(&places, path)?, false).map_err(|_| "Folder ini tidak bisa dibuka.")?;
    entries.retain(|e| !e.name.starts_with('.'));
    let files = entries.iter().position(|e| !e.is_dir).unwrap_or(entries.len());
    sort(&mut entries[files..], SortBy::Modified, true);
    let item = |e: Entry| Item { about: about(&e), path: format!("{path}/{}", e.name), name: e.name, folder: e.is_dir };
    Ok(entries.into_iter().map(item).collect())
}

fn about(entry: &Entry) -> String {
    let time = entry.modified.map(format_time).unwrap_or_default();
    if entry.is_dir { String::new() } else { format!("{}, {time}", format_size(entry.size)) }
}

/// For the first screen of the phone: files that were opened lately, and the folders in the sidebar.
/// Only what the phone could also reach folder by folder.
pub fn shortcuts(desk: &Desk) -> (Vec<Item>, Vec<Item>) {
    const FILES: usize = 5;
    let places = (desk.places)();
    let recent = (desk.recent)().into_iter().filter_map(|file| {
        let path = path_for(&places, &file)?;
        let entry = crate::cleanup::entry(file.clone(), &file.metadata().ok().filter(|m| m.is_file())?);
        Some(Item { name: name(&file), path, about: about(&entry), folder: false })
    });
    let pins = (desk.pins)().into_iter().filter(|pin| !places.iter().any(|p| p.path == *pin)).filter_map(|pin| {
        let path = path_for(&places, &pin)?;
        pin.is_dir().then(|| Item { name: name(&pin), path, about: String::new(), folder: true })
    });
    (recent.take(FILES).collect(), pins.collect())
}

/// What a phone calls this place on the disk. `None` when it may not go there.
fn path_for(places: &[Root], full: &Path) -> Option<String> {
    let place = places.iter().filter(|p| full.starts_with(&p.path)).max_by_key(|p| p.path.as_os_str().len())?;
    let rest: Vec<_> = full.strip_prefix(&place.path).ok()?.iter().map(|part| part.to_string_lossy()).collect();
    let path = format!("{}/{}", place.key, rest.join("/"));
    real(places, &path).ok()?;
    Some(path)
}

/// By name, below `path`. And whether there is more than what is given.
pub fn search(desk: &Desk, path: &str, query: &str) -> Outcome<(Vec<Item>, bool)> {
    let places = (desk.places)();
    let inside = if path.is_empty() { None } else { Some(real(&places, path)?) };
    let (hits, total) = (desk.find)(query, inside.as_deref())?;
    let more = total > hits.len();
    let item = |hit: PathBuf| {
        let path = path_for(&places, &hit)?;
        let about = format!("Di {}", path.rsplit_once('/')?.0);
        Some(Item { name: name(&hit), path, about, folder: hit.is_dir() })
    };
    Ok((hits.into_iter().filter_map(item).collect(), more))
}

/// The file and its name, open for reading.
pub fn open(desk: &Desk, path: &str) -> Outcome<(File, String)> {
    let path = real(&(desk.places)(), path)?;
    let file = path.metadata().ok().filter(|m| m.is_file()).and_then(|_| File::open(&path).ok());
    let file = file.ok_or("File ini tidak bisa dibuka. Mungkin sedang dipakai di laptop.")?;
    Ok((file, name(&path)))
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Folders of a test in place of the drives.
#[cfg(test)]
pub fn desk_of(places: Vec<(&'static str, PathBuf)>) -> Desk {
    let all: Vec<PathBuf> = places.iter().map(|p| p.1.clone()).collect();
    Desk {
        places: Box::new(move || places.iter().map(|(key, path)| Root { key: (*key).into(), name: (*key).into(), path: path.clone() }).collect()),
        find: Box::new(move |query, inside| {
            let folders = inside.map_or(all.clone(), |folder| vec![folder.to_owned()]);
            let hits = folders.iter().flat_map(|f| crate::index::search_disk(f, query, 200, None, || false).unwrap().0);
            let hits: Vec<PathBuf> = hits.map(|h| h.path).collect();
            Ok((hits.clone(), hits.len()))
        }),
        recent: Box::new(Vec::new),
        pins: Box::new(Vec::new),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::process::Command;

    #[test]
    fn stays_inside_and_only_reads() {
        let base = std::env::temp_dir().join(format!("laci-lihat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("Dokumen/Surat/2026")).unwrap();
        fs::create_dir_all(base.join("Rahasia")).unwrap();
        fs::write(base.join("Rahasia/gaji.txt"), "rahasia").unwrap();
        fs::write(base.join("Dokumen/Surat/2026/Undangan é.txt"), "isi").unwrap();
        fs::write(base.join("Dokumen/catatan.txt"), "x").unwrap();
        fs::write(base.join("Dokumen/sembunyi.txt"), "x").unwrap();
        let run = |program: &str, words: &[&str]| assert!(Command::new(program).args(words).current_dir(&base).output().unwrap().status.success());
        run("attrib", &["+h", "Dokumen\\sembunyi.txt"]);
        run("cmd", &["/c", "mklink", "/J", "Dokumen\\pintu", "Rahasia"]);
        fs::write(base.join("Dokumen/.env"), "x").unwrap();
        fs::create_dir(base.join("Dokumen/.ssh")).unwrap();
        fs::write(base.join("Dokumen/.ssh/kunci undangan.txt"), "x").unwrap();
        // As on a real laptop, where Documents is also somewhere on C.
        let roots = desk_of(vec![("C:", base.join("Dokumen/Surat")), ("Documents", base.join("Dokumen"))]);

        let names = |items: Vec<Item>| items.into_iter().map(|i| i.path).collect::<Vec<_>>();
        assert_eq!(names(list(&roots, "").unwrap()), ["C:", "Documents"]);
        assert_eq!(names(list(&roots, "Documents").unwrap()), ["Documents/pintu", "Documents/Surat", "Documents/catatan.txt"]);
        let (found, more) = search(&roots, "Documents", "undangan TXT").unwrap();
        assert_eq!((names(found), more), (vec!["C:/2026/Undangan é.txt".to_owned()], false));
        assert!(search(&roots, "", "gaji").unwrap().0.is_empty(), "a search must not follow links out");

        let mut text = String::new();
        let (mut file, name) = open(&roots, "Documents/Surat/2026/Undangan é.txt").unwrap();
        file.read_to_string(&mut text).unwrap();
        assert_eq!((text.as_str(), name.as_str()), ("isi", "Undangan é.txt"));
        for bad in [
            "", "Rahasia/gaji.txt", "Documents/../Rahasia/gaji.txt", "Documents/..\\Rahasia\\gaji.txt", "Documents/pintu/gaji.txt",
            "Documents/pintu", "Documents/sembunyi.txt", "Documents/.env", "Documents/.ssh/kunci undangan.txt", "D:/x", "Documents/C:\\Windows\\win.ini", "Documents/catatan.txt:lain", "documents/catatan.txt",
            "Documents//../../Rahasia/gaji.txt", "Documents/Surat", "/Documents/catatan.txt", "Documents/NUL",
        ] {
            assert!(open(&roots, bad).is_err(), "{bad}");
        }

        // The first screen of the phone holds only what `open` and `list` would give too.
        let mut roots = roots;
        let at = |paths: &[&str]| paths.iter().map(|p| base.join(p)).collect::<Vec<_>>();
        let files = at(&[
            "Dokumen/Surat/2026/Undangan é.txt", "Rahasia/gaji.txt", "Dokumen/pintu/gaji.txt", "Dokumen/sembunyi.txt", "Dokumen/.env",
            "Dokumen/.ssh/kunci undangan.txt", "Dokumen/sudah dihapus.txt", "Dokumen/Surat", "Dokumen/catatan.txt",
        ]);
        let pins = at(&["Dokumen/Surat/2026", "Dokumen", "Rahasia", "Dokumen/pintu", "Dokumen/.ssh", "Dokumen/hilang", "Dokumen/catatan.txt"]);
        roots.recent = Box::new(move || files.clone());
        roots.pins = Box::new(move || pins.clone());
        let (recent, pinned) = shortcuts(&roots);
        assert!(recent[0].about.starts_with("3 B, ") && recent.iter().all(|i| !i.folder && open(&roots, &i.path).is_ok()));
        assert!(pinned.iter().all(|i| i.folder && list(&roots, &i.path).is_ok()));
        assert_eq!(names(recent), ["C:/2026/Undangan é.txt", "Documents/catatan.txt"]);
        assert_eq!(names(pinned), ["C:/2026"]);
        let many = vec![base.join("Dokumen/catatan.txt"); 9];
        roots.recent = Box::new(move || many.clone());
        assert_eq!(shortcuts(&roots).0.len(), 5);
        assert!(list(&roots, "Documents/pintu").is_err() && list(&roots, "Documents/..").is_err());
        fs::remove_dir(base.join("Dokumen/pintu")).unwrap();
        fs::remove_dir_all(base).unwrap();
    }
}

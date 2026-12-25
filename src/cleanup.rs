//! Finding what fills the disk, and tidying a folder. Nothing here deletes or moves:
//! it only makes a list or a plan, and the user decides.

use std::fs::{self, File, Metadata};
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use crate::entry::{Entry, Group, is_hidden, natural_cmp};
use crate::index::is_skipped;
use crate::ops::free_path;
use crate::task::{Outcome, Progress};

/// Files smaller than this are not worth the user's time.
const MIN_TWIN: u64 = 10 << 10;

pub fn files_below(root: &Path, progress: &Progress, mut found: impl FnMut(PathBuf, Metadata)) -> Outcome<()> {
    let mut todo = vec![root.to_owned()];
    while let Some(dir) = todo.pop() {
        progress.at(0, 1)?;
        let Ok(items) = fs::read_dir(&dir) else { continue };
        for item in items.flatten() {
            let Ok(meta) = item.metadata() else { continue };
            if is_hidden(&meta) {
                continue;
            }
            if meta.is_dir() {
                if !is_skipped(&item.file_name().to_string_lossy()) {
                    todo.push(item.path());
                }
            } else if meta.is_file() {
                found(item.path(), meta);
            }
        }
    }
    Ok(())
}

/// Else the content is still in the cloud, and reading it would download it.
pub fn is_on_disk(meta: &Metadata) -> bool {
    const NOT_ON_DISK: u32 = 0x1000 | 0x40_0000;
    meta.file_attributes() & NOT_ON_DISK == 0
}

/// How many files are in a folder, and their size. Counts hidden ones too.
pub fn weigh(root: &Path, progress: &Progress) -> Outcome<(usize, u64)> {
    let (mut todo, mut count, mut size) = (vec![root.to_owned()], 0, 0);
    while let Some(dir) = todo.pop() {
        progress.at(0, 1)?;
        for item in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(meta) = item.metadata() else { continue };
            if meta.is_dir() {
                todo.push(item.path());
            } else {
                count += 1;
                size += meta.len();
            }
        }
    }
    Ok((count, size))
}

pub fn entry(path: PathBuf, meta: &Metadata) -> Entry {
    Entry {
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        path,
        is_dir: false,
        size: meta.len(),
        modified: meta.modified().ok(),
        created: meta.created().ok(),
    }
}

pub fn biggest(root: &Path, limit: usize, progress: &Progress) -> Outcome<Vec<Entry>> {
    let mut all = Vec::new();
    files_below(root, progress, |path, meta| {
        all.push(entry(path, &meta));
        if all.len() >= limit * 20 {
            keep_biggest(&mut all, limit);
        }
    })?;
    keep_biggest(&mut all, limit);
    Ok(all)
}

fn keep_biggest(all: &mut Vec<Entry>, limit: usize) {
    all.sort_by_key(|e| std::cmp::Reverse(e.size));
    all.truncate(limit);
}

/// Groups of files with exactly the same content, biggest first. In each group the
/// oldest is first: that is most likely the original.
pub fn twins(root: &Path, progress: &Progress) -> Outcome<Vec<Vec<Entry>>> {
    let mut all = Vec::new();
    files_below(root, progress, |path, meta| {
        if meta.len() >= MIN_TWIN && is_on_disk(&meta) {
            all.push(entry(path, &meta));
        }
    })?;
    all.sort_by_key(|e| std::cmp::Reverse(e.size));
    // Files of the same size are common, and almost all of them differ. A look at three
    // places tells them apart, so each is opened once and not once per other file.
    let suspects: Vec<Entry> = all.chunk_by(|a, b| a.size == b.size).filter(|g| g.len() > 1).flatten().cloned().collect();
    let marks = fingerprints(&suspects, progress)?;
    let mut alike: Vec<(u64, u64, Entry)> = suspects.into_iter().zip(marks).filter_map(|(e, mark)| Some((e.size, mark?, e))).collect();
    alike.sort_by_key(|&(size, mark, _)| std::cmp::Reverse((size, mark)));
    let alike: Vec<_> = alike.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)).filter(|g| g.len() > 1).collect();
    let total: u64 = alike.iter().flat_map(|g| &g[1..]).map(|f| f.0).sum();
    let mut done = 0;
    let mut result = Vec::new();
    for candidates in alike {
        let mut groups: Vec<Vec<Entry>> = Vec::new();
        for (n, (size, _, candidate)) in candidates.iter().enumerate() {
            let before = done;
            let mut read = |bytes| progress.at(LOOKING * total + (100 - LOOKING) * (before + bytes), 100 * total);
            // An unreadable file is no twin of anything.
            let place = groups.iter_mut().find(|g| same(&g[0].path, &candidate.path, &mut read).unwrap_or(false));
            match place {
                Some(group) => group.push(candidate.clone()),
                None => groups.push(vec![candidate.clone()]),
            }
            if n > 0 {
                done += size;
            }
        }
        for mut group in groups.into_iter().filter(|g| g.len() > 1) {
            group.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| natural_cmp(&a.name, &b.name)));
            result.push(group);
        }
    }
    // A cancel inside `same` looks like "different", so ask once more.
    progress.at(1, 1)?;
    Ok(result)
}

/// So many percent of the progress are for the first look at every file.
const LOOKING: u64 = 30;

/// A number for the beginning, middle and end of each file. `None` when it cannot be read.
fn fingerprints(files: &[Entry], progress: &Progress) -> Outcome<Vec<Option<u64>>> {
    const THREADS: usize = 4;
    let done = AtomicU64::new(0);
    let look = |file: &Entry| {
        progress.at(done.fetch_add(1, Ordering::Relaxed) * LOOKING, files.len() as u64 * 100).ok()?;
        fingerprint(&file.path, file.size).ok()
    };
    // Every fourth file for each thread, because the big ones are all at the start.
    let marks: Vec<Vec<_>> = thread::scope(|scope| {
        let workers: Vec<_> = (0..THREADS).map(|n| scope.spawn(move || files.iter().skip(n).step_by(THREADS).map(look).collect())).collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    progress.at(LOOKING, 100)?;
    Ok((0..files.len()).map(|i| marks[i % THREADS][i / THREADS]).collect())
}

fn fingerprint(path: &Path, size: u64) -> io::Result<u64> {
    const PART: usize = 8 << 10;
    let mut file = File::open(path)?;
    let mut hash = DefaultHasher::new();
    let mut part = [0; PART];
    // Nothing is smaller than one part, see MIN_TWIN.
    for at in [0, size / 2, size - PART as u64] {
        file.seek(SeekFrom::Start(at.min(size - PART as u64)))?;
        file.read_exact(&mut part)?;
        hash.write(&part);
    }
    Ok(hash.finish())
}

/// Compares every byte. A checksum could, in theory, call two different files equal.
/// `read` hears how many bytes are done, and stops this with an error.
fn same(a: &Path, b: &Path, read: &mut dyn FnMut(u64) -> Outcome<()>) -> io::Result<bool> {
    const PART: usize = 1 << 20;
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (Vec::with_capacity(PART), Vec::with_capacity(PART));
    let mut done = 0;
    loop {
        x.clear();
        y.clear();
        a.by_ref().take(PART as u64).read_to_end(&mut x)?;
        b.by_ref().take(PART as u64).read_to_end(&mut y)?;
        if x != y {
            return Ok(false);
        }
        if x.is_empty() {
            return Ok(true);
        }
        done += x.len() as u64;
        read(done).map_err(|_| io::ErrorKind::Interrupted)?;
    }
}

/// The folder that a type goes to. Unknown types have none.
fn folder_for(group: Group) -> Option<&'static str> {
    match group {
        Group::Word | Group::Excel | Group::Pdf | Group::Slides | Group::Text => Some("Dokumen"),
        Group::Folder | Group::Other => None,
        group => Some(group.label()),
    }
}

/// Where each loose file would go when the folder is sorted by type. Folders and
/// unknown types stay where they are, and so do downloads that still run.
pub fn tidy_plan(folder: &Path) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let mut plan = Vec::new();
    for item in fs::read_dir(folder)?.flatten() {
        let Ok(meta) = item.metadata() else { continue };
        if !meta.is_file() || is_hidden(&meta) {
            continue;
        }
        let path = item.path();
        if let Some(kind) = folder_for(Group::of(&item.file_name().to_string_lossy(), false)) {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let extension = path.extension().unwrap_or_default().to_string_lossy();
            let target = free_path(&folder.join(kind), &stem, &extension);
            plan.push((path, target));
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long it takes, without names: LACI_FOLDER=... cargo test -- --ignored --nocapture twins_speed
    /// Without a folder it makes one with many files of the same size and three big pairs.
    #[test]
    #[ignore]
    fn twins_speed() {
        let own = std::env::var_os("LACI_FOLDER").is_none();
        let root = std::env::var_os("LACI_FOLDER").map_or_else(|| std::env::temp_dir().join("laci-kembar-tes"), PathBuf::from);
        if own && !root.exists() {
            fs::create_dir_all(&root).unwrap();
            for n in 0..2000u32 {
                let mut content = vec![7u8; 20_000 + (n as usize % 10) * 1000];
                content[..4].copy_from_slice(&n.to_le_bytes());
                fs::write(root.join(format!("{n}.bin")), content).unwrap();
            }
            for n in 0..3u8 {
                let content: Vec<u8> = (0..150_000_000u32).map(|i| (i.wrapping_mul(31) >> 7) as u8 ^ n).collect();
                fs::write(root.join(format!("besar {n}.bin")), &content).unwrap();
                fs::write(root.join(format!("besar {n} salinan.bin")), &content).unwrap();
            }
        }
        let start = std::time::Instant::now();
        let (mut count, mut size) = (0, 0);
        files_below(&root, &Progress::default(), |_, meta| (count, size) = (count + 1, size + meta.len())).unwrap();
        println!("{count} file, {} MB, didaftar dalam {:?}", size >> 20, start.elapsed());
        let start = std::time::Instant::now();
        println!("{} kelompok kembar dalam {:?}", twins(&root, &Progress::default()).unwrap().len(), start.elapsed());
    }

    #[test]
    fn finds_twins_big_files_and_plans() {
        let root = std::env::temp_dir().join(format!("laci-beres-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("dalam")).unwrap();
        fs::create_dir_all(root.join("Gambar")).unwrap();
        let mut content = vec![5u8; 300_000];
        fs::write(root.join("asli.pdf"), &content).unwrap();
        fs::write(root.join("dalam/salinan.pdf"), &content).unwrap();
        content[299_999] = 6; // same size, last byte differs
        fs::write(root.join("mirip.pdf"), &content).unwrap();
        (content[299_999], content[100_000]) = (5, 6); // where the first look does not see it
        fs::write(root.join("mirip sekali.pdf"), &content).unwrap();
        fs::write(root.join("a.JPG"), "1").unwrap();
        fs::write(root.join("Gambar/a.JPG"), "2").unwrap();
        fs::write(root.join("jalan.crdownload"), "3").unwrap();

        let progress = Progress::default();
        let groups = twins(&root, &progress).unwrap();
        let names: Vec<Vec<_>> = groups.iter().map(|g| g.iter().map(|e| e.name.as_str()).collect()).collect();
        assert_eq!(names.len(), 1);
        assert!(names[0].contains(&"asli.pdf") && names[0].contains(&"salinan.pdf"));
        assert_eq!(biggest(&root, 2, &progress).unwrap().len(), 2);
        assert_eq!(weigh(&root, &progress).unwrap(), (7, 1_200_003));

        let mut plan = tidy_plan(&root).unwrap();
        plan.sort();
        let to: Vec<_> = plan.iter().map(|(_, to)| to.strip_prefix(&root).unwrap().to_owned()).collect();
        assert_eq!(to, [Path::new("Gambar/a (2).JPG"), Path::new("Dokumen/asli.pdf"), Path::new("Dokumen/mirip sekali.pdf"), Path::new("Dokumen/mirip.pdf")]);

        progress.stop();
        assert!(twins(&root, &progress).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}

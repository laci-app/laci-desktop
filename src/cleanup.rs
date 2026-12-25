//! Finding what fills the disk, and tidying a folder. Nothing here deletes or moves:
//! it only makes a list or a plan, and the user decides.

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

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
    let same_size: Vec<&[Entry]> = all.chunk_by(|a, b| a.size == b.size).filter(|g| g.len() > 1).collect();
    let total = same_size.iter().map(|g| g.len() as u64).sum();
    let mut done = 0;
    let mut result = Vec::new();
    for candidates in same_size {
        let mut groups: Vec<Vec<Entry>> = Vec::new();
        for candidate in candidates {
            done += 1;
            progress.at(done, total)?;
            // An unreadable file is no twin of anything.
            let place = groups.iter_mut().find(|g| same(&g[0].path, &candidate.path, progress).unwrap_or(false));
            match place {
                Some(group) => group.push(candidate.clone()),
                None => groups.push(vec![candidate.clone()]),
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

/// Compares every byte. A checksum could, in theory, call two different files equal.
fn same(a: &Path, b: &Path, progress: &Progress) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (vec![0; 64 << 10], vec![0; 64 << 10]);
    loop {
        let count = a.read(&mut x)?;
        if count == 0 {
            return Ok(b.read(&mut y[..1])? == 0);
        }
        match b.read_exact(&mut y[..count]) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            other => other?,
        }
        if x[..count] != y[..count] {
            return Ok(false);
        }
        if progress.is_stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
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
        fs::write(root.join("a.JPG"), "1").unwrap();
        fs::write(root.join("Gambar/a.JPG"), "2").unwrap();
        fs::write(root.join("jalan.crdownload"), "3").unwrap();

        let progress = Progress::default();
        let groups = twins(&root, &progress).unwrap();
        let names: Vec<Vec<_>> = groups.iter().map(|g| g.iter().map(|e| e.name.as_str()).collect()).collect();
        assert_eq!(names.len(), 1);
        assert!(names[0].contains(&"asli.pdf") && names[0].contains(&"salinan.pdf"));
        assert_eq!(biggest(&root, 2, &progress).unwrap().len(), 2);
        assert_eq!(weigh(&root, &progress).unwrap(), (6, 900_003));

        let mut plan = tidy_plan(&root).unwrap();
        plan.sort();
        let to: Vec<_> = plan.iter().map(|(_, to)| to.strip_prefix(&root).unwrap().to_owned()).collect();
        assert_eq!(to, [Path::new("Gambar/a (2).JPG"), Path::new("Dokumen/asli.pdf"), Path::new("Dokumen/mirip.pdf")]);

        progress.stop();
        assert!(twins(&root, &progress).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}

//! ZIP files, and the other archives that Windows itself can read.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::core::HSTRING;
use zip::write::SimpleFileOptions;
use zip::result::ZipError;
use zip::{AesMode, ZipArchive, ZipWriter};

use crate::ops::{free_path, name_problem};
use crate::task::{Outcome, Progress, cannot_read, cannot_write, stem, write_file};

const MAX_FILES: usize = 200_000;

/// The errors that the user can solve with a password.
pub const LOCKED: &str = "ZIP ini dikunci dengan kata sandi.";
pub const WRONG_PASSWORD: &str = "Kata sandinya salah. Coba lagi.";

/// With a password the contents are locked, but the names of the files stay readable.
pub fn pack(files: &[PathBuf], password: Option<&str>, progress: &Progress) -> Outcome<PathBuf> {
    // (path on disk, name inside the ZIP, size). Folders have no size.
    let mut all: Vec<(PathBuf, String, Option<u64>)> = Vec::new();
    let mut todo: Vec<(PathBuf, String)> = Vec::new();
    for file in files {
        todo.push((file.clone(), file.file_name().unwrap_or_default().to_string_lossy().into_owned()));
    }
    while let Some((path, name)) = todo.pop() {
        progress.at(0, 1)?;
        let meta = path.symlink_metadata().map_err(|e| cannot_read(&path, e))?;
        if meta.is_dir() {
            for item in fs::read_dir(&path).map_err(|e| cannot_read(&path, e))? {
                let item = item.map_err(|e| cannot_read(&path, e))?;
                todo.push((item.path(), format!("{name}/{}", item.file_name().to_string_lossy())));
            }
            all.push((path, name, None));
        } else if meta.is_file() {
            all.push((path, name, Some(meta.len())));
        }
        // Links are left out: following one could pack a whole drive.
    }

    let total: u64 = all.iter().filter_map(|(_, _, size)| *size).sum();
    let folder = files[0].parent().unwrap_or(Path::new(""));
    let name = if files.len() == 1 && files[0].is_dir() {
        files[0].file_name().unwrap_or_default().to_string_lossy().into_owned()
    } else {
        stem(&files[0])
    };
    write_file(&free_path(folder, &name, "zip"), |out| {
        let mut zip = ZipWriter::new(out);
        let mut done = 0;
        for (path, name, size) in &all {
            let options = SimpleFileOptions::default().large_file(size.is_some_and(|s| s > 4_000_000_000));
            if size.is_none() {
                zip.add_directory(name.as_str(), options).map_err(|e| cannot_write(e.into()))?;
                continue;
            }
            let options = match password {
                Some(password) => options.with_aes_encryption(AesMode::Aes256, password),
                None => options,
            };
            zip.start_file(name.as_str(), options).map_err(|e| cannot_write(e.into()))?;
            let mut file = File::open(path).map_err(|e| cannot_read(path, e))?;
            copy(&mut file, &mut zip, path, u64::MAX, |bytes| {
                done += bytes;
                progress.at(done, total)
            })?;
        }
        zip.finish().map_err(|e| cannot_write(e.into()))?;
        Ok(())
    })
}

fn copy(
    from: &mut impl Read,
    to: &mut impl Write,
    path: &Path,
    limit: u64,
    mut step: impl FnMut(u64) -> Outcome<()>,
) -> Outcome<()> {
    let mut buffer = vec![0; 256 << 10];
    let mut written = 0;
    loop {
        let count = match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => count,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(cannot_read(path, e)),
        };
        written += count as u64;
        if written > limit {
            return Err(cannot_read(path, "isinya lebih besar dari yang tertulis"));
        }
        to.write_all(&buffer[..count]).map_err(cannot_write)?;
        step(count as u64)?;
    }
}

/// Unpacks into a new folder beside the ZIP.
pub fn unpack(path: &Path, password: Option<&str>, progress: &Progress) -> Outcome<PathBuf> {
    let file = File::open(path).map_err(|e| cannot_read(path, e))?;
    let mut zip = ZipArchive::new(file).map_err(|e| cannot_read(path, e))?;
    let parent = path.parent().unwrap_or(Path::new(""));
    let mut total = 0u64;
    if zip.len() > MAX_FILES {
        return Err(cannot_read(path, "terlalu banyak file di dalamnya"));
    }
    for i in 0..zip.len() {
        let item = zip.by_index_raw(i).map_err(|e| cannot_read(path, e))?;
        if item.encrypted() && password.is_none() {
            return Err(LOCKED.into());
        }
        total = total.saturating_add(item.size());
    }
    if free_space(parent).is_some_and(|free| total > free) {
        return Err("Drive tidak cukup untuk isi ZIP ini. File-nya tidak berubah.".into());
    }

    // Windows marks files from the internet and warns before running them. The files
    // from inside the ZIP must keep that mark.
    let mark = fs::read(mark_of(path)).ok();
    let folder = free_path(parent, &stem(path), "");
    fs::create_dir(&folder).map_err(cannot_write)?;
    let mut done = 0;
    let result = (0..zip.len()).try_for_each(|i| {
        // The first bytes of a locked file tell whether the password fits.
        let locked = zip.by_index_raw(i).map_err(|e| cannot_read(path, e))?.encrypted();
        let item = match password.filter(|_| locked) {
            Some(password) => zip.by_index_decrypt(i, password.as_bytes()),
            None => zip.by_index(i),
        };
        let mut item = item.map_err(|e| match e {
            ZipError::InvalidPassword => WRONG_PASSWORD.into(),
            e => cannot_read(path, e),
        })?;
        // `None` is a name that would end up outside the folder.
        let Some(inside) = item.enclosed_name() else {
            return Err(cannot_read(path, "ada nama file yang berbahaya di dalamnya"));
        };
        if inside.components().any(|c| name_problem(&c.as_os_str().to_string_lossy()).is_some()) {
            return Err(cannot_read(path, format!("nama tidak didukung Windows: {}", inside.display())));
        }
        let target = folder.join(&inside);
        if item.is_dir() {
            return fs::create_dir_all(&target).map_err(cannot_write);
        }
        if item.is_symlink() {
            return Ok(());
        }
        if let Some(above) = target.parent() {
            fs::create_dir_all(above).map_err(cannot_write)?;
        }
        let size = item.size();
        // `create_new`, so two entries with one name cannot replace each other.
        let mut out = File::create_new(&target).map_err(cannot_write)?;
        copy(&mut item, &mut out, path, size, |bytes| {
            done += bytes;
            progress.at(done, total)
        })?;
        drop(out);
        if let Some(mark) = &mark {
            // Fails on USB sticks with FAT, which cannot store the mark.
            let _ = fs::write(mark_of(&target), mark);
        }
        Ok(())
    });
    match result {
        Ok(()) => Ok(folder),
        Err(error) => {
            let _ = fs::remove_dir_all(&folder);
            Err(error)
        }
    }
}

/// The `tar` of Windows, which also knows 7z and RAR.
fn tar(arguments: impl FnOnce(&mut Command), progress: &Progress) -> Outcome<bool> {
    const NO_WINDOW: u32 = 0x0800_0000;
    // The full path, so that no other program with this name is started.
    let windows = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from);
    let mut command = Command::new(windows.join(r"System32\tar.exe"));
    arguments(&mut command);
    // Without input a question for a password fails instead of waiting forever.
    command.creation_flags(NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut running = command.spawn().map_err(|e| format!("Windows di laptop ini tidak punya alat untuk arsip ini. ({e})"))?;
    loop {
        match running.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(cannot_write(e)),
        }
        // It does not tell how far it is.
        if let Err(stopped) = progress.at(0, 1) {
            let _ = running.kill();
            let _ = running.wait();
            return Err(stopped);
        }
    }
}

/// Unpacks 7z, RAR, TAR and the like into a new folder beside the archive.
// ponytail: does not check the free space first, a full drive ends in an error and is cleaned up.
pub fn unpack_other(path: &Path, progress: &Progress) -> Outcome<PathBuf> {
    let mark = fs::read(mark_of(path)).ok();
    let folder = free_path(path.parent().unwrap_or(Path::new("")), &stem(path), "");
    fs::create_dir(&folder).map_err(cannot_write)?;
    let result = tar(|c| { c.arg("-xf").arg(path).arg("-C").arg(&folder); }, progress).and_then(|fine| {
        if fine { Ok(()) } else { Err(cannot_read(path, "isinya rusak, dikunci kata sandi, atau jenisnya tidak didukung")) }
    });
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&folder);
        return Err(error);
    }
    if let Some(mark) = mark {
        let mut todo = vec![folder.clone()];
        while let Some(dir) = todo.pop() {
            for item in fs::read_dir(dir).into_iter().flatten().flatten() {
                match item.file_type() {
                    Ok(kind) if kind.is_dir() => todo.push(item.path()),
                    Ok(kind) if kind.is_file() => drop(fs::write(mark_of(&item.path()), &mark)),
                    _ => {}
                }
            }
        }
    }
    Ok(folder)
}

/// `end` is "7z" or "tar".
pub fn pack_other(files: &[PathBuf], end: &str, progress: &Progress) -> Outcome<PathBuf> {
    let target = free_path(files[0].parent().unwrap_or(Path::new("")), &stem(&files[0]), end);
    let temporary = target.with_extension(format!("laci-sementara.{end}"));
    let result = tar(|command| {
        command.arg("-a").arg("-cf").arg(&temporary);
        for file in files {
            // With "./" in front no name looks like an option.
            let name = Path::new(".").join(file.file_name().unwrap_or_default());
            command.arg("-C").arg(file.parent().unwrap_or(Path::new("."))).arg(name);
        }
    }, progress);
    let result = result.and_then(|fine| {
        if !fine {
            return Err("Arsip tidak bisa dibuat. File aslinya tidak berubah.".into());
        }
        fs::rename(&temporary, &target).map_err(cannot_write)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map(|()| target)
}

fn mark_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    name.into()
}

pub fn free_space(folder: &Path) -> Option<u64> {
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder.as_os_str()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("laci-zip-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// Both ways, and also the old kind of lock that many programs still use.
    #[test]
    #[ignore]
    fn locked_zip_and_7zip() {
        let root = std::env::temp_dir().join(format!("laci-7zip-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("Slip gaji.txt");
        fs::write(&file, "rahasia ".repeat(5000)).unwrap();
        let program = |words: &[&str], zip: &Path| {
            Command::new(r"C:\Program Files\7-Zip\7z.exe").args(words).arg(zip).args((words[0] == "a").then_some(&file)).stdin(Stdio::null()).stdout(Stdio::null()).status().unwrap().success()
        };
        let ours = pack(std::slice::from_ref(&file), Some("kunci1"), &Progress::default()).unwrap();
        assert!(program(&["t", "-pkunci1"], &ours) && !program(&["t", "-psalah"], &ours));
        for kind in ["AES256", "ZipCrypto"] {
            let theirs = root.join(format!("{kind}.zip"));
            assert!(program(&["a", "-tzip", "-pkunci1", &format!("-mem={kind}")], &theirs));
            assert!(unpack(&theirs, Some("salah"), &Progress::default()).is_err());
            let out = unpack(&theirs, Some("kunci1"), &Progress::default()).unwrap();
            assert_eq!(fs::read(out.join("Slip gaji.txt")).unwrap(), fs::read(&file).unwrap(), "{kind}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn there_and_back() {
        let root = folder("bolak");
        let dir = root.join("Laporan é");
        fs::create_dir_all(dir.join("dalam/kosong")).unwrap();
        fs::write(dir.join("a.txt"), "halo").unwrap();
        fs::write(dir.join("dalam/b.bin"), vec![7; 700_000]).unwrap();
        let progress = Progress::default();
        let zip = pack(std::slice::from_ref(&dir), None, &progress).unwrap();
        assert_eq!(zip, root.join("Laporan é.zip"));
        fs::write(mark_of(&zip), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();

        let locked = pack(std::slice::from_ref(&dir), Some("rahasia é"), &progress).unwrap();
        assert_eq!(unpack(&locked, None, &progress).unwrap_err(), LOCKED);
        assert_eq!(unpack(&locked, Some("salah"), &progress).unwrap_err(), WRONG_PASSWORD);
        let opened = unpack(&locked, Some("rahasia é"), &progress).unwrap();
        let content = |root: &Path| -> Vec<Vec<u8>> {
            let mut files: Vec<PathBuf> = Vec::new();
            let mut todo = vec![root.to_owned()];
            while let Some(folder) = todo.pop() {
                for item in fs::read_dir(folder).unwrap().map(|i| i.unwrap().path()) {
                    if item.is_dir() { todo.push(item) } else { files.push(item) }
                }
            }
            files.sort();
            files.iter().map(|f| fs::read(f).unwrap()).collect()
        };
        assert_eq!(content(&opened), content(&dir));
        fs::remove_dir_all(opened).unwrap();
        fs::remove_file(locked).unwrap();
        let out = unpack(&zip, None, &progress).unwrap();
        assert_eq!(out, root.join("Laporan é (2)"), "must not write into the existing folder");
        assert_eq!(fs::read(out.join("Laporan é/a.txt")).unwrap(), b"halo");
        assert_eq!(fs::read(out.join("Laporan é/dalam/b.bin")).unwrap().len(), 700_000);
        assert!(out.join("Laporan é/dalam/kosong").is_dir());
        let mark = fs::read_to_string(mark_of(&out.join("Laporan é/a.txt"))).unwrap();
        assert!(mark.contains("ZoneId=3"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn other_archives() {
        let root = folder("lain");
        let dir = root.join("Arsip é 1.0");
        fs::create_dir_all(dir.join("dalam")).unwrap();
        fs::write(dir.join("dalam/surat ñ.txt"), "halo").unwrap();
        fs::write(root.join("-aneh.txt"), "x").unwrap();
        let progress = Progress::default();
        for end in ["7z", "tar"] {
            let made = pack_other(&[dir.clone(), root.join("-aneh.txt")], end, &progress).unwrap();
            assert_eq!(made.extension().unwrap(), end);
            fs::write(mark_of(&made), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
            let out = unpack_other(&made, &progress).unwrap();
            assert_eq!(fs::read_to_string(out.join("Arsip é 1.0/dalam/surat ñ.txt")).unwrap(), "halo");
            assert!(out.join("-aneh.txt").is_file() && fs::read(mark_of(&out.join("-aneh.txt"))).is_ok());
        }
        fs::write(root.join("rusak.7z"), "bukan arsip").unwrap();
        let before = fs::read_dir(&root).unwrap().count();
        assert!(unpack_other(&root.join("rusak.7z"), &progress).is_err());
        progress.stop();
        assert!(pack_other(std::slice::from_ref(&dir), "7z", &progress).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), before, "something was left behind");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dangerous_names_are_refused() {
        let root = folder("jahat");
        let make = |file: &str, name: &str| {
            let path = root.join(file);
            let mut zip = ZipWriter::new(File::create(&path).unwrap());
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"x").unwrap();
            zip.finish().unwrap();
            path
        };
        for name in ["../../keluar.txt", "a/con.txt", "x.txt:tersembunyi"] {
            assert!(unpack(&make("jahat.zip", name), None, &Progress::default()).is_err(), "{name}");
        }
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "something was left behind");
        // A full path loses its drive and stays inside the new folder.
        let out = unpack(&make("akar.zip", "C:\\keluar.txt"), None, &Progress::default()).unwrap();
        assert!(out.join("keluar.txt").is_file());
        fs::remove_dir_all(root).unwrap();
    }
}

//! What long jobs share: progress, cancelling, and never leaving half a file behind.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub type Outcome<T> = Result<T, String>;

pub const CANCELLED: &str = "Dibatalkan.";

/// Shared between a job and the window.
#[derive(Clone, Default)]
pub struct Progress {
    stop: Arc<AtomicBool>,
    percent: Arc<AtomicU32>,
}

impl Progress {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn percent(&self) -> u32 {
        self.percent.load(Ordering::Relaxed)
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Call often. An error means the user cancelled.
    pub fn at(&self, done: u64, total: u64) -> Outcome<()> {
        self.percent.store((done * 100 / total.max(1)).min(100) as u32, Ordering::Relaxed);
        if self.is_stopped() { Err(CANCELLED.into()) } else { Ok(()) }
    }
}

/// Writes next to the target and renames at the end, so a full disk or a cancel
/// leaves nothing broken. `path` must be free.
pub fn write_file(path: &Path, fill: impl FnOnce(&mut BufWriter<File>) -> Outcome<()>) -> Outcome<PathBuf> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".laci-sementara");
    let temporary = path.with_file_name(name);
    let result = (|| {
        let mut out = BufWriter::new(File::create(&temporary).map_err(cannot_write)?);
        fill(&mut out)?;
        out.flush().map_err(cannot_write)?;
        drop(out);
        fs::rename(&temporary, path).map_err(cannot_write)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map(|()| path.to_owned())
}

pub fn cannot_write(error: io::Error) -> String {
    let reason = match error.kind() {
        io::ErrorKind::StorageFull => "Drive penuh.",
        io::ErrorKind::PermissionDenied => "Windows tidak memberi izin menulis di folder ini.",
        _ => return format!("Hasilnya tidak bisa disimpan. File aslinya tidak berubah. ({error})"),
    };
    format!("{reason} File aslinya tidak berubah.")
}

pub fn cannot_read(path: &Path, error: impl std::fmt::Display) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    format!("{name} tidak bisa dibaca. File-nya tidak berubah. ({error})")
}

pub fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

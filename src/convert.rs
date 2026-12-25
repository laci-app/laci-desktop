//! Turns files into other types with what is already on the computer: Office for its own
//! documents, and Windows for sound and video.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_future::AsyncStatus;
use windows::Media::MediaProperties::{AudioEncodingQuality, MediaEncodingProfile, VideoEncodingQuality};
use windows::Media::Transcoding::{MediaTranscoder, TranscodeFailureReason};
use windows::Storage::StorageFile;
use windows::Win32::Foundation::DISP_E_PARAMNOTFOUND;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, CLSIDFromProgID, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance,
    CoInitializeEx, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, IDispatch,
};
use windows::Win32::System::Ole::DISPID_PROPERTYPUT;
use windows::Win32::System::Variant::{VARIANT, VT_ERROR};
use windows::core::{GUID, HSTRING, PCWSTR};

use crate::entry::Group;
use crate::ops::free_path;
use crate::task::{Outcome, Progress, cannot_read, cannot_write, stem, write_file};

/// The program of Office that opens this type, and what it calls its documents.
fn office(path: &Path) -> Option<(&'static str, &'static str)> {
    match Group::of(&path.to_string_lossy(), false) {
        Group::Word => Some(("Word.Application", "Documents")),
        Group::Excel => Some(("Excel.Application", "Workbooks")),
        Group::Slides => Some(("PowerPoint.Application", "Presentations")),
        _ => None,
    }
}

pub fn has_office(path: &Path) -> bool {
    office(path).is_some_and(|(program, _)| unsafe { CLSIDFromProgID(&HSTRING::from(program)) }.is_ok())
}

/// Office itself saves the PDF, so it looks the same as printed.
pub fn office_to_pdf(path: &Path) -> Outcome<PathBuf> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let (program, documents) = office(path).ok_or("File ini bukan dokumen Office.")?;
    // Office may add its own ending or fail halfway, so it writes somewhere else first.
    let draft = std::env::temp_dir().join(format!("laci-{}.pdf", std::process::id()));
    let _ = fs::remove_file(&draft);
    let result = unsafe { export(program, documents, path, &draft) };
    let folder = path.parent().unwrap_or(Path::new(""));
    let made = result.map_err(|e| cannot_read(path, e.message())).and_then(|()| {
        let mut from = File::open(&draft).map_err(|e| cannot_read(path, e))?;
        write_file(&free_path(folder, &stem(path), "pdf"), |out| io::copy(&mut from, out).map(drop).map_err(cannot_write))
    });
    let _ = fs::remove_file(&draft);
    made
}

unsafe fn export(program: &str, documents: &str, path: &Path, draft: &Path) -> windows::core::Result<()> {
    const NO_ALERTS: i32 = 0;
    const NO_MACROS: i32 = 3;
    let class = unsafe { CLSIDFromProgID(&HSTRING::from(program)) }?;
    let app: IDispatch = unsafe { CoCreateInstance(&class, None, CLSCTX_LOCAL_SERVER) }?;
    let words = program.starts_with("Word");
    let slides = program.starts_with("Power");
    // A document from outside must not run its macros just because it is converted.
    put(&app, "AutomationSecurity", NO_MACROS.into())?;
    put(&app, "DisplayAlerts", if slides { 1.into() } else { NO_ALERTS.into() })?;
    let list = get(&app, documents)?;
    let (from, to) = (text(path), text(draft));
    let work = (|| {
        // A wrong password makes a locked file fail. Without one Office would ask, unseen.
        let locked: VARIANT = "laci".into();
        let args = match () {
            // FileName, ReadOnly, Untitled, WithWindow
            _ if slides => vec![from, (-1).into(), 0.into(), 0.into()],
            // FileName, ConfirmConversions, ReadOnly, AddToRecentFiles, PasswordDocument
            _ if words => vec![from, false.into(), true.into(), false.into(), locked],
            // Filename, UpdateLinks, ReadOnly, Format, Password
            _ => vec![from, 0.into(), true.into(), missing(), locked],
        };
        let document = IDispatch::try_from(&call(&list, "Open", DISPATCH_METHOD, args)?)?;
        const PDF_SLIDES: i32 = 32;
        const PDF_WORD: i32 = 17;
        const PDF_EXCEL: i32 = 0;
        let made = match () {
            _ if slides => call(&document, "SaveAs", DISPATCH_METHOD, vec![to, PDF_SLIDES.into()]),
            _ if words => call(&document, "ExportAsFixedFormat", DISPATCH_METHOD, vec![to, PDF_WORD.into()]),
            _ => call(&document, "ExportAsFixedFormat", DISPATCH_METHOD, vec![PDF_EXCEL.into(), to]),
        };
        let _ = call(&document, "Close", DISPATCH_METHOD, if slides { vec![] } else { vec![false.into()] });
        made.map(drop)
    })();
    // PowerPoint is shared with the user: it must not close while they have something open.
    let open = call(&list, "Count", DISPATCH_PROPERTYGET, vec![]).and_then(|n| i32::try_from(&n));
    if open.is_ok_and(|n| n == 0) {
        let _ = call(&app, "Quit", DISPATCH_METHOD, vec![]);
    }
    work
}

fn text(path: &Path) -> VARIANT {
    path.to_string_lossy().as_ref().into()
}

/// Stands for an argument that is left out.
fn missing() -> VARIANT {
    let mut value = VARIANT::default();
    unsafe {
        let inner = &mut *value.Anonymous.Anonymous;
        inner.vt = VT_ERROR;
        inner.Anonymous.scode = DISP_E_PARAMNOTFOUND.0;
    }
    value
}

fn get(object: &IDispatch, name: &str) -> windows::core::Result<IDispatch> {
    IDispatch::try_from(&call(object, name, DISPATCH_PROPERTYGET, vec![])?)
}

fn put(object: &IDispatch, name: &str, value: VARIANT) -> windows::core::Result<()> {
    call(object, name, DISPATCH_PROPERTYPUT, vec![value]).map(drop)
}

fn call(object: &IDispatch, name: &str, how: DISPATCH_FLAGS, mut args: Vec<VARIANT>) -> windows::core::Result<VARIANT> {
    // COM wants the last argument first.
    args.reverse();
    let name = HSTRING::from(name);
    let mut id = 0;
    let mut put_id = DISPID_PROPERTYPUT;
    let mut result = VARIANT::default();
    unsafe {
        object.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(name.as_ptr()), 1, 0, &mut id)?;
        let is_put = how == DISPATCH_PROPERTYPUT;
        let params = DISPPARAMS {
            rgvarg: args.as_mut_ptr(),
            cArgs: args.len() as u32,
            rgdispidNamedArgs: if is_put { &mut put_id } else { std::ptr::null_mut() },
            cNamedArgs: u32::from(is_put),
        };
        object.Invoke(id, &GUID::zeroed(), 0, how, &params, Some(&mut result), None, None)?;
    }
    Ok(result)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Media {
    /// Small enough for chat: at most 720 lines.
    SmallVideo,
    Mp4,
    Mp3,
    Wav,
}

pub fn media(path: &Path, kind: Media, progress: &Progress) -> Outcome<PathBuf> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let end = match kind {
        Media::SmallVideo | Media::Mp4 => "mp4",
        Media::Mp3 => "mp3",
        Media::Wav => "wav",
    };
    let name = if kind == Media::SmallVideo { format!("{} (kecil)", stem(path)) } else { stem(path) };
    let target = free_path(path.parent().unwrap_or(Path::new("")), &name, end);
    // Windows wants a file that is already there. A half finished one goes away again.
    File::create_new(&target).map_err(cannot_write)?;
    let result = transcode(path, &target, kind, progress);
    if result.is_err() {
        let _ = fs::remove_file(&target);
    }
    result.map(|()| target)
}

fn transcode(path: &Path, target: &Path, kind: Media, progress: &Progress) -> Outcome<()> {
    let error = |e: windows::core::Error| cannot_read(path, e.message());
    let open = |path: &Path| StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?.join();
    let prepared = (|| {
        let (source, target) = (open(path)?, open(target)?);
        let transcoder = MediaTranscoder::new()?;
        transcoder.SetHardwareAccelerationEnabled(true)?;
        let profile = match kind {
            Media::Mp3 => MediaEncodingProfile::CreateMp3(AudioEncodingQuality::High)?,
            Media::Wav => MediaEncodingProfile::CreateWav(AudioEncodingQuality::High)?,
            _ => {
                let now = MediaEncodingProfile::CreateFromFileAsync(&source)?.join()?.Video()?;
                let limit = if kind == Media::SmallVideo { 720 } else { u32::MAX };
                let (width, height) = fit(now.Width()?, now.Height()?, limit);
                // The profile sets what the encoder is prepared for. Too much for it, and it never ends.
                let profile = MediaEncodingProfile::CreateMp4(match width.min(height) {
                    0..=720 => VideoEncodingQuality::HD720p,
                    721..=1088 => VideoEncodingQuality::HD1080p,
                    _ => VideoEncodingQuality::Uhd2160p,
                })?;
                let video = profile.Video()?;
                video.SetWidth(width)?;
                video.SetHeight(height)?;
                // About 2.5 million bits for 1280 x 720, and more when the old size stays.
                let quality = if kind == Media::SmallVideo { 3 } else { 6 };
                video.SetBitrate((width * height * quality).clamp(400_000, 40_000_000))?;
                profile
            }
        };
        transcoder.PrepareFileTranscodeAsync(&source, &target, &profile)?.join()
    })()
    .map_err(error)?;
    if !prepared.CanTranscode().unwrap_or(false) {
        return Err(match prepared.FailureReason() {
            Ok(TranscodeFailureReason::CodecNotFound) => "Windows tidak punya pembaca untuk jenis file ini. File-nya tidak berubah.".into(),
            _ => "Windows tidak bisa mengubah file ini. File-nya tidak berubah.".into(),
        });
    }
    let work = prepared.TranscodeAsync().map_err(error)?;
    let percent = progress.clone();
    let _ = work.SetProgress(&windows_future::AsyncActionProgressHandler::new(move |_, done| {
        let _ = percent.at(*done as u64, 100);
        Ok(())
    }));
    // Without this a job that Windows never finishes would run until the user gives up.
    const STUCK: Duration = Duration::from_secs(60);
    let mut last = (progress.percent(), Instant::now());
    let mut stuck = false;
    while work.Status().map_err(error)? == AsyncStatus::Started {
        if progress.percent() != last.0 {
            last = (progress.percent(), Instant::now());
        }
        stuck |= last.1.elapsed() > STUCK;
        if stuck || progress.is_stopped() {
            let _ = work.Cancel();
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    let done = work.GetResults();
    if stuck || progress.is_stopped() {
        // Until Windows has let go of the file it cannot be removed.
        std::thread::sleep(Duration::from_millis(300));
    }
    progress.at(100, 100)?;
    if stuck {
        return Err("Windows berhenti di tengah jalan. File aslinya tidak berubah.".into());
    }
    done.map_err(error)
}

/// The shorter side becomes at most `limit`. Video needs even numbers.
fn fit(width: u32, height: u32, limit: u32) -> (u32, u32) {
    let short = width.min(height).max(1);
    let scale = |side: u32| if short > limit { (u64::from(side) * u64::from(limit) / u64::from(short)) as u32 } else { side };
    ((scale(width) & !1).max(2), (scale(height) & !1).max(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_sizes() {
        assert_eq!(fit(1920, 1080, 720), (1280, 720));
        assert_eq!(fit(1080, 2400, 720), (720, 1600));
        assert_eq!(fit(641, 361, 720), (640, 360));
    }

    /// Needs Office and real files: LACI_FILES="a.docx;b.mp4" cargo test -- --ignored converts
    #[test]
    #[ignore]
    fn converts() {
        for file in std::env::var("LACI_FILES").unwrap().split(';') {
            let path = Path::new(file);
            let start = std::time::Instant::now();
            let made = match Group::of(file, false) {
                Group::Video => [Media::SmallVideo, Media::Mp4, Media::Mp3].map(|m| media(path, m, &Progress::default())).to_vec(),
                Group::Music => [Media::Mp3, Media::Wav].map(|m| media(path, m, &Progress::default())).to_vec(),
                Group::Picture => vec![crate::pictures::convert(path, false)],
                _ => vec![office_to_pdf(path)],
            };
            println!("{file}: {:?} {made:?}", start.elapsed());
        }
    }
}

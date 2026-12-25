//! Pictures for files, made by Windows itself. That reuses the thumbnails Explorer
//! already stored and covers every type Windows can preview (photos, video, PDF).

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::SystemTime;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, ReleaseDC,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::core::HSTRING;

/// RGBA with premultiplied alpha.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Job {
    pub path: PathBuf,
    pub size: u32,
    /// The icon of the file type instead of a picture of the content.
    pub icon: bool,
    /// Part of the key, so an edited photo gets a new picture.
    pub modified: Option<SystemTime>,
}

/// More waiting jobs than fit on a screen are leftovers from fast scrolling.
const MAX_WAITING: usize = 200;
const WORKERS: usize = 3;

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Job>,
    known: HashSet<Job>,
}

pub struct Loader {
    shared: Arc<(Mutex<Queue>, Condvar)>,
}

impl Loader {
    /// `done` runs on a worker thread.
    pub fn new(done: impl Fn(Job, Option<Pixels>) + Send + Sync + 'static) -> Self {
        let shared = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let done = Arc::new(done);
        for _ in 0..WORKERS {
            let (shared, done) = (shared.clone(), done.clone());
            thread::spawn(move || {
                // The shell needs COM on every thread that calls it.
                let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                loop {
                    let job = {
                        let (queue, added) = &*shared;
                        let mut queue = queue.lock().unwrap();
                        loop {
                            // Newest first: that is what is on screen now.
                            if let Some(job) = queue.waiting.pop_back() {
                                break job;
                            }
                            queue = added.wait(queue).unwrap();
                        }
                    };
                    let pixels = load(&job);
                    shared.0.lock().unwrap().known.remove(&job);
                    done(job, pixels);
                }
            });
        }
        Self { shared }
    }

    /// Asking again for a waiting job does nothing. Old jobs are dropped when too many
    /// wait; they are asked for again when they scroll back into view.
    pub fn request(&self, job: Job) {
        let (queue, added) = &*self.shared;
        let mut queue = queue.lock().unwrap();
        if queue.known.insert(job.clone()) {
            queue.waiting.push_back(job);
            if queue.waiting.len() > MAX_WAITING
                && let Some(old) = queue.waiting.pop_front()
            {
                queue.known.remove(&old);
            }
            added.notify_one();
        }
    }

    /// Another folder was opened: nothing that waits is needed any more.
    pub fn clear(&self) {
        let mut queue = self.shared.0.lock().unwrap();
        while let Some(job) = queue.waiting.pop_front() {
            queue.known.remove(&job);
        }
    }
}

pub fn load(job: &Job) -> Option<Pixels> {
    let kind = if job.icon { SIIGBF_ICONONLY } else { SIIGBF_THUMBNAILONLY };
    let pixels = shell_image(&job.path, job.size as i32, SIIGBF_RESIZETOFIT | kind).ok()?;
    // For a file that was just deleted Windows draws a blank page, which would then
    // stand for all files of this type.
    (!job.icon || job.path.exists()).then_some(pixels)
}

fn shell_image(path: &Path, size: i32, flags: SIIGBF) -> windows::core::Result<Pixels> {
    unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
        let bitmap = item.GetImage(SIZE { cx: size, cy: size }, flags)?;
        let pixels = read_bitmap(bitmap);
        let _ = DeleteObject(bitmap.into());
        pixels.ok_or_else(windows::core::Error::from_thread)
    }
}

unsafe fn read_bitmap(bitmap: HBITMAP) -> Option<Pixels> {
    let mut info = BITMAP::default();
    let read = unsafe {
        GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some((&raw mut info).cast()))
    };
    if read == 0 || info.bmWidth <= 0 || info.bmHeight <= 0 {
        return None;
    }
    let (width, height) = (info.bmWidth as u32, info.bmHeight as u32);
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: info.bmWidth,
            biHeight: -info.bmHeight, // negative: first row is the top
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let rows = unsafe {
        let screen = GetDC(None);
        let rows = GetDIBits(
            screen,
            bitmap,
            0,
            height,
            Some(rgba.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, screen);
        rows
    };
    if rows == 0 {
        return None;
    }
    // Pictures without transparency come with alpha 0 everywhere.
    let opaque = rgba.chunks_exact(4).all(|p| p[3] == 0);
    // Some icons come with plain alpha: then a color is brighter than its alpha allows.
    let plain = !opaque && rgba.chunks_exact(4).any(|p| p[..3].iter().any(|&c| c > p[3]));
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2); // Windows stores blue first
        if opaque {
            pixel[3] = 255;
        } else if plain {
            let alpha = pixel[3] as u32;
            pixel[..3].iter_mut().for_each(|c| *c = (*c as u32 * alpha / 255) as u8);
        }
    }
    Some(Pixels { width, height, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    /// A plain red 24-bit BMP.
    fn red_bmp(side: u32) -> Vec<u8> {
        let row = (side * 3).div_ceil(4) * 4;
        let mut file = b"BM".to_vec();
        for value in [54 + row * side, 0, 54, 40, side, side, 1 | 24 << 16, 0, row * side, 0, 0, 0, 0] {
            file.extend(value.to_le_bytes());
        }
        for _ in 0..side {
            let mut line: Vec<u8> = [0, 0, 255].repeat(side as usize);
            line.resize(row as usize, 0);
            file.extend(line);
        }
        file
    }

    #[test]
    fn loads_picture_and_icon_and_reports_failure() {
        let dir = std::env::temp_dir().join(format!("laci-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (photo, text) = (dir.join("merah.bmp"), dir.join("catatan.txt"));
        std::fs::write(&photo, red_bmp(300)).unwrap();
        std::fs::write(&text, "halo").unwrap();

        let (send, receive) = mpsc::channel();
        let loader = Loader::new(move |job, pixels| send.send((job, pixels)).unwrap());
        let ask = |path: &Path, icon| {
            loader.request(Job { path: path.into(), size: 96, icon, modified: None });
            receive.recv_timeout(Duration::from_secs(20)).unwrap().1
        };

        let picture = ask(&photo, false).expect("thumbnail");
        assert!(picture.width <= 96 && picture.height <= 96);
        let middle = ((picture.height / 2 * picture.width + picture.width / 2) * 4) as usize;
        let [r, g, b, a] = picture.rgba[middle..middle + 4] else { unreachable!() };
        assert!(r > 240 && g < 15 && b < 15 && a == 255, "{r} {g} {b} {a}");

        let icon = ask(&text, true).expect("icon");
        assert!(icon.rgba.chunks_exact(4).any(|p| p[3] > 0));
        assert!(icon.rgba.chunks_exact(4).all(|p| p[..3].iter().all(|&c| c <= p[3])), "not premultiplied");
        assert!(ask(&dir.join("tidak-ada.png"), false).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

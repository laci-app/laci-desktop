//! Small questions to Windows: known folders, drives, dates, opening a file.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::laptop::Laptop;
use crate::secure::is_print;
use windows::Win32::UI::WindowsAndMessaging::{SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos};
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DwmSetWindowAttribute};
use windows::Win32::UI::Controls::{SetWindowThemeAttribute, WTA_NONCLIENT, WTA_OPTIONS, WTNCA_NODRAWCAPTION};
use windows::Win32::Foundation::{FILETIME, HWND, POINT, SYSTEMTIME};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Storage::FileSystem::{
    FileTimeToLocalFileTime, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::Win32::NetworkManagement::WNet::{RESOURCETYPE_DISK, WNetConnectionDialog, WNetDisconnectDialog};
use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY};
use windows::Win32::UI::Shell::{
    ASSOCF_NONE, ASSOCSTR_COMMAND, AssocQueryStringW, FOLDERID_SkyDrive, SHEmptyRecycleBinW,
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, KNOWN_FOLDER_FLAG,
    SHGetKnownFolderPath, ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SW_SHOWNORMAL};
use windows::core::{GUID, HSTRING, PCWSTR};

const REMOVABLE_DRIVE: u32 = 2;
const REMOTE_DRIVE: u32 = 4;

/// (name, icon, path). Asked from Windows, because OneDrive moves Desktop and Documents.
/// The folder in Downloads for files from a phone.
pub const INBOX: &str = "Dari HP";

pub fn places() -> Vec<(&'static str, &'static str, PathBuf)> {
    let mut places: Vec<_> = [
        ("Desktop", "desktop", FOLDERID_Desktop),
        ("Documents", "document", FOLDERID_Documents),
        ("Downloads", "download", FOLDERID_Downloads),
        ("Pictures", "picture", FOLDERID_Pictures),
        ("Videos", "video", FOLDERID_Videos),
        ("Music", "music", FOLDERID_Music),
        // Only there when it is set up.
        ("OneDrive", "cloud", FOLDERID_SkyDrive),
    ]
    .into_iter()
    .filter_map(|(name, icon, id)| Some((name, icon, known_folder(&id)?)))
    .collect();
    // Everything that came in from a phone. Only there after the first time.
    if let Some(at) = places.iter().position(|p| p.0 == "Downloads") {
        let inbox = places[at].2.join(INBOX);
        if inbox.is_dir() {
            places.insert(at + 1, (INBOX, "phone", inbox));
        }
    }
    places
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let text = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let path = text.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(text.0.cast()));
        path
    }
}

pub struct Drive {
    pub name: String,
    pub path: PathBuf,
    pub remote: bool,
    /// A flash drive or a memory card.
    pub removable: bool,
    /// Free and total bytes. Not asked for network drives, they may be offline.
    pub space: Option<(u64, u64)>,
}

/// Changes when a flash drive is plugged in or pulled out.
pub fn drive_letters() -> u32 {
    unsafe { GetLogicalDrives() }
}

/// Free and total bytes of the drive that holds `path`.
pub fn space(path: &Path) -> Option<(u64, u64)> {
    let (mut free, mut total) = (0, 0);
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(path.as_os_str()), Some(&mut free), Some(&mut total), None) }.ok()?;
    (total > 0).then_some((free, total))
}

pub fn drives() -> Vec<Drive> {
    let present = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|bit| present & (1 << bit) != 0)
        .filter_map(|bit| {
            let letter = (b'A' + bit) as char;
            let root = format!("{letter}:\\");
            let wide = HSTRING::from(root.as_str());
            let kind = unsafe { GetDriveTypeW(&wide) };
            let remote = kind == REMOTE_DRIVE;
            let mut label = [0u16; 64];
            // A network drive may be offline and block for many seconds, so its label is not read.
            if !remote {
                // Fails for a card reader or DVD drive without a disk.
                unsafe { GetVolumeInformationW(&wide, Some(&mut label), None, None, None, None) }.ok()?;
            }
            let end = label.iter().position(|&c| c == 0).unwrap_or(label.len());
            let label = String::from_utf16_lossy(&label[..end]);
            let name = match label.as_str() {
                "" if remote => format!("Jaringan ({letter}:)"),
                "" => format!("Disk ({letter}:)"),
                label => format!("{label} ({letter}:)"),
            };
            let space = if remote { None } else { space(Path::new(&root)) };
            Some(Drive { name, path: root.into(), remote, removable: kind == REMOVABLE_DRIVE, space })
        })
        .chain(phones())
        .collect()
}

/// "Link to Windows" shows the files of a phone as a folder. They are fetched over the
/// network when opened, so like on a network drive nothing there is counted.
fn phones() -> Vec<Drive> {
    let Some(home) = std::env::var_os("USERPROFILE") else { return Vec::new() };
    let Ok(items) = std::fs::read_dir(PathBuf::from(home).join("CrossDevice")) else { return Vec::new() };
    let phone = |item: std::fs::DirEntry| {
        let path = item.path().join("storage");
        let name = item.file_name().to_string_lossy().into_owned();
        path.is_dir().then_some(Drive { name, path, remote: true, removable: false, space: None })
    };
    items.flatten().filter_map(phone).collect()
}

/// Gives the title bar the color of the window and leaves its logo and buttons. The name
/// stays in the taskbar. Windows 10 does not know the color and keeps its own.
pub fn paint_title_bar(window: isize, color: u32) {
    let window = HWND(window as *mut _);
    let hide = WTNCA_NODRAWCAPTION;
    let options = WTA_OPTIONS { dwFlags: hide, dwMask: hide };
    // Windows wants blue first.
    let color = (color & 0xff) << 16 | color & 0xff00 | color >> 16;
    unsafe {
        let _ = SetWindowThemeAttribute(window, WTA_NONCLIENT, (&raw const options).cast(), size_of::<WTA_OPTIONS>() as u32);
        let _ = SetWindowPos(window, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = DwmSetWindowAttribute(window, DWMWA_CAPTION_COLOR, (&raw const color).cast(), size_of::<u32>() as u32);
    }
}

/// Opens a file with the program Windows chose for it, or does something else that
/// Windows knows for its type: "print", "edit", "runas", or what a program added.
/// Can take seconds, so call it on its own thread.
pub fn run(path: &Path, verb: &str) -> bool {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let verb = HSTRING::from(verb);
    let verb = if verb.is_empty() { PCWSTR::null() } else { PCWSTR(verb.as_ptr()) };
    let file = HSTRING::from(path.as_os_str());
    let folder = path.parent().map(|p| HSTRING::from(p.as_os_str())).unwrap_or_default();
    // The thread ends right after this, so Windows may not go on in the background.
    let mut job = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: verb,
        lpFile: PCWSTR(file.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut job) }.is_ok()
}

/// Whether some program can do this with files of this type.
pub fn can(path: &Path, verb: &str) -> bool {
    let Some(end) = path.extension() else { return false };
    let end = HSTRING::from(format!(".{}", end.to_string_lossy()));
    let mut length = 0;
    let _ = unsafe { AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_COMMAND, &end, &HSTRING::from(verb), None, &mut length) };
    length > 1
}

pub fn class_text(key: &str, value: &str) -> Option<String> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let mut text = [0u16; 600];
    let mut bytes = size_of_val(&text) as u32;
    let target = Some(text.as_mut_ptr().cast());
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, &key, &value, RRF_RT_REG_SZ, None, target, Some(&mut bytes)) }.ok().ok()?;
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    Some(String::from_utf16_lossy(&text[..end]))
}

/// The empty document that Office brings along for "New" in Explorer.
pub fn template(end: &str) -> Option<PathBuf> {
    let class = class_text(&format!(".{end}"), "")?;
    let file = PathBuf::from(class_text(&format!(".{end}\\{class}\\ShellNew"), "FileName")?);
    file.is_file().then_some(file)
}

/// Whether a key is down right now, also while Windows runs a drag.
pub fn is_down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(VIRTUAL_KEY(key).0)) < 0 }
}

/// Windows asks before it empties the bin.
pub fn empty_trash(window: isize) -> bool {
    unsafe { SHEmptyRecycleBinW(Some(HWND(window as *mut _)), PCWSTR::null(), 0) }.is_ok()
}

/// The windows of Windows to add or remove a network drive.
pub fn network_drive(window: isize, connect: bool) {
    let window = HWND(window as *mut _);
    unsafe {
        let _ = if connect { WNetConnectionDialog(window, RESOURCETYPE_DISK.0) } else { WNetDisconnectDialog(Some(window), RESOURCETYPE_DISK.0) };
    }
}

/// The mouse, in pixels from the top left of the window's content.
pub fn cursor_in(window: isize) -> (f32, f32) {
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
        let _ = ScreenToClient(HWND(window as *mut _), &mut point);
    }
    (point.x as f32, point.y as f32)
}

/// A file in the folder where the few settings are kept.
pub fn settings_file(name: &str) -> io::Result<PathBuf> {
    let folder = std::env::var_os("APPDATA").ok_or(io::ErrorKind::NotFound)?;
    let folder = PathBuf::from(folder).join("Laci");
    std::fs::create_dir_all(&folder)?;
    Ok(folder.join(name))
}

/// How the user left the window: a line of numbers in this order.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    /// 0 follows Windows, 1 light, 2 dark.
    pub theme: i32,
    pub sort: i32,
    pub down: bool,
    /// 0 cards and table, 1 grid, 2 table.
    pub view: i32,
    pub pane: bool,
    pub hidden: bool,
    pub tile: i32,
    pub parts: i32,
    pub dense: bool,
    pub checks: bool,
    pub kinds: bool,
    pub endings: bool,
    /// Known phones and laptops may send while Laci is open.
    pub ready: bool,
    /// Of the columns type, date and size.
    pub widths: [i32; 3],
}

impl Settings {
    fn parse(text: &str) -> Self {
        // What is missing or broken gets its default.
        let mut numbers = text.split_whitespace().map(|n| n.parse::<i32>().ok());
        let mut next = |default, last| numbers.next().flatten().filter(|n| (0..=last).contains(n)).unwrap_or(default);
        Self {
            theme: next(0, 2),
            sort: next(0, 4),
            down: next(0, 1) == 1,
            view: next(0, 2),
            pane: next(0, 1) == 1,
            hidden: next(0, 1) == 1,
            tile: next(1, 3),
            parts: next(0, 4),
            dense: next(0, 1) == 1,
            checks: next(0, 1) == 1,
            kinds: next(0, 1) == 1,
            endings: next(1, 1) == 1,
            ready: next(0, 1) == 1,
            widths: [110, 130, 80].map(|usual| next(usual, 200).max(60)),
        }
    }

    pub fn load() -> Self {
        let text = settings_file("tema.txt").and_then(std::fs::read_to_string);
        Self::parse(&text.unwrap_or_default())
    }

    fn line(&self) -> String {
        let flag = i32::from;
        let numbers = [
            self.theme, self.sort, flag(self.down), self.view, flag(self.pane), flag(self.hidden),
            self.tile, self.parts, flag(self.dense), flag(self.checks), flag(self.kinds), flag(self.endings), flag(self.ready),
            self.widths[0], self.widths[1], self.widths[2],
        ];
        numbers.map(|n| n.to_string()).join(" ")
    }

    pub fn save(&self) -> io::Result<()> {
        std::fs::write(settings_file("tema.txt")?, self.line())
    }
}

/// The folders that the user put in the sidebar.
pub fn load_pins() -> Vec<PathBuf> {
    let text = settings_file("sematan.txt").and_then(std::fs::read_to_string).unwrap_or_default();
    text.lines().filter(|l| !l.trim().is_empty()).map(PathBuf::from).collect()
}

pub fn save_pins(pins: &[PathBuf]) -> io::Result<()> {
    let lines: Vec<_> = pins.iter().map(|p| p.to_string_lossy()).collect();
    std::fs::write(settings_file("sematan.txt")?, lines.join("\n"))
}

/// A phone or laptop that needs no code.
pub struct Device {
    pub key: String,
    pub name: String,
    /// May look into this laptop and copy from it.
    pub looks: bool,
}

/// A key and a name on each line, with a plus after the key when it may look.
pub fn load_devices() -> Vec<Device> {
    let text = settings_file("perangkat.txt").and_then(std::fs::read_to_string).unwrap_or_default();
    let device = |(key, name): (&str, &str)| Device { key: key.trim_end_matches('+').into(), name: name.into(), looks: key.ends_with('+') };
    text.lines().filter_map(|l| l.split_once(' ')).map(device).collect()
}

pub fn save_devices(devices: &[Device]) -> io::Result<()> {
    let lines: Vec<_> = devices.iter().map(|d| format!("{}{} {}", d.key, if d.looks { "+" } else { "" }, d.name)).collect();
    std::fs::write(settings_file("perangkat.txt")?, lines.join("\n"))
}

/// Laptops that know this one: key, address, print and name on each line.
pub fn load_laptops() -> Vec<Laptop> {
    let text = settings_file("laptop.txt").and_then(std::fs::read_to_string).unwrap_or_default();
    let laptop = |line: &str| {
        let mut parts = line.splitn(4, ' ');
        let (key, address) = (parts.next()?.into(), parts.next()?.parse().ok()?);
        // Lines from before the encryption have no print. Those laptops need a code again.
        let print = parts.next().filter(|p| is_print(p))?.into();
        Some(Laptop { key, address, print, name: parts.next()?.into() })
    };
    text.lines().filter_map(laptop).collect()
}

pub fn save_laptops(laptops: &[Laptop]) -> io::Result<()> {
    let lines: Vec<_> = laptops.iter().map(|l| format!("{} {} {} {}", l.key, l.address, l.print, l.name)).collect();
    std::fs::write(settings_file("laptop.txt")?, lines.join("\n"))
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // 1023.95 would be shown as "1.024,0".
    while value >= 1023.95 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if value < 10.0 && unit > 0 { 1 } else { 0 };
    format!("{value:.digits$} {}", UNITS[unit]).replace('.', ",")
}

pub fn format_time(time: SystemTime) -> String {
    let Some(t) = local(time) else { return String::new() };
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "Mei", "Jun", "Jul", "Agu", "Sep", "Okt", "Nov", "Des"];
    let month = MONTHS[(t.wMonth as usize).clamp(1, 12) - 1];
    let this_year = local(SystemTime::now()).is_some_and(|now| now.wYear == t.wYear);
    if this_year {
        format!("{} {month} {:02}.{:02}", t.wDay, t.wHour, t.wMinute)
    } else {
        format!("{} {month} {}", t.wDay, t.wYear)
    }
}

/// 100 ns steps since 1601 on the clock of this place.
fn local_ticks(time: SystemTime) -> Option<FILETIME> {
    const FROM_1601_TO_1970: u64 = 116_444_736_000_000_000;
    let ticks = time.duration_since(UNIX_EPOCH).ok()?.as_nanos() as u64 / 100 + FROM_1601_TO_1970;
    let utc = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut here = FILETIME::default();
    unsafe { FileTimeToLocalFileTime(&utc, &mut here) }.ok()?;
    Some(here)
}

fn local(time: SystemTime) -> Option<SYSTEMTIME> {
    let mut out = SYSTEMTIME::default();
    unsafe { FileTimeToSystemTime(&local_ticks(time)?, &mut out) }.ok()?;
    Some(out)
}

/// 0 is today, 1 yesterday. Counts midnights, not hours.
pub fn days_ago(time: SystemTime) -> Option<i64> {
    let day = |t: FILETIME| ((u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) / 864_000_000_000) as i64;
    Some(day(local_ticks(SystemTime::now())?) - day(local_ticks(time)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1 KB");
        assert_eq!(format_size(1_363_149), "1,3 MB");
        assert_eq!(format_size(1024 * 1024 - 1), "1,0 MB");
        assert_eq!(format_size(48 << 30), "48 GB");
    }

    #[test]
    fn settings_survive() {
        let old = Settings::parse("2"); // the first version kept only the theme
        assert!(old.theme == 2 && !old.pane && old.view == 0 && old.endings);
        let new = Settings { theme: 1, sort: 4, down: true, view: 2, pane: false, hidden: true, tile: 3, parts: 2, dense: true, checks: false, kinds: true, endings: false, ready: true, widths: [90, 200, 60] };
        assert_eq!(Settings::parse(&new.line()), new);
        assert_eq!(Settings::parse("9 x -1"), Settings::parse(""));
    }

    #[test]
    fn windows_answers() {
        assert!(places().iter().any(|(name, _, path)| *name == "Desktop" && path.is_dir()));
        assert!(drives().iter().any(|d| d.path == Path::new(r"C:\") && !d.remote));
        assert!(!format_time(SystemTime::now()).is_empty());
        let day = std::time::Duration::from_secs(86_400);
        assert_eq!([days_ago(SystemTime::now()), days_ago(SystemTime::now() - day)], [Some(0), Some(1)]);
        assert!(can(Path::new("a.txt"), "open") && !can(Path::new("a.txt"), "tidak-ada-9137") && !can(Path::new("a"), "open"));
    }
}

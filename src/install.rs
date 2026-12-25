//! Laci is its own installer. Named laci-setup.exe, or started with --pasang, it copies
//! itself to the programs of this user, without an administrator. --copot takes it away.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;

use slint::ComponentHandle;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RegDeleteKeyW, RegSetKeyValueW};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_UserProgramFiles};
use windows::core::HSTRING;

use crate::{SetupWindow, dress, shell, system};

/// Where everything goes. The tests use their own.
#[derive(Clone)]
struct Spots {
    home: PathBuf,
    menu: PathBuf,
    desktop: PathBuf,
    key: String,
    /// On the drive of `home`. A running laci.exe can be moved there, but not deleted.
    temp: PathBuf,
}

impl Spots {
    fn real() -> io::Result<Self> {
        let folder = |id| system::known_folder(id).ok_or(io::Error::from(io::ErrorKind::NotFound));
        Ok(Self {
            home: folder(&FOLDERID_UserProgramFiles)?.join("Laci"),
            menu: folder(&FOLDERID_Programs)?.join("Laci.lnk"),
            desktop: folder(&FOLDERID_Desktop)?.join("Laci.lnk"),
            key: r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Laci".into(),
            temp: std::env::temp_dir(),
        })
    }

    fn exe(&self) -> PathBuf {
        self.home.join("laci.exe")
    }
}

/// Moves a program that may be running out of the way.
fn set_aside(exe: &Path, folder: &Path) -> io::Result<PathBuf> {
    sweep(folder);
    let mut last = io::ErrorKind::AlreadyExists.into();
    for old in old_names(folder).filter(|old| !old.exists()) {
        match fs::rename(exe, &old) {
            Ok(()) => return Ok(old),
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn old_names(folder: &Path) -> impl Iterator<Item = PathBuf> {
    (0..10).map(move |n| folder.join(format!("laci.lama-{n}.exe")))
}

/// Deletes the copies that were still running the last time.
fn sweep(folder: &Path) {
    old_names(folder).for_each(|old| drop(fs::remove_file(old)));
}

/// After an update the old program is still there until it is closed.
pub fn sweep_beside_me() {
    if let Some(folder) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        sweep(folder);
    }
}

fn install(spots: &Spots, from: &Path, desktop: bool) -> io::Result<()> {
    let exe = spots.exe();
    fs::create_dir_all(&spots.home)?;
    if fs::canonicalize(from)? != fs::canonicalize(&exe).unwrap_or_default() {
        // Only the contents. A copy by Windows would also carry the mark of the download along,
        // and the installed app would then ask at every start.
        let new = spots.home.join("laci.baru.exe");
        let copied = File::open(from).and_then(|mut from| io::copy(&mut from, &mut File::create(&new)?));
        let swapped = copied.and_then(|_| {
            let old = if exe.exists() { Some(set_aside(&exe, &spots.home)?) } else { None };
            fs::rename(&new, &exe).inspect_err(|_| {
                if let Some(old) = &old {
                    let _ = fs::rename(old, &exe);
                }
            })
        });
        swapped.inspect_err(|_| drop(fs::remove_file(&new)))?;
        sweep(&spots.home);
    }
    shell::make_shortcut(&exe, &spots.menu)?;
    if desktop {
        shell::make_shortcut(&exe, &spots.desktop)?;
    }
    let size = fs::metadata(&exe)?.len() / 1024;
    let command = format!("\"{}\" --copot", exe.display());
    let path = |p: &Path| p.to_string_lossy().into_owned();
    for (name, value) in [
        ("DisplayName", "Laci".into()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").into()),
        ("Publisher", "laci-app".into()),
        ("DisplayIcon", path(&exe)),
        ("InstallLocation", path(&spots.home)),
        ("URLInfoAbout", env!("CARGO_PKG_REPOSITORY").into()),
        ("QuietUninstallString", format!("{command} --diam")),
        ("UninstallString", command),
    ] {
        let text: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        set_value(&spots.key, name, REG_SZ, &text)?;
    }
    for (name, value) in [("EstimatedSize", size as u32), ("NoModify", 1), ("NoRepair", 1)] {
        set_value(&spots.key, name, REG_DWORD, &value.to_le_bytes())?;
    }
    Ok(())
}

fn set_value(key: &str, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> io::Result<()> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, kind.0, Some(data.as_ptr().cast()), data.len() as u32) }.ok()?;
    Ok(())
}

/// Takes away only what `install` made. The entry in Windows goes last, so that a
/// removal that failed can be started again from there.
fn uninstall(spots: &Spots) -> io::Result<()> {
    let exe = spots.exe();
    // Without it no shortcut can be read, and they would stay.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    for link in [&spots.menu, &spots.desktop] {
        // Someone may have made another shortcut with this name.
        if shell::shortcut_target(link).is_ok_and(|target| same_path(&target, &exe)) {
            fs::remove_file(link)?;
        }
    }
    sweep(&spots.home);
    // Temp may be on another drive, and a running program cannot be moved there.
    let away = |old: &Path| set_aside(old, &spots.temp).or_else(|error| spots.home.parent().map_or(Err(error), |beside| set_aside(old, beside)));
    if exe.exists() && fs::remove_file(&exe).is_err() {
        // This very program, or a window that is still open.
        away(&exe)?;
    }
    for old in old_names(&spots.home).filter(|old| old.exists()) {
        away(&old)?;
    }
    // Fails when there is something else inside, and then the folder has to stay.
    let _ = fs::remove_dir(&spots.home);
    let gone = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(&*spots.key)) };
    if gone != ERROR_FILE_NOT_FOUND && gone != ERROR_PATH_NOT_FOUND {
        gone.ok()?;
    }
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn explain(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::StorageFull => "Ruang di drive tidak cukup. Kosongkan sekitar 60 MB, lalu coba lagi.".into(),
        io::ErrorKind::PermissionDenied => "Windows tidak mengizinkan. Tutup semua jendela Laci, lalu coba lagi. Kalau masih gagal, antivirus mungkin menahannya.".into(),
        _ => format!("Coba sekali lagi. Pesan dari Windows: {error}"),
    }
}

/// Is this an installer, or the app itself?
fn wanted(name: &Path, words: &[String]) -> Option<bool> {
    let word = |w: &str| words.iter().any(|x| x == w);
    let setup = name.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("setup"));
    if word("--copot") { Some(false) } else { (setup || word("--pasang")).then_some(true) }
}

/// Installs or removes, when that is what was asked for. `None`: start the app.
pub fn run() -> Option<i32> {
    let me = std::env::current_exe().ok()?;
    let words: Vec<String> = std::env::args_os().skip(1).map(|w| w.to_string_lossy().into_owned()).collect();
    let install_it = wanted(&me, &words)?;
    // Windows starts the removal inside the folder, which could then not be removed.
    let _ = std::env::set_current_dir(std::env::temp_dir());
    let work = move |desktop| Spots::real().and_then(|spots| if install_it { install(&spots, &me, desktop) } else { uninstall(&spots) });
    if words.iter().any(|w| w == "--diam") {
        return Some(work(words.iter().any(|w| w == "--desktop")).is_err().into());
    }
    Some(window(install_it, work).is_err().into())
}

fn window(install_it: bool, work: impl Fn(bool) -> io::Result<()> + Clone + Send + 'static) -> Result<(), slint::PlatformError> {
    let ui = SetupWindow::new()?;
    if install_it {
        ui.set_heading("Install Laci".into());
        ui.set_text("Laci akan muncul di menu Start dan pencarian Windows. Hanya untuk akunmu, tanpa izin administrator.".into());
        ui.set_ok("Install".into());
        ui.set_choice(true);
    } else {
        ui.set_heading("Uninstall Laci?".into());
        ui.set_text("Semua filemu tetap di tempatnya. Setelan Laci juga disimpan, kalau nanti kamu install lagi.".into());
        ui.set_ok("Uninstall".into());
    }
    ui.on_cancelled(|| drop(slint::quit_event_loop()));
    let weak = ui.as_weak();
    ui.on_accepted(move || {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_done() {
            // Only after an installation.
            if let Ok(spots) = Spots::real() {
                let _ = std::process::Command::new(spots.exe()).spawn();
            }
            let _ = slint::quit_event_loop();
            return;
        }
        ui.set_busy(true);
        let (weak, work, desktop) = (weak.clone(), work.clone(), ui.get_desktop());
        // The antivirus may look at the new file for a while.
        thread::spawn(move || {
            let result = work(desktop);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_busy(false);
                match result {
                    Ok(()) => finished(&ui, install_it),
                    Err(error) => {
                        ui.set_heading(if install_it { "Install belum berhasil" } else { "Uninstall belum berhasil" }.into());
                        ui.set_text(explain(&error).into());
                        ui.set_ok("Coba lagi".into());
                        ui.set_choice(false);
                    }
                }
            });
        });
    });
    let theme = system::Settings::load().theme;
    // The window exists only once the event loop runs.
    let _ = ui.as_weak().upgrade_in_event_loop(move |ui| dress(ui.window(), theme, |dark| ui.invoke_use_dark(dark)));
    ui.run()
}

fn finished(ui: &SetupWindow, install_it: bool) {
    ui.set_choice(false);
    ui.set_done(true);
    ui.set_cancel("Tutup".into());
    if install_it {
        ui.set_heading("Laci sudah di-install".into());
        ui.set_text("Mulai sekarang cukup tekan tombol Windows, ketik \"laci\", lalu Enter. File installer-nya boleh dihapus.".into());
        ui.set_ok("Buka Laci".into());
    } else {
        ui.set_heading("Laci sudah di-uninstall".into());
        ui.set_text("Filemu tidak ada yang berubah.".into());
        ui.set_ok("".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};

    fn spots(name: &str) -> (PathBuf, Spots) {
        let root = std::env::temp_dir().join(format!("laci-pasang-{name}-{}", std::process::id()));
        for folder in ["menu", "meja", "temp"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let key = format!(r"Software\Laci tes\{name}-{}", std::process::id());
        let spots = Spots { home: root.join(r"Programs\Laci"), menu: root.join(r"menu\Laci.lnk"), desktop: root.join(r"meja\Laci.lnk"), temp: root.join("temp"), key };
        (root, spots)
    }

    fn value(key: &str, name: &str) -> Option<String> {
        let mut text = [0u16; 512];
        let mut size = size_of_val(&text) as u32;
        unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
        Some(String::from_utf16_lossy(&text[..size as usize / 2 - 1]))
    }

    #[test]
    fn installs_updates_and_removes_only_its_own() {
        let (root, spots) = spots("semua");
        // On a thread of its own, as in the app: nothing is prepared there.
        let uninstall = |spots: &Spots| thread::scope(|s| s.spawn(|| super::uninstall(spots)).join().unwrap());
        let from = root.join("laci-setup.exe");
        fs::write(&from, "satu").unwrap();
        fs::write(root.join("laci-setup.exe:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3").unwrap();
        install(&spots, &from, false).unwrap();
        let exe = spots.exe();
        assert_eq!(fs::read(&exe).unwrap(), b"satu");
        assert!(fs::read(format!("{}:Zone.Identifier", exe.display())).is_err());
        assert!(same_path(&shell::shortcut_target(&spots.menu).unwrap(), &exe) && !spots.desktop.exists());
        assert_eq!(value(&spots.key, "UninstallString").unwrap(), format!("\"{}\" --copot", exe.display()));
        assert_eq!(value(&spots.key, "DisplayVersion").unwrap(), env!("CARGO_PKG_VERSION"));

        // An update, with the icon on the Desktop, and once more from the installed file itself.
        fs::write(&from, "dua").unwrap();
        install(&spots, &from, true).unwrap();
        install(&spots, &exe, false).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"dua");
        assert_eq!(fs::read_dir(&spots.home).unwrap().count(), 1);

        // Somebody's own file in the folder, and a shortcut with our name to something else.
        fs::write(spots.home.join("catatan.txt"), "punya orang").unwrap();
        shell::make_shortcut(&from, &spots.desktop).unwrap();
        uninstall(&spots).unwrap();
        assert!(!exe.exists() && !spots.menu.exists() && spots.desktop.exists());
        assert!(spots.home.join("catatan.txt").exists());
        assert!(value(&spots.key, "DisplayName").is_none());
        uninstall(&spots).unwrap(); // twice does no harm

        fs::remove_file(spots.home.join("catatan.txt")).unwrap();
        install(&spots, &from, true).unwrap();
        uninstall(&spots).unwrap();
        assert!(!spots.home.exists() && !spots.desktop.exists());
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(r"Software\Laci tes")) };
        fs::remove_dir_all(root).unwrap();
    }

    /// A program that runs cannot be overwritten or deleted, only moved.
    #[test]
    fn works_while_the_program_runs() {
        let (root, spots) = spots("jalan");
        let ping = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\ping.exe");
        install(&spots, &ping, false).unwrap();
        let start = || std::process::Command::new(spots.exe()).args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let mut first = start();
        assert!(fs::remove_file(spots.exe()).is_err());
        let from = root.join("baru.exe");
        fs::copy(&ping, &from).unwrap();
        install(&spots, &from, false).unwrap();
        assert!(spots.exe().exists() && spots.home.join("laci.lama-0.exe").exists());
        let mut second = start();
        uninstall(&spots).unwrap();
        assert!(!spots.home.exists() && !spots.menu.exists() && value(&spots.key, "DisplayName").is_none());
        for run in [&mut first, &mut second] {
            assert!(run.try_wait().unwrap().is_none(), "still running");
            run.kill().unwrap();
            run.wait().unwrap();
        }
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(r"Software\Laci tes")) };
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_broken_source_leaves_the_old_program() {
        let (root, spots) = spots("gagal");
        let from = root.join("laci-setup.exe");
        fs::write(&from, "lama").unwrap();
        install(&spots, &from, false).unwrap();
        assert!(install(&spots, &root.join("tidak ada.exe"), false).is_err());
        assert!(install(&spots, &root, false).is_err());
        assert_eq!(fs::read(spots.exe()).unwrap(), b"lama");
        assert_eq!(fs::read_dir(&spots.home).unwrap().count(), 1);
        uninstall(&spots).unwrap();
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(r"Software\Laci tes")) };
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn knows_when_to_install() {
        let ask = |name: &str, words: &[&str]| wanted(Path::new(name), &words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert_eq!(ask(r"C:\x\laci.exe", &[r"D:\setup"]), None);
        assert_eq!(ask(r"C:\setup\laci.exe", &[]), None);
        assert_eq!(ask(r"C:\x\Laci-Setup (1).exe", &[]), Some(true));
        assert_eq!(ask("laci.exe", &["--pasang", "--diam"]), Some(true));
        assert_eq!(ask("laci-setup.exe", &["--copot"]), Some(false));
    }
}

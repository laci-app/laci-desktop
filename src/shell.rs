//! What Windows itself offers for files: its full right-click menu, properties,
//! shortcuts and the recently opened files.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
use windows::Foundation::TypedEventHandler;
use windows::Storage::{IStorageItem, StorageFile};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
    STGM_READ,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, CMF_EXTENDEDVERBS, CMF_NORMAL, CMINVOKECOMMANDINFO, DefSubclassProc, IContextMenu, IContextMenu2,
    IDataTransferManagerInterop,
    ILFree, IShellLinkW, RemoveWindowSubclass, SHCreateShellItemArrayFromIDLists, SHObjectProperties,
    SHOP_FILEPATH, SHParseDisplayName, SLGP_RAWPATH, SetWindowSubclass, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetCursorPos, HMENU, SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM,
};
use windows::core::{AgileReference, HSTRING, Interface, PCSTR, PCWSTR, Result};
use windows_collections::IIterable;

thread_local! {
    /// The menu on screen. Its submenus ("Send to") fill themselves through our window.
    static OPEN: RefCell<Option<IContextMenu2>> = const { RefCell::new(None) };
}

unsafe extern "system" fn forward(
    window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize,
) -> LRESULT {
    if matches!(message, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM) {
        let menu = OPEN.with_borrow(|m| m.clone());
        if menu.is_some_and(|m| unsafe { m.HandleMenuMsg(message, w, l) }.is_ok()) {
            return LRESULT(0);
        }
    }
    unsafe { DefSubclassProc(window, message, w, l) }
}

const FIRST: u32 = 1;

/// Asks Windows and all installed programs for the menu of these files.
fn with_menu<T>(files: &[PathBuf], use_it: impl FnOnce(&IContextMenu, HMENU) -> Result<T>) -> Result<T> {
    let mut ids: Vec<*const ITEMIDLIST> = Vec::new();
    let result = (|| unsafe {
        for file in files {
            let mut id = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(file.as_os_str()), None, &mut id, 0, None)?;
            ids.push(id);
        }
        let menu: IContextMenu = SHCreateShellItemArrayFromIDLists(&ids)?.BindToHandler(None, &BHID_SFUIObject)?;
        let popup = CreatePopupMenu()?;
        let filled = menu.QueryContextMenu(popup, 0, FIRST, 0x7fff, CMF_NORMAL | CMF_EXTENDEDVERBS).ok();
        let result = filled.and_then(|()| use_it(&menu, popup));
        let _ = DestroyMenu(popup);
        result
    })();
    for id in ids {
        unsafe { ILFree(Some(id)) };
    }
    result
}

/// `what` is the number of an entry or the name of a command.
fn invoke(menu: &IContextMenu, window: HWND, what: PCSTR) -> Result<()> {
    unsafe {
        menu.InvokeCommand(&CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd: window,
            lpVerb: what,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        })
    }
}

/// Shows the menu that Explorer has for these files, at the mouse. Returns when it is
/// closed. Must run on the window's thread, outside of a Slint callback.
pub fn windows_menu(window: isize, files: &[PathBuf]) -> Result<()> {
    let window = HWND(window as *mut _);
    with_menu(files, |menu, popup| {
        let picked = unsafe {
            OPEN.set(menu.cast().ok());
            let _ = SetWindowSubclass(window, Some(forward), 1, 0);
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON).0;
            let picked = TrackPopupMenuEx(popup, flags, at.x, at.y, window, None).0 as u32;
            let _ = RemoveWindowSubclass(window, Some(forward), 1);
            OPEN.set(None);
            picked
        };
        if picked < FIRST {
            return Ok(()); // closed without a choice
        }
        invoke(menu, window, PCSTR((picked - FIRST) as usize as *const u8))
    })
}

/// Does one thing from that menu without showing it, for example "eject".
pub fn command(window: isize, files: &[PathBuf], name: &str) -> Result<()> {
    let name = std::ffi::CString::new(name).expect("names have no zero in them");
    with_menu(files, |menu, _| invoke(menu, HWND(window as *mut _), PCSTR(name.as_ptr().cast())))
}

thread_local! {
    /// Answers the share window with the files. The one before it has to go first.
    static SHARING: RefCell<Option<(DataTransferManager, i64)>> = const { RefCell::new(None) };
}

/// These files as Windows wants them for sharing. Not on the thread of the window.
pub fn to_share(files: &[PathBuf]) -> Result<Vec<AgileReference<IStorageItem>>> {
    let item = |f: &PathBuf| StorageFile::GetFileFromPathAsync(&HSTRING::from(f.as_os_str()))?.join()?.cast();
    files.iter().map(|f| AgileReference::new(&item(f)?)).collect()
}

/// Opens the share window. The entry in the menu of Windows cannot be used for this: it
/// takes its window from Explorer and answers "Invalid window handle" everywhere else.
pub fn share(window: isize, title: String, files: Vec<AgileReference<IStorageItem>>) -> Result<()> {
    let window = HWND(window as *mut _);
    let windows = windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>()?;
    let manager: DataTransferManager = unsafe { windows.GetForWindow(window) }?;
    if let Some((old, token)) = SHARING.take() {
        let _ = old.RemoveDataRequested(token);
    }
    let answer = TypedEventHandler::new(move |_, asked: windows::core::Ref<DataRequestedEventArgs>| {
        let data = asked.ok()?.Request()?.Data()?;
        data.Properties()?.SetTitle(&HSTRING::from(&title))?;
        let files: Result<Vec<Option<IStorageItem>>> = files.iter().map(|f| f.resolve().map(Some)).collect();
        data.SetStorageItems(&IIterable::from(files?), true)
    });
    let token = manager.DataRequested(&answer)?;
    SHARING.set(Some((manager, token)));
    unsafe { windows.ShowShareUIForWindow(window) }
}

/// Must run on a thread that stays alive, because the window belongs to it.
pub fn properties(window: isize, file: &Path) -> bool {
    let window = Some(HWND(window as *mut _));
    unsafe { SHObjectProperties(window, SHOP_FILEPATH, &HSTRING::from(file.as_os_str()), PCWSTR::null()) }.as_bool()
}

pub fn make_shortcut(target: &Path, link: &Path) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let shortcut: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shortcut.SetPath(&HSTRING::from(target.as_os_str()))?;
        shortcut.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
    }
}

/// Where a shortcut points to. Nothing is searched or repaired, so this is quick.
pub fn shortcut_target(link: &Path) -> Result<PathBuf> {
    unsafe {
        let shortcut: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shortcut.cast::<IPersistFile>()?.Load(&HSTRING::from(link.as_os_str()), STGM_READ)?;
        let mut path = [0u16; 1024];
        shortcut.GetPath(&mut path, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
        Ok(PathBuf::from(String::from_utf16_lossy(&path[..end])))
    }
}

/// The folder that a shortcut opens. `None` for everything else.
pub fn folder_of_shortcut(link: &Path) -> Option<PathBuf> {
    link.extension().filter(|e| e.eq_ignore_ascii_case("lnk"))?;
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    shortcut_target(link).ok().filter(|target| target.is_dir())
}

/// The newest files in the list of recent files. More only makes the list slow to open.
const RECENT_FILES: usize = 100;

/// Files opened lately in any program, newest first. Windows keeps a shortcut for each,
/// often more than a thousand, and reading one takes about a millisecond.
pub fn recent() -> Vec<PathBuf> {
    const THREADS: usize = 4;
    let Some(folder) = std::env::var_os("APPDATA") else { return Vec::new() };
    let folder = PathBuf::from(folder).join(r"Microsoft\Windows\Recent");
    let Ok(items) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut links: Vec<(SystemTime, PathBuf)> = items
        .flatten()
        .filter(|i| i.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")))
        .filter_map(|i| Some((i.metadata().ok()?.modified().ok()?, i.path())))
        .collect();
    links.sort_unstable_by(|a, b| b.cmp(a));
    let (mut seen, mut files) = (std::collections::HashSet::new(), Vec::new());
    for part in links.chunks(RECENT_FILES) {
        std::thread::scope(|scope| {
            let workers: Vec<_> = part.chunks(part.len().div_ceil(THREADS)).map(|links| scope.spawn(|| targets(links))).collect();
            let found = workers.into_iter().flat_map(|w| w.join().unwrap_or_default());
            files.extend(found.filter(|path| seen.insert(path.clone())));
        });
        if files.len() >= RECENT_FILES {
            break;
        }
    }
    files.truncate(RECENT_FILES);
    files
}

fn targets(links: &[(SystemTime, PathBuf)]) -> Vec<PathBuf> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let found = links.iter().filter_map(|(_, link)| shortcut_target(link).ok());
    // A server that is off would block for many seconds.
    found.filter(|path| !path.to_string_lossy().starts_with(r"\\") && path.is_file()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the commands in the menu of Windows.
    fn commands(files: &[PathBuf]) -> Vec<String> {
        use windows::Win32::UI::Shell::GCS_VERBW;
        use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemID};
        let names = with_menu(files, |menu, popup| unsafe {
            Ok((0..GetMenuItemCount(Some(popup))).filter_map(|i| {
                let id = GetMenuItemID(popup, i);
                (FIRST..0x7fff).contains(&id).then_some(())?;
                let mut text = [0u16; 200];
                let target = windows::core::PSTR(text.as_mut_ptr().cast());
                menu.GetCommandString((id - FIRST) as usize, GCS_VERBW, None, target, text.len() as u32).ok()?;
                let end = text.iter().position(|&c| c == 0)?;
                Some(String::from_utf16_lossy(&text[..end]))
            }).collect())
        });
        names.unwrap()
    }

    /// Only the time and the count, no names: cargo test -- --ignored --nocapture recent_speed
    #[test]
    #[ignore]
    fn recent_speed() {
        let start = std::time::Instant::now();
        println!("terbaru: {} file dalam {:?}", recent().len(), start.elapsed());
    }

    /// Prints them, to look up a name: cargo test -- --ignored --nocapture command_names
    #[test]
    #[ignore]
    fn command_names() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for file in std::env::var("LACI_FILES").unwrap().split(';') {
            println!("{file}: {:?}", commands(&[file.into()]));
        }
    }

    #[test]
    fn shortcut_points_to_its_file() {
        let folder = std::env::temp_dir().join(format!("laci-pintasan-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (file, link) = (folder.join("Surat é.txt"), folder.join("Surat.lnk"));
        std::fs::write(&file, "x").unwrap();
        make_shortcut(&file, &link).unwrap();
        assert_eq!(shortcut_target(&link).unwrap().file_name(), file.file_name());
        let names = commands(std::slice::from_ref(&file));
        assert!(names.iter().any(|n| n == "properties") && names.iter().any(|n| n == "delete"), "{names:?}");
        recent(); // must not panic, whatever is in there
        std::fs::remove_dir_all(folder).unwrap();
    }
}

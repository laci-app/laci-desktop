//! Which programs can open a file or a folder: what Windows recommends for the type, and
//! what installed programs added to the menus. The registry is only read.

use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
use windows::Win32::System::Registry::{HKEY, HKEY_CLASSES_ROOT, KEY_READ, RegCloseKey, RegEnumKeyW, RegOpenKeyExW};
use windows::Win32::UI::Shell::{
    ASSOC_FILTER_RECOMMENDED, BHID_DataObject, IAssocHandler, IShellItem, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO,
    SHAssocEnumHandlers, SHCreateItemFromParsingName, SHLoadIndirectString, SHOpenWithDialog,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, Result};

use crate::entry::Group;
use crate::shell;
use crate::system::class_text;

pub struct Program {
    pub name: String,
    /// The file name of the program in small letters, so that none is listed twice.
    exe: String,
    how: How,
}

enum How {
    /// Recommended by Windows for this type.
    Handler(IAssocHandler),
    /// An entry that the program added to the menu of all files or folders.
    Verb(String),
    Exe(PathBuf),
}

/// Editors that are known to Windows but often add nothing to its menus.
/// The last one tells whether it opens a whole folder.
const EDITORS: [(&str, &str, bool); 7] = [
    ("Zed.exe", "Zed", true),
    ("Code.exe", "VS Code", true),
    ("Cursor.exe", "Cursor", true),
    ("Windsurf.exe", "Windsurf", true),
    ("Antigravity.exe", "Antigravity", true),
    ("sublime_text.exe", "Sublime Text", true),
    ("notepad++.exe", "Notepad++", false),
];

pub fn for_file(path: &Path) -> Vec<Program> {
    let mut list = handlers(path);
    let more = verbs(r"*\shell");
    if matches!(Group::of(&path.to_string_lossy(), false), Group::Text | Group::Other) {
        let notepad = Program { name: "Notepad".into(), exe: "notepad.exe".into(), how: How::Exe("notepad.exe".into()) };
        add(&mut list, [notepad]);
        add(&mut list, more);
        add(&mut list, editors(false));
    } else {
        add(&mut list, more);
    }
    list
}

pub fn for_folder() -> Vec<Program> {
    let mut list = Vec::new();
    add(&mut list, editors(true));
    add(&mut list, verbs(r"Directory\shell"));
    list
}

fn add(list: &mut Vec<Program>, more: impl IntoIterator<Item = Program>) {
    for new in more {
        if list.iter().all(|old| old.exe != new.exe && !old.name.eq_ignore_ascii_case(&new.name)) {
            list.push(new);
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn handlers(path: &Path) -> Vec<Program> {
    let Some(end) = path.extension() else { return Vec::new() };
    let end = HSTRING::from(format!(".{}", end.to_string_lossy()));
    let mut list = Vec::new();
    let Ok(all) = (unsafe { SHAssocEnumHandlers(&end, ASSOC_FILTER_RECOMMENDED) }) else { return list };
    let mut next = [None];
    while unsafe { all.Next(&mut next, None) }.is_ok()
        && let Some(handler) = next[0].take()
    {
        let (name, exe) = unsafe { (handler.GetUIName().map(own), handler.GetName().map(own)) };
        if let (Ok(name), Ok(exe)) = (name, exe) {
            add(&mut list, [Program { name, exe: file_name(Path::new(&exe)), how: How::Handler(handler) }]);
        }
    }
    list
}

fn own(text: PWSTR) -> String {
    unsafe {
        let result = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast()));
        result
    }
}

fn editors(folders: bool) -> Vec<Program> {
    let known = EDITORS.iter().filter(|e| e.2 || !folders);
    let found = known.filter_map(|(exe, name, _)| {
        let path = program_in(&class_text(&format!(r"Applications\{exe}\shell\open\command"), "")?)?;
        path.is_file().then(|| Program { name: (*name).into(), exe: exe.to_lowercase(), how: How::Exe(path) })
    });
    found.collect()
}

/// The entries that Explorer would show below this key.
fn verbs(key: &str) -> Vec<Program> {
    let found = names_below(key).into_iter().filter_map(|verb| {
        let here = format!(r"{key}\{verb}");
        let hidden = ["Extended", "LegacyDisable", "ProgrammaticAccessOnly", "HideBasedOnVelocityId"];
        if hidden.iter().any(|value| class_has(&here, value)) {
            return None;
        }
        let path = program_in(&class_text(&format!(r"{here}\command"), "")?)?;
        // An uninstalled program may leave its entry behind.
        if path.is_absolute() && !path.is_file() {
            return None;
        }
        let label = class_text(&here, "MUIVerb").or_else(|| class_text(&here, "")).filter(|l| !l.is_empty());
        let name = label.map_or_else(|| verb.clone(), |l| plain(&l));
        // Several entries may start one program in different ways.
        Some(Program { name, exe: format!("{} {verb}", file_name(&path)), how: How::Verb(verb) })
    });
    let mut list: Vec<Program> = found.collect();
    // One entry of a program has its bare name, so that `add` finds it again.
    for i in 0..list.len() {
        let exe = list[i].exe.split(".exe ").next().map(|e| format!("{e}.exe")).unwrap_or_default();
        if list.iter().all(|p| p.exe != exe) {
            list[i].exe = exe;
        }
    }
    list
}

fn class_has(key: &str, value: &str) -> bool {
    use windows::Win32::System::Registry::{RRF_RT_ANY, RegGetValueW};
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, &HSTRING::from(key), &HSTRING::from(value), RRF_RT_ANY, None, None, None) }.is_ok()
}

fn names_below(key: &str) -> Vec<String> {
    let (mut open, mut names) = (HKEY::default(), Vec::new());
    unsafe {
        if RegOpenKeyExW(HKEY_CLASSES_ROOT, &HSTRING::from(key), None, KEY_READ, &mut open).is_err() {
            return names;
        }
        let mut name = [0u16; 256];
        while RegEnumKeyW(open, names.len() as u32, Some(&mut name)).is_ok() {
            let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            names.push(String::from_utf16_lossy(&name[..end]));
        }
        let _ = RegCloseKey(open);
    }
    names
}

/// The program in a command like `"C:\x\y.exe" "%1"`. The quotes may be missing.
fn program_in(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let path = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => match command.to_ascii_lowercase().find(".exe") {
            Some(at) => &command[..at + 4],
            None => command.split(' ').next()?,
        },
    };
    (!path.is_empty()).then(|| path.into())
}

/// A label may point to a text inside a DLL, and has & before the letter for Alt.
fn plain(label: &str) -> String {
    let mut text = [0u16; 200];
    let found = label.starts_with('@') && unsafe { SHLoadIndirectString(&HSTRING::from(label), &mut text, None) }.is_ok();
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    let label = if found { String::from_utf16_lossy(&text[..end]) } else { label.to_owned() };
    label.replace("&&", "\0").replace('&', "").replace('\0', "&")
}

impl Program {
    /// On the thread of the window, outside of a Slint callback.
    pub fn open(&self, window: isize, path: &Path) -> std::result::Result<(), String> {
        match &self.how {
            How::Handler(handler) => unsafe {
                let item: Result<IShellItem> = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None);
                let data: Result<IDataObject> = item.and_then(|i| i.BindToHandler(None, &BHID_DataObject));
                data.and_then(|data| handler.Invoke(&data)).map_err(|e| e.message())
            },
            How::Verb(verb) => shell::command(window, &[path.to_owned()], verb).map_err(|e| e.message()),
            How::Exe(exe) => Command::new(exe).arg(path).spawn().map(drop).map_err(|e| e.to_string()),
        }
    }
}

/// The window of Windows with all programs. On the thread of the window, as above.
pub fn choose(window: isize, path: &Path) -> Result<()> {
    let file = HSTRING::from(path.as_os_str());
    let ask = OPENASINFO { pcszFile: PCWSTR(file.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC };
    match unsafe { SHOpenWithDialog(Some(HWND(window as *mut _)), &ask) } {
        Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_commands_and_labels() {
        let exe = |c: &str| program_in(c).unwrap().to_string_lossy().into_owned();
        assert_eq!(exe(r#""C:\A b\c.exe" "%1""#), r"C:\A b\c.exe");
        assert_eq!(exe(r"C:\A b\C.EXE -x %V"), r"C:\A b\C.EXE");
        assert_eq!(exe("cmd /c x"), "cmd");
        assert!(program_in("").is_none());
        assert_eq!(plain("Open w&ith A && B"), "Open with A & B");
    }

    /// Every type has at least Notepad or a program of Windows, and none twice.
    /// To read them: cargo test -- --nocapture lists_programs
    #[test]
    fn lists_programs() {
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
        for list in ["a.txt", "a.jpg", "a.pdf", "a.tidakada"].map(|f| for_file(Path::new(f))).into_iter().chain([for_folder()]) {
            let mut names: Vec<_> = list.iter().map(|p| p.name.to_lowercase()).collect();
            println!("{names:?}");
            names.sort();
            names.dedup();
            assert_eq!(names.len(), list.len());
        }
        assert!(!for_file(Path::new("a.txt")).is_empty() && !for_file(Path::new("a.tidakada")).is_empty());
    }
}

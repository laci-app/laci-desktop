//! Changing files. All of it goes through `IFileOperation`, the engine Explorer uses:
//! it shows progress with a cancel button, asks before replacing, and can ask for
//! administrator rights.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::UI::Shell::{
    FILEOPERATION_FLAGS, FOF_NO_UI, FOF_NOCONFIRMMKDIR, FOF_RENAMEONCOLLISION, FOF_WANTNUKEWARNING,
    FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, Result, implement};

#[derive(Clone, Debug)]
pub enum Change {
    Copy { files: Vec<PathBuf>, to: PathBuf },
    Move { files: Vec<PathBuf>, to: PathBuf },
    /// To the Recycle Bin.
    Delete(Vec<PathBuf>),
    /// For good. Windows asks first.
    Destroy(Vec<PathBuf>),
    /// Old path and new name.
    Rename(Vec<(PathBuf, String)>),
    NewFolder { parent: PathBuf, name: String },
    /// Old path and full new path. Used by undo and by tidying up.
    MoveEach(Vec<(PathBuf, PathBuf)>),
}

/// What really happened, item by item, so that it can be taken back.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Done {
    /// Where each item was and where it is now.
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub created: Vec<PathBuf>,
    /// Deleted for good, for example on a network drive without a Recycle Bin.
    pub gone: usize,
    /// The user cancelled, or some items failed.
    pub incomplete: bool,
}

impl Done {
    pub fn undo(&self) -> Vec<Change> {
        let mut changes = Vec::new();
        if !self.created.is_empty() {
            changes.push(Change::Delete(self.created.clone()));
        }
        if !self.moved.is_empty() {
            let back = self.moved.iter().rev().map(|(from, to)| (to.clone(), from.clone()));
            changes.push(Change::MoveEach(back.collect()));
        }
        changes
    }

    pub fn is_empty(&self) -> bool {
        self.moved.is_empty() && self.created.is_empty() && self.gone == 0
    }
}

/// Blocks until done, so call it on its own thread. `owner` is the window handle that
/// the progress window belongs to; `None` never shows anything (for tests).
pub fn run(change: &Change, owner: Option<isize>) -> Result<Done> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        let mut flags = FOF_NOCONFIRMMKDIR;
        match owner {
            Some(window) => operation.SetOwnerWindow(HWND(window as *mut _))?,
            None => flags |= FOF_NO_UI,
        }
        flags |= match change {
            // Windows asks first when something is too big for the Recycle Bin.
            Change::Delete(_) => FILEOPERATION_FLAGS(FOFX_RECYCLEONDELETE.0) | FOF_WANTNUKEWARNING,
            // Pasting next to the original makes "nama - Copy".
            Change::Copy { files, to } if files.iter().any(|f| f.parent() == Some(to)) => {
                FOF_RENAMEONCOLLISION
            }
            Change::NewFolder { .. } | Change::MoveEach(_) => FOF_RENAMEONCOLLISION,
            _ => FILEOPERATION_FLAGS(0),
        };
        operation.SetOperationFlags(flags)?;

        let mut skipped = false;
        // One item that is gone must not stop the others.
        let mut each = |path: &Path, add: &dyn Fn(&IShellItem) -> Result<()>| {
            skipped |= shell_item(path).and_then(|item| add(&item)).is_err();
        };
        match change {
            Change::Copy { files, to } => {
                let to = shell_item(to)?;
                for file in files {
                    each(file, &|item| operation.CopyItem(item, &to, PCWSTR::null(), None));
                }
            }
            Change::Move { files, to } => {
                let target = shell_item(to)?;
                for file in files.iter().filter(|f| f.parent() != Some(to)) {
                    each(file, &|item| operation.MoveItem(item, &target, PCWSTR::null(), None));
                }
            }
            Change::Delete(files) | Change::Destroy(files) => {
                for file in files {
                    each(file, &|item| operation.DeleteItem(item, None));
                }
            }
            Change::Rename(files) => {
                for (file, name) in files {
                    each(file, &|item| operation.RenameItem(item, &HSTRING::from(name), None));
                }
            }
            Change::NewFolder { parent, name } => {
                const FOLDER: u32 = 0x10;
                let parent = shell_item(parent)?;
                operation.NewItem(&parent, FOLDER, &HSTRING::from(name), PCWSTR::null(), None)?;
            }
            Change::MoveEach(files) => {
                for (from, to) in files {
                    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else { continue };
                    let _ = std::fs::create_dir_all(folder);
                    each(from, &|item| {
                        operation.MoveItem(item, &shell_item(folder)?, &HSTRING::from(name), None)
                    });
                }
            }
        }

        let done = Rc::new(RefCell::new(Done::default()));
        let sink: IFileOperationProgressSink = Sink(done.clone()).into();
        let cookie = operation.Advise(&sink)?;
        let result = operation.PerformOperations();
        let _ = operation.Unadvise(cookie);
        let aborted = operation.GetAnyOperationsAborted().is_ok_and(|b| b.as_bool());
        let mut done = done.take();
        done.incomplete |= skipped || aborted || result.is_err();
        // With nothing done the reason matters. After a cancel there is none to tell.
        match result {
            Err(error) if done.is_empty() && !aborted => Err(error),
            _ => Ok(done),
        }
    }
}

fn shell_item(path: &Path) -> Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None) }
}

fn path_of(item: Ref<IShellItem>) -> Option<PathBuf> {
    unsafe {
        let text = item.as_ref()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = text.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(text.0.cast()));
        path
    }
}

#[implement(IFileOperationProgressSink)]
struct Sink(Rc<RefCell<Done>>);

impl Sink_Impl {
    fn moved(&self, from: Option<PathBuf>, to: Ref<IShellItem>, result: HRESULT) {
        let mut done = self.0.borrow_mut();
        match (from, path_of(to)) {
            (Some(from), Some(to)) if result.is_ok() => done.moved.push((from, to)),
            _ => done.incomplete = true,
        }
    }

    fn created(&self, item: Ref<IShellItem>, result: HRESULT) {
        let mut done = self.0.borrow_mut();
        match path_of(item) {
            Some(path) if result.is_ok() => done.created.push(path),
            _ => done.incomplete = true,
        }
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PostRenameItem(&self, _: u32, item: Ref<IShellItem>, _: &PCWSTR, result: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        self.moved(path_of(item), new, result);
        Ok(())
    }
    fn PostMoveItem(&self, _: u32, item: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, result: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        self.moved(path_of(item), new, result);
        Ok(())
    }
    fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, result: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        self.created(new, result);
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, item: Ref<IShellItem>, result: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        if result.is_ok() && new.is_none() {
            self.0.borrow_mut().gone += 1;
        } else {
            self.moved(path_of(item), new, result);
        }
        Ok(())
    }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, result: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        self.created(new, result);
        Ok(())
    }

    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Why Windows would refuse this name, or `None` if it is fine.
pub fn name_problem(name: &str) -> Option<&'static str> {
    const RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_lowercase();
    let numbered = (stem.starts_with("com") || stem.starts_with("lpt"))
        && stem.len() == 4
        && stem.ends_with(|c: char| c.is_ascii_digit());
    if name.trim().is_empty() {
        Some("Nama tidak boleh kosong.")
    } else if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) || name.contains(char::is_control) {
        Some("Nama tidak boleh memuat \\ / : * ? \" < > |")
    } else if name.ends_with(['.', ' ']) {
        Some("Nama tidak boleh berakhir dengan titik atau spasi.")
    } else if RESERVED.contains(&stem.as_str()) || numbered {
        Some("Nama ini dipakai oleh Windows. Pilih nama lain.")
    } else if name.encode_utf16().count() > 255 {
        Some("Nama terlalu panjang.")
    } else {
        None
    }
}

/// A path in `folder` that is still free: "nama.pdf", then "nama (2).pdf".
pub fn free_path(folder: &Path, stem: &str, extension: &str) -> PathBuf {
    let dot = if extension.is_empty() { "" } else { "." };
    (1..)
        .map(|n| match n {
            1 => folder.join(format!("{stem}{dot}{extension}")),
            n => folder.join(format!("{stem} ({n}){dot}{extension}")),
        })
        .find(|path| path.symlink_metadata().is_err())
        .expect("an unused number exists")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("laci-ops-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("tujuan")).unwrap();
        root
    }

    fn undo(done: &Done) {
        for change in done.undo() {
            assert!(!run(&change, None).unwrap().incomplete);
        }
    }

    #[test]
    fn delete_goes_to_the_recycle_bin_and_comes_back() {
        let root = folder("hapus");
        let (file, dir) = (root.join("Surat é.txt"), root.join("map"));
        fs::write(&file, "isi penting").unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("dalam.txt"), "dalam").unwrap();

        let done = run(&Change::Delete(vec![file.clone(), dir.clone()]), None).unwrap();
        assert!(!file.exists() && !dir.exists());
        assert_eq!((done.moved.len(), done.gone, done.incomplete), (2, 0, false), "{done:?}");
        undo(&done);
        assert_eq!(fs::read_to_string(&file).unwrap(), "isi penting");
        assert_eq!(fs::read_to_string(dir.join("dalam.txt")).unwrap(), "dalam");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn destroyed_files_are_gone() {
        let root = folder("musnah");
        let file = root.join("a.txt");
        fs::write(&file, "x").unwrap();
        let done = run(&Change::Destroy(vec![file.clone()]), None).unwrap();
        assert!(!file.exists() && done.gone == 1 && done.undo().is_empty(), "{done:?}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_move_rename_and_new_folder() {
        let root = folder("salin");
        let (file, to) = (root.join("a.txt"), root.join("tujuan"));
        fs::write(&file, "satu").unwrap();

        // Next to the original: a second file, and the original stays.
        let same = run(&Change::Copy { files: vec![file.clone()], to: root.clone() }, None).unwrap();
        assert_eq!(same.created.len(), 1);
        assert!(same.created[0] != file && file.exists() && same.created[0].exists());
        undo(&same);
        assert!(file.exists() && !same.created[0].exists());

        let moved = run(&Change::Move { files: vec![file.clone()], to: to.clone() }, None).unwrap();
        assert!(!file.exists() && to.join("a.txt").exists());
        undo(&moved);
        assert!(file.exists() && !to.join("a.txt").exists());

        // Only the case changes.
        let renamed = run(&Change::Rename(vec![(file.clone(), "A.txt".into())]), None).unwrap();
        assert_eq!(renamed.moved, [(file.clone(), root.join("A.txt"))]);

        let make = Change::NewFolder { parent: root.clone(), name: "Folder baru".into() };
        let first = run(&make, None).unwrap();
        let second = run(&make, None).unwrap();
        assert!(first.created[0].is_dir() && second.created[0].is_dir());
        assert_ne!(first.created, second.created);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_file_does_not_stop_the_rest() {
        let root = folder("sebagian");
        fs::write(root.join("ada.txt"), "x").unwrap();
        let files = vec![root.join("hilang.txt"), root.join("ada.txt")];
        let done = run(&Change::Move { files, to: root.join("tujuan") }, None).unwrap();
        assert!(done.incomplete && root.join("tujuan/ada.txt").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_folder_cannot_go_into_itself() {
        let root = folder("diri");
        fs::write(root.join("tujuan/x.txt"), "x").unwrap();
        let change = Change::Move { files: vec![root.clone()], to: root.join("tujuan") };
        assert!(run(&change, None).map_or(true, |d| d.incomplete));
        assert_eq!(fs::read_to_string(root.join("tujuan/x.txt")).unwrap(), "x");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names() {
        for good in ["Laporan 1.pdf", ".env", "komputer", "é.txt", "com.txt"] {
            assert_eq!(name_problem(good), None, "{good}");
        }
        for bad in ["", "  ", "a/b", "a:b", "x.", "x ", "con", "CON.txt", "lpt1", "a\nb"] {
            assert!(name_problem(bad).is_some(), "{bad}");
        }
        assert!(name_problem(&"a".repeat(256)).is_some());
    }

    #[test]
    fn free_names() {
        let root = folder("bebas");
        assert_eq!(free_path(&root, "a", "pdf"), root.join("a.pdf"));
        fs::write(root.join("a.pdf"), "").unwrap();
        assert_eq!(free_path(&root, "a", "pdf"), root.join("a (2).pdf"));
        fs::remove_dir_all(root).unwrap();
    }
}

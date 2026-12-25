//! Copy and paste of files, shared with Explorer and other programs.

use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::core::{Result, w};

const CF_HDROP: u32 = 15;
const COPY: u32 = 1;
const MOVE: u32 = 2;

struct Open;

impl Open {
    fn new(owner: isize) -> Result<Self> {
        unsafe { OpenClipboard(Some(HWND(owner as *mut _)))? };
        Ok(Self)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

pub fn put(files: &[PathBuf], cut: bool, owner: isize) -> Result<()> {
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT::default(),
        fNC: false.into(),
        fWide: true.into(),
    };
    let mut bytes = unsafe {
        std::slice::from_raw_parts((&raw const header).cast::<u8>(), size_of::<DROPFILES>()).to_vec()
    };
    for file in files {
        bytes.extend(file.as_os_str().encode_wide().chain([0]).flat_map(u16::to_le_bytes));
    }
    bytes.extend([0, 0]);

    let _open = Open::new(owner)?;
    unsafe {
        EmptyClipboard()?;
        set(CF_HDROP, &bytes)?;
        set(effect_format(), &(if cut { MOVE } else { COPY }).to_le_bytes())
    }
}

pub fn put_text(text: &str, owner: isize) -> Result<()> {
    const CF_UNICODETEXT: u32 = 13;
    let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let _open = Open::new(owner)?;
    unsafe {
        EmptyClipboard()?;
        set(CF_UNICODETEXT, &bytes)
    }
}

/// The files on the clipboard, and whether they were cut.
pub fn get(owner: isize) -> Option<(Vec<PathBuf>, bool)> {
    unsafe {
        IsClipboardFormatAvailable(CF_HDROP).ok()?;
        let _open = Open::new(owner).ok()?;
        let drop = HDROP(GetClipboardData(CF_HDROP).ok()?.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let files = (0..count).map(|i| {
            let mut text = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
            let length = DragQueryFileW(drop, i, Some(&mut text)) as usize;
            PathBuf::from(std::ffi::OsString::from_wide(&text[..length]))
        });
        let files: Vec<PathBuf> = files.collect();
        let cut = GetClipboardData(effect_format()).is_ok_and(|handle| {
            let memory = HGLOBAL(handle.0);
            let data = GlobalLock(memory).cast::<u32>();
            let cut = !data.is_null() && GlobalSize(memory) >= 4 && data.read_unaligned() & MOVE != 0;
            let _ = GlobalUnlock(memory);
            cut
        });
        (!files.is_empty()).then_some((files, cut))
    }
}

pub fn has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP).is_ok() }
}

/// After moving cut files their old paths are of no use.
pub fn clear(owner: isize) {
    if let Ok(_open) = Open::new(owner) {
        let _ = unsafe { EmptyClipboard() };
    }
}

fn effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
}

unsafe fn set(format: u32, bytes: &[u8]) -> Result<()> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let target = GlobalLock(memory).cast::<u8>();
        target.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        let _ = GlobalUnlock(memory);
        // From here on the memory belongs to Windows.
        SetClipboardData(format, Some(HANDLE(memory.0)))?;
    }
    Ok(())
}

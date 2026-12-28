use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};

const CF_HDROP: u32 = 15;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

#[repr(C)]
struct DropFilesHeader {
    p_files: u32,
    pt_x: i32,
    pt_y: i32,
    f_nc: i32,
    f_wide: i32,
}

#[derive(Clone, Debug)]
pub struct OsFileClipboard {
    pub paths: Vec<String>,
    pub is_cut: bool,
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Result<Self, String> {
        for _ in 0..8 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Self);
            }
            std::thread::sleep(Duration::from_millis(12));
        }
        Err("Clipboard is busy in another application".to_string())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

fn preferred_drop_effect_format() -> u32 {
    let name: Vec<u16> = OsStr::new("Preferred DropEffect")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) }
}

fn alloc_global_bytes(bytes: &[u8]) -> Result<HGLOBAL, String> {
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) }
        .map_err(|e| format!("GlobalAlloc failed: {}", e.message()))?;
    let ptr = unsafe { GlobalLock(hmem) } as *mut u8;
    if ptr.is_null() {
        let _ = unsafe { GlobalFree(Some(hmem)) };
        return Err("GlobalLock failed".to_string());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(hmem);
    }
    Ok(hmem)
}

/// Writes real file paths to the Windows OS clipboard (`CF_HDROP` + `Preferred DropEffect`)
/// so Windows Explorer, Discord, VS Code, etc. can paste them directly.
pub fn write_files_to_clipboard(paths: &[String], is_cut: bool) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }

    let mut wide_chars: Vec<u16> = Vec::new();
    for p in paths {
        wide_chars.extend(OsStr::new(p).encode_wide());
        wide_chars.push(0);
    }
    wide_chars.push(0);

    let header = DropFilesHeader {
        p_files: std::mem::size_of::<DropFilesHeader>() as u32,
        pt_x: 0,
        pt_y: 0,
        f_nc: 0,
        f_wide: 1,
    };

    let header_bytes = unsafe {
        std::slice::from_raw_parts(
            (&header as *const DropFilesHeader) as *const u8,
            std::mem::size_of::<DropFilesHeader>(),
        )
    };
    let path_bytes = unsafe {
        std::slice::from_raw_parts(
            wide_chars.as_ptr() as *const u8,
            wide_chars.len() * std::mem::size_of::<u16>(),
        )
    };

    let mut drop_buf = Vec::with_capacity(header_bytes.len() + path_bytes.len());
    drop_buf.extend_from_slice(header_bytes);
    drop_buf.extend_from_slice(path_bytes);

    let effect: u32 = if is_cut {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    let effect_bytes = effect.to_le_bytes();
    let drop_effect_fmt = preferred_drop_effect_format();

    let _guard = ClipboardGuard::open()?;
    unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {}", e.message()))?;

    let h_drop = alloc_global_bytes(&drop_buf)?;
    if let Err(e) = unsafe { SetClipboardData(CF_HDROP, Some(HANDLE(h_drop.0))) } {
        let _ = unsafe { GlobalFree(Some(h_drop)) };
        return Err(format!("SetClipboardData(CF_HDROP) failed: {}", e.message()));
    }

    if drop_effect_fmt != 0 {
        let h_eff = alloc_global_bytes(&effect_bytes)?;
        if unsafe { SetClipboardData(drop_effect_fmt, Some(HANDLE(h_eff.0))) }.is_err() {
            let _ = unsafe { GlobalFree(Some(h_eff)) };
        }
    }

    Ok(())
}

/// Clears the OS clipboard (used after completing a Cut + Move operation).
pub fn clear_clipboard() {
    if let Ok(_guard) = ClipboardGuard::open() {
        let _ = unsafe { EmptyClipboard() };
    }
}

/// Fast check whether the Windows clipboard currently holds copied/cut files.
pub fn has_files_on_clipboard() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP).is_ok() }
}

/// Reads file paths and Copy/Cut mode (`Preferred DropEffect`) from the Windows OS clipboard.
pub fn read_files_from_clipboard() -> Option<OsFileClipboard> {
    if !has_files_on_clipboard() {
        return None;
    }

    let drop_effect_fmt = preferred_drop_effect_format();
    let _guard = ClipboardGuard::open().ok()?;

    let handle = unsafe { GetClipboardData(CF_HDROP) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    let total_size = unsafe { GlobalSize(hglobal) };
    if total_size < std::mem::size_of::<DropFilesHeader>() {
        return None;
    }

    let ptr = unsafe { GlobalLock(hglobal) } as *const u8;
    if ptr.is_null() {
        return None;
    }

    let paths = parse_dropfiles(ptr, total_size);
    let _ = unsafe { GlobalUnlock(hglobal) };

    if paths.is_empty() {
        return None;
    }

    let mut is_cut = false;
    if drop_effect_fmt != 0 {
        if let Ok(eff_handle) = unsafe { GetClipboardData(drop_effect_fmt) } {
            let eff_global = HGLOBAL(eff_handle.0);
            if unsafe { GlobalSize(eff_global) } >= 4 {
                let eff_ptr = unsafe { GlobalLock(eff_global) } as *const u32;
                if !eff_ptr.is_null() {
                    let val = unsafe { std::ptr::read_unaligned(eff_ptr) };
                    is_cut = (val & DROPEFFECT_MOVE) != 0 && (val & DROPEFFECT_COPY) == 0;
                    let _ = unsafe { GlobalUnlock(eff_global) };
                }
            }
        }
    }

    Some(OsFileClipboard { paths, is_cut })
}

fn parse_dropfiles(ptr: *const u8, total_size: usize) -> Vec<String> {
    let header = unsafe { std::ptr::read_unaligned(ptr as *const DropFilesHeader) };
    let offset = header.p_files as usize;
    if offset >= total_size {
        return Vec::new();
    }

    let data = unsafe { std::slice::from_raw_parts(ptr.add(offset), total_size - offset) };
    let mut paths = Vec::new();

    if header.f_wide != 0 {
        let mut units = Vec::with_capacity(data.len() / 2);
        for chunk in data.chunks_exact(2) {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let mut start = 0;
        while start < units.len() {
            if units[start] == 0 {
                break;
            }
            let end = units[start..]
                .iter()
                .position(|&c| c == 0)
                .map(|rel| start + rel)
                .unwrap_or(units.len());
            if end > start {
                paths.push(String::from_utf16_lossy(&units[start..end]));
            }
            start = end + 1;
        }
    } else {
        let mut start = 0;
        while start < data.len() {
            if data[start] == 0 {
                break;
            }
            let end = data[start..]
                .iter()
                .position(|&b| b == 0)
                .map(|rel| start + rel)
                .unwrap_or(data.len());
            if end > start {
                paths.push(String::from_utf8_lossy(&data[start..end]).into_owned());
            }
            start = end + 1;
        }
    }

    paths
}
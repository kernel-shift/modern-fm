use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
    WIN32_FIND_DATAW,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, PeekMessageW,
    RegisterClassW, SendMessageTimeoutW, TranslateMessage, HWND_MESSAGE, MSG, PM_REMOVE,
    SMTO_ABORTIFHUNG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA, WNDCLASSW,
};

const EVERYTHING_IPC_COPYDATA_QUERY2W: usize = 18;
const REPLY_TAG: usize = 0x4D46_4D32;

const REQ_NAME: u32 = 0x0000_0001;
const REQ_PATH: u32 = 0x0000_0002;
const REQ_FULL_PATH_AND_NAME: u32 = 0x0000_0004;
const REQ_EXTENSION: u32 = 0x0000_0008;
const REQ_SIZE: u32 = 0x0000_0010;

const SORT_NAME_ASC: u32 = 1;
const ITEM_FLAG_FOLDER: u32 = 0x0000_0001;
const ITEM_FLAG_DRIVE: u32 = 0x0000_0004;

static REGISTER_CLASS: Once = Once::new();

thread_local! {
    static IPC_REPLY: RefCell<Option<Vec<EverythingHit>>> = const { RefCell::new(None) };
}

#[derive(Clone, Debug)]
pub struct EverythingHit {
    pub name: String,
    pub path: String,
    pub size: Option<u64>,
    pub is_dir: bool,
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn find_everything_hwnd() -> Option<HWND> {
    // Support both Everything 1.4 and Everything 1.5a
    for class_name in [
        "EVERYTHING_TASKBAR_NOTIFICATION",
        "EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)",
    ] {
        let wide = to_wide(class_name);
        if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR(wide.as_ptr()), PCWSTR::null()) } {
            if !hwnd.0.is_null() {
                return Some(hwnd);
            }
        }
    }
    None
}

pub fn is_everything_running() -> bool {
    find_everything_hwnd().is_some()
}

pub fn query_everything(query: &str, max_results: u32) -> Option<Vec<EverythingHit>> {
    let target = find_everything_hwnd()?;

    let class_name = to_wide("ModernFM_EverythingIPC");
    REGISTER_CLASS.call_once(|| unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(ipc_wnd_proc),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    });

    unsafe {
        let reply_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .ok()?;

        IPC_REPLY.with(|cell| {
            *cell.borrow_mut() = None;
        });

        let query_wide = to_wide(query);
        let mut payload = Vec::with_capacity(28 + query_wide.len() * 2);
        let req_flags = REQ_NAME | REQ_PATH | REQ_SIZE;

        // EVERYTHING_IPC_QUERY2 header (7 x u32 = 28 bytes)
        payload.extend_from_slice(&(reply_hwnd.0 as usize as u32).to_le_bytes());
        payload.extend_from_slice(&(REPLY_TAG as u32).to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes()); // search_flags
        payload.extend_from_slice(&0u32.to_le_bytes()); // offset
        payload.extend_from_slice(&max_results.to_le_bytes());
        payload.extend_from_slice(&req_flags.to_le_bytes());
        payload.extend_from_slice(&SORT_NAME_ASC.to_le_bytes());

        for u in query_wide {
            payload.extend_from_slice(&u.to_le_bytes());
        }

        let cds = COPYDATASTRUCT {
            dwData: EVERYTHING_IPC_COPYDATA_QUERY2W,
            cbData: payload.len() as u32,
            lpData: payload.as_mut_ptr() as *mut c_void,
        };

        let _ = SendMessageTimeoutW(
            target,
            WM_COPYDATA,
            WPARAM(reply_hwnd.0 as usize),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG,
            500,
            None,
        );

        // Pump briefly in case Everything replies right after returning
        let deadline = Instant::now() + Duration::from_millis(350);
        let mut msg = MSG::default();
        loop {
            let done = IPC_REPLY.with(|cell| cell.borrow().is_some());
            if done || Instant::now() >= deadline {
                break;
            }
            while PeekMessageW(&mut msg, Some(reply_hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if IPC_REPLY.with(|cell| cell.borrow().is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        let _ = DestroyWindow(reply_hwnd);
        IPC_REPLY.with(|cell| cell.borrow_mut().take())
    }
}

/// Fetches direct child folder sizes for `dir` from Everything in ~1-3 ms.
pub fn query_folder_sizes_everything(dir: &str) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    let trimmed = dir.trim_end_matches('\\');
    let query_dir = if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    };

    let query = format!("folder: parent:\"{query_dir}\"");
    let Some(hits) = query_everything(&query, 2000) else {
        return map;
    };

    for hit in hits {
        if hit.is_dir {
            if let Some(sz) = hit.size {
                map.insert(hit.name.to_lowercase(), sz);
            }
        }
    }
    map
}

/// Cancellable Win32 fallback walker for folders when Everything isn't running or doesn't index sizes.
pub fn calc_folder_size_fallback(
    dir: &str,
    gen_counter: &AtomicU64,
    expected_gen: u64,
) -> Option<u64> {
    let mut total: u64 = 0;
    let mut stack = vec![dir.trim_end_matches('\\').to_string()];

    while let Some(cur) = stack.pop() {
        if gen_counter.load(Ordering::Relaxed) != expected_gen {
            return None;
        }

        let pattern = format!("{cur}\\*");
        let wide = to_wide(&pattern);
        let mut data = WIN32_FIND_DATAW::default();

        unsafe {
            let Ok(handle) = FindFirstFileExW(
                PCWSTR(wide.as_ptr()),
                FindExInfoBasic,
                &mut data as *mut _ as *mut _,
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            ) else {
                continue;
            };

            loop {
                let len = data
                    .cFileName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(data.cFileName.len());
                let name = String::from_utf16_lossy(&data.cFileName[..len]);

                if name != "." && name != ".." {
                    let attrs = data.dwFileAttributes;
                    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                    let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;

                    if is_dir {
                        if !is_reparse {
                            stack.push(format!("{cur}\\{name}"));
                        }
                    } else {
                        let size =
                            ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                        total = total.saturating_add(size);
                    }
                }

                if FindNextFileW(handle, &mut data).is_err() {
                    break;
                }
            }

            let _ = FindClose(handle);
        }
    }

    Some(total)
}

unsafe extern "system" fn ipc_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA {
        let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
        if cds.dwData == REPLY_TAG && !cds.lpData.is_null() && cds.cbData >= 20 {
            let bytes = unsafe {
                std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize)
            };
            let parsed = parse_list2(bytes);
            IPC_REPLY.with(|cell| {
                *cell.borrow_mut() = Some(parsed);
            });
            return LRESULT(1);
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn read_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn read_u64(bytes: &[u8], off: usize) -> Option<u64> {
    let slice = bytes.get(off..off + 8)?;
    Some(u64::from_le_bytes(slice.try_into().ok()?))
}

fn read_utf16_prefixed(bytes: &[u8], off: &mut usize) -> Option<String> {
    let char_len = read_u32(bytes, *off)? as usize;
    *off += 4;
    let byte_len = char_len.checked_mul(2)?;
    let raw = bytes.get(*off..*off + byte_len)?;
    let mut u16s = Vec::with_capacity(char_len);
    for chunk in raw.chunks_exact(2) {
        u16s.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    // Skip string data + null terminator (2 bytes)
    *off += byte_len + 2;
    Some(String::from_utf16_lossy(&u16s))
}

fn parse_list2(bytes: &[u8]) -> Vec<EverythingHit> {
    let Some(numitems) = read_u32(bytes, 4) else {
        return Vec::new();
    };
    let Some(req_flags) = read_u32(bytes, 12) else {
        return Vec::new();
    };

    let mut results = Vec::with_capacity(numitems.min(2048) as usize);
    let items_base = 20usize;

    for i in 0..numitems as usize {
        let entry_off = items_base + i * 8;
        let Some(flags) = read_u32(bytes, entry_off) else {
            break;
        };
        let Some(data_off) = read_u32(bytes, entry_off + 4) else {
            break;
        };

        let mut cursor = data_off as usize;
        let mut name = String::new();
        let mut path = String::new();
        let mut size = None;

        if (req_flags & REQ_NAME) != 0 {
            if let Some(s) = read_utf16_prefixed(bytes, &mut cursor) {
                name = s;
            } else {
                continue;
            }
        }
        if (req_flags & REQ_PATH) != 0 {
            if let Some(s) = read_utf16_prefixed(bytes, &mut cursor) {
                path = s;
            } else {
                continue;
            }
        }
        if (req_flags & REQ_FULL_PATH_AND_NAME) != 0 && read_utf16_prefixed(bytes, &mut cursor).is_none() {
            continue;
        }
        if (req_flags & REQ_EXTENSION) != 0 && read_utf16_prefixed(bytes, &mut cursor).is_none() {
            continue;
        }
        if (req_flags & REQ_SIZE) != 0 {
            if let Some(sz) = read_u64(bytes, cursor) {
                if sz != u64::MAX {
                    size = Some(sz);
                }
            }
        }

        if !name.is_empty() {
            results.push(EverythingHit {
                name,
                path,
                size,
                is_dir: (flags & (ITEM_FLAG_FOLDER | ITEM_FLAG_DRIVE)) != 0,
            });
        }
    }

    results
}
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    GetDiskFreeSpaceExW, GetLogicalDrives, GetVolumeInformationW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub parent_override: Option<String>,
    pub ext: String,
    pub size: u64,
    pub size_known: bool,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub modified_ticks: u64,
    pub modified_label: String,
}

#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub path: String,
    pub label: String,
    pub file_system: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct DirSnapshot {
    pub entries: Vec<FileEntry>,
    pub folder_count: usize,
    pub file_count: usize,
    pub hidden_count: usize,
    pub total_file_bytes: u64,
}

/// Matches Windows Explorer's "Hide protected operating system files (Recommended)" rule.
fn is_protected_os_entry(name: &str, attrs: u32) -> bool {
    let is_hidden = (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0;
    let is_system = (attrs & FILE_ATTRIBUTE_SYSTEM.0) != 0;
    if is_hidden && is_system {
        return true;
    }
    name.eq_ignore_ascii_case("$RECYCLE.BIN")
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.eq_ignore_ascii_case("desktop.ini")
        || name.eq_ignore_ascii_case("Config.Msi")
        || name.eq_ignore_ascii_case("Recovery")
        || name.eq_ignore_ascii_case("pagefile.sys")
        || name.eq_ignore_ascii_case("hiberfil.sys")
        || name.eq_ignore_ascii_case("swapfile.sys")
        || name.eq_ignore_ascii_case("DumpStack.log.tmp")
}

fn filetime_to_ticks(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn format_filetime_local(ft: FILETIME) -> String {
    let ticks = filetime_to_ticks(ft);
    if ticks == 0 {
        return "—".to_string();
    }

    let mut utc_st = SYSTEMTIME::default();
    if unsafe { FileTimeToSystemTime(&ft, &mut utc_st) }.is_err() {
        return "—".to_string();
    }

    let mut local_st = SYSTEMTIME::default();
    let st = if unsafe { SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut local_st) }.is_ok() {
        local_st
    } else {
        utc_st
    };

    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
    )
}

pub fn list_drives() -> Vec<DriveInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();

    for i in 0..26u8 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = (b'A' + i) as char;
        let path = format!("{letter}:\\");
        let wide: Vec<u16> = OsStr::new(&path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut vol_buf = [0u16; 261];
        let mut fs_buf = [0u16; 64];
        let vol_ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(wide.as_ptr()),
                Some(&mut vol_buf),
                None,
                None,
                None,
                Some(&mut fs_buf),
            )
            .is_ok()
        };

        let raw_label = if vol_ok {
            let len = vol_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(vol_buf.len());
            String::from_utf16_lossy(&vol_buf[..len])
        } else {
            String::new()
        };

        let file_system = if vol_ok {
            let len = fs_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(fs_buf.len());
            let s = String::from_utf16_lossy(&fs_buf[..len]);
            if s.trim().is_empty() {
                "Unknown".to_string()
            } else {
                s
            }
        } else {
            "Unknown".to_string()
        };

        let label = if raw_label.trim().is_empty() {
            format!("Local Disk ({letter}:)")
        } else {
            format!("{raw_label} ({letter}:)")
        };

        let mut free_bytes: u64 = 0;
        let mut total_bytes: u64 = 0;
        let _ = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wide.as_ptr()),
                Some(&mut free_bytes),
                Some(&mut total_bytes),
                None,
            )
        };

        drives.push(DriveInfo {
            path,
            label,
            file_system,
            free_bytes,
            total_bytes,
        });
    }

    drives
}

pub fn open_with_default_app(path: &str) {
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR::null(),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Opens the native unified Windows Recycle Bin (`shell:RecycleBinFolder`).
pub fn open_recycle_bin() {
    let exe: Vec<u16> = OsStr::new("explorer.exe")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let arg: Vec<u16> = OsStr::new("shell:RecycleBinFolder")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR::null(),
            PCWSTR(exe.as_ptr()),
            PCWSTR(arg.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn read_dir_fast(dir: &str, show_hidden: bool, show_system: bool) -> DirSnapshot {
    let mut snap = DirSnapshot::default();
    snap.entries.reserve(256);

    let trimmed = dir.trim_end_matches(['\\', '/']);
    let pattern = format!("{trimmed}\\*");
    let wide: Vec<u16> = OsStr::new(&pattern)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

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
            return snap;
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
                let is_protected_os = is_protected_os_entry(&name, attrs);
                let is_hidden = (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0 || is_protected_os;

                if is_hidden {
                    snap.hidden_count += 1;
                }

                let visible = if is_protected_os {
                    show_system
                } else if is_hidden {
                    show_hidden
                } else {
                    true
                };

                if visible {
                    let size = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                    if is_dir {
                        snap.folder_count += 1;
                    } else {
                        snap.file_count += 1;
                        snap.total_file_bytes += size;
                    }

                    let ext = if is_dir {
                        String::new()
                    } else {
                        name.rsplit_once('.')
                            .map(|(_, e)| e.to_ascii_uppercase())
                            .unwrap_or_default()
                    };

                    let modified_ticks = filetime_to_ticks(data.ftLastWriteTime);
                    let modified_label = format_filetime_local(data.ftLastWriteTime);

                    snap.entries.push(FileEntry {
                        name,
                        parent_override: None,
                        ext,
                        size,
                        size_known: !is_dir,
                        is_dir,
                        is_hidden,
                        modified_ticks,
                        modified_label,
                    });
                }
            }

            if FindNextFileW(handle, &mut data).is_err() {
                break;
            }
        }

        let _ = FindClose(handle);
    }

    snap
}

/// Fast, directory-only scan used for lazy expansion in the sidebar Folder Tree.
pub fn list_subfolders_fast(
    dir: &str,
    show_hidden: bool,
    show_system: bool,
) -> Vec<(String, String)> {
    let mut folders = Vec::new();
    let trimmed = dir.trim_end_matches(['\\', '/']);
    let pattern = format!("{trimmed}\\*");
    let wide: Vec<u16> = OsStr::new(&pattern)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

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
            return folders;
        };

        loop {
            let attrs = data.dwFileAttributes;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
            if is_dir {
                let len = data
                    .cFileName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(data.cFileName.len());
                let name = String::from_utf16_lossy(&data.cFileName[..len]);
                if name != "." && name != ".." {
                    let is_protected_os = is_protected_os_entry(&name, attrs);
                    let is_hidden = (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0 || is_protected_os;
                    let visible = if is_protected_os {
                        show_system
                    } else if is_hidden {
                        show_hidden
                    } else {
                        true
                    };
                    if visible {
                        let full = format!("{trimmed}\\{name}");
                        folders.push((name, full));
                    }
                }
            }

            if FindNextFileW(handle, &mut data).is_err() {
                break;
            }
        }

        let _ = FindClose(handle);
    }

    folders.sort_unstable_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    folders
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
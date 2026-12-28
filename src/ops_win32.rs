use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IFileOperationProgressSink, IShellItem,
    SHCreateItemFromParsingName, ShellExecuteExW, ShellExecuteW, FILEOPERATION_FLAGS,
    FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER, SW_SHOW,
    SW_SHOWNORMAL,
};

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn with_sta_file_op<F>(flags: FILEOPERATION_FLAGS, f: F) -> Result<(), String>
where
    F: FnOnce(&IFileOperation) -> windows::core::Result<()>,
{
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = (|| -> windows::core::Result<()> {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(flags)?;
            f(&op)?;
            op.PerformOperations()?;
            Ok(())
        })();

        if com_ok {
            CoUninitialize();
        }

        result.map_err(|e| e.message())
    }
}

unsafe fn shell_item(path: &str) -> windows::core::Result<IShellItem> {
    let wide = to_wide(path);
    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }
}

pub fn copy_items(src_paths: &[String], dst_dir: &str) -> Result<(), String> {
    if src_paths.is_empty() {
        return Ok(());
    }
    with_sta_file_op(FOF_ALLOWUNDO, |op| unsafe {
        let dst = shell_item(dst_dir)?;
        for src_path in src_paths {
            let src = shell_item(src_path)?;
            op.CopyItem(
                &src,
                &dst,
                PCWSTR::null(),
                None::<&IFileOperationProgressSink>,
            )?;
        }
        Ok(())
    })
}

pub fn move_items(src_paths: &[String], dst_dir: &str) -> Result<(), String> {
    if src_paths.is_empty() {
        return Ok(());
    }
    with_sta_file_op(FOF_ALLOWUNDO, |op| unsafe {
        let dst = shell_item(dst_dir)?;
        for src_path in src_paths {
            let src = shell_item(src_path)?;
            op.MoveItem(
                &src,
                &dst,
                PCWSTR::null(),
                None::<&IFileOperationProgressSink>,
            )?;
        }
        Ok(())
    })
}

pub fn rename_item(src_path: &str, new_name: &str) -> Result<(), String> {
    let new_wide = to_wide(new_name);
    with_sta_file_op(FOF_ALLOWUNDO, |op| unsafe {
        let src = shell_item(src_path)?;
        op.RenameItem(
            &src,
            PCWSTR(new_wide.as_ptr()),
            None::<&IFileOperationProgressSink>,
        )
    })
}

pub fn delete_items_to_recycle_bin(src_paths: &[String]) -> Result<(), String> {
    if src_paths.is_empty() {
        return Ok(());
    }
    with_sta_file_op(FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE, |op| unsafe {
        for src_path in src_paths {
            let src = shell_item(src_path)?;
            op.DeleteItem(&src, None::<&IFileOperationProgressSink>)?;
        }
        Ok(())
    })
}

/// Permanently deletes files/folders bypassing the Recycle Bin.
/// Uses FOF_NOCONFIRMATION (0x0010) because Modern FM shows its own inline confirmation bar first.
pub fn delete_items_permanently(src_paths: &[String]) -> Result<(), String> {
    if src_paths.is_empty() {
        return Ok(());
    }
    with_sta_file_op(FILEOPERATION_FLAGS(0x0010), |op| unsafe {
        for src_path in src_paths {
            let src = shell_item(src_path)?;
            op.DeleteItem(&src, None::<&IFileOperationProgressSink>)?;
        }
        Ok(())
    })
}

pub fn create_folder(parent_dir: &str, folder_name: &str) -> Result<(), String> {
    let name_wide = to_wide(folder_name);
    with_sta_file_op(FOF_ALLOWUNDO, |op| unsafe {
        let dst = shell_item(parent_dir)?;
        op.NewItem(
            &dst,
            FILE_ATTRIBUTE_DIRECTORY.0,
            PCWSTR(name_wide.as_ptr()),
            PCWSTR::null(),
            None::<&IFileOperationProgressSink>,
        )
    })
}

pub fn is_wallpaper_image(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "bmp" | "webp" | "jfif"
    )
}

pub fn set_desktop_wallpaper(path: &str) -> Result<(), String> {
    let mut wide = to_wide(path);
    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_mut_ptr() as *mut c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
        .map_err(|e| e.message())
    }
}

pub fn show_properties(path: &str) {
    let verb = to_wide("properties");
    let file = to_wide(path);
    unsafe {
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_INVOKEIDLIST,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            nShow: SW_SHOW.0,
            ..Default::default()
        };
        let _ = ShellExecuteExW(&mut sei);
    }
}

pub fn open_in_terminal(dir: &str) {
    if std::process::Command::new("wt.exe")
        .args(["-d", dir])
        .spawn()
        .is_ok()
    {
        return;
    }

    let ps = to_wide("powershell.exe");
    let cwd = to_wide(dir);
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR::null(),
            PCWSTR(ps.as_ptr()),
            PCWSTR::null(),
            PCWSTR(cwd.as_ptr()),
            SW_SHOWNORMAL,
        );
    }
}
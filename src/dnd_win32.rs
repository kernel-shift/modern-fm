use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{
    IDropSource, OleInitialize, OleUninitialize, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ILCreateFromPathW, ILFindLastID, ILFree, SHCreateDataObject, SHDoDragDrop,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragOutcome {
    Copied,
    Moved,
    Linked,
    Canceled,
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Runs a native Windows Shell drag-and-drop operation on a dedicated OLE STA thread
/// so GPUI's main event loop is never blocked or re-entered.
pub fn start_shell_drag_async(paths: Vec<String>, done_tx: flume::Sender<DragOutcome>) {
    let _ = std::thread::Builder::new()
        .name("modern-fm-dnd".to_string())
        .spawn(move || {
            let outcome = run_shell_drag(&paths);
            let _ = done_tx.send(outcome);
        });
}

fn run_shell_drag(paths: &[String]) -> DragOutcome {
    if paths.is_empty() {
        return DragOutcome::Canceled;
    }

    // Group around the first item's parent directory (SHCreateDataObject requires a common parent).
    let Some(first_parent) = Path::new(&paths[0]).parent() else {
        return DragOutcome::Canceled;
    };
    let parent_str = first_parent.to_string_lossy().to_string();
    if parent_str.is_empty() {
        return DragOutcome::Canceled;
    }

    let same_parent_paths: Vec<&str> = paths
        .iter()
        .filter(|p| {
            Path::new(p.as_str())
                .parent()
                .is_some_and(|par| par.to_string_lossy().eq_ignore_ascii_case(&parent_str))
        })
        .map(|s| s.as_str())
        .collect();

    if same_parent_paths.is_empty() {
        return DragOutcome::Canceled;
    }

    unsafe {
        if OleInitialize(None).is_err() {
            return DragOutcome::Canceled;
        }

        let fg_hwnd = GetForegroundWindow();
        let fg_tid = if !fg_hwnd.0.is_null() {
            GetWindowThreadProcessId(fg_hwnd, None)
        } else {
            0
        };
        let my_tid = GetCurrentThreadId();
        let attached = fg_tid != 0 && fg_tid != my_tid;
        if attached {
            let _ = AttachThreadInput(my_tid, fg_tid, true);
        }
        let _ = ReleaseCapture();

        let outcome = perform_drag_inner(&parent_str, &same_parent_paths);

        if attached {
            let _ = AttachThreadInput(my_tid, fg_tid, false);
        }
        OleUninitialize();
        outcome
    }
}

unsafe fn perform_drag_inner(parent_dir: &str, full_paths: &[&str]) -> DragOutcome {
    let parent_wide = to_wide(parent_dir);
    let parent_pidl = unsafe { ILCreateFromPathW(PCWSTR(parent_wide.as_ptr())) };
    if parent_pidl.is_null() {
        return DragOutcome::Canceled;
    }

    let mut owned_full_pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(full_paths.len());
    let mut child_pidls: Vec<*const ITEMIDLIST> = Vec::with_capacity(full_paths.len());

    for path in full_paths {
        let wide = to_wide(path);
        let full_pidl = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
        if !full_pidl.is_null() {
            let child = unsafe { ILFindLastID(full_pidl as *const ITEMIDLIST) };
            if !child.is_null() {
                owned_full_pidls.push(full_pidl);
                child_pidls.push(child as *const ITEMIDLIST);
            } else {
                unsafe { ILFree(Some(full_pidl as *const ITEMIDLIST)) };
            }
        }
    }

    let data_obj: Option<IDataObject> = if child_pidls.is_empty() {
        None
    } else {
        unsafe {
            SHCreateDataObject(
                Some(parent_pidl as *const ITEMIDLIST),
                Some(&child_pidls),
                None,
            )
            .ok()
        }
    };

    for pidl in owned_full_pidls {
        unsafe { ILFree(Some(pidl as *const ITEMIDLIST)) };
    }
    unsafe { ILFree(Some(parent_pidl as *const ITEMIDLIST)) };

    let Some(data_obj) = data_obj else {
        return DragOutcome::Canceled;
    };

    let allowed = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    let out_effect = unsafe { SHDoDragDrop(None, &data_obj, None::<&IDropSource>, allowed) }
        .unwrap_or_default();

    if (out_effect.0 & DROPEFFECT_MOVE.0) != 0 {
        DragOutcome::Moved
    } else if (out_effect.0 & DROPEFFECT_COPY.0) != 0 {
        DragOutcome::Copied
    } else if (out_effect.0 & DROPEFFECT_LINK.0) != 0 {
        DragOutcome::Linked
    } else {
        DragOutcome::Canceled
    }
}
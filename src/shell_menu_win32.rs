use std::cell::RefCell;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use windows::core::{Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, CMF_EXPLORE, CMF_NORMAL, CMINVOKECOMMANDINFO, IContextMenu, IContextMenu2,
    IShellItem, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO, SHCreateItemFromParsingName,
    SHOpenWithDialog,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, GetCursorPos,
    RegisterClassW, SetForegroundWindow, TrackPopupMenuEx, SW_SHOWNORMAL, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_DRAWITEM, WM_INITMENUPOPUP,
    WM_MEASUREITEM, WNDCLASSW, WS_POPUP,
};

const ID_CMD_FIRST: u32 = 1;
const ID_CMD_LAST: u32 = 0x7FFF;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
}

thread_local! {
    static ACTIVE_CM2: RefCell<Option<IContextMenu2>> = const { RefCell::new(None) };
}

unsafe extern "system" fn menu_owner_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM) {
        let handled = ACTIVE_CM2.with(|cell| {
            if let Some(cm2) = cell.borrow().as_ref() {
                unsafe { cm2.HandleMenuMsg(msg, wparam, lparam).is_ok() }
            } else {
                false
            }
        });
        if handled {
            return LRESULT(0);
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Switches Windows' native Win32 popup menus (`TrackPopupMenuEx`) to Dark or Light mode.
unsafe fn apply_win32_menu_theme(hwnd: HWND, dark: bool) {
    type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
    type AllowDarkModeForWindowFn = unsafe extern "system" fn(HWND, i32) -> i32;
    type FlushMenuThemesFn = unsafe extern "system" fn();

    let dll = wide_null("uxtheme.dll");
    let hmod = unsafe { LoadLibraryW(dll.as_ptr()) };
    if hmod.is_null() {
        return;
    }

    // Ordinal 135: SetPreferredAppMode (2 = ForceDark, 3 = ForceLight)
    let p_pref = unsafe { GetProcAddress(hmod, 135usize as *const u8) };
    if !p_pref.is_null() {
        let f: SetPreferredAppModeFn = unsafe { std::mem::transmute(p_pref) };
        unsafe {
            f(if dark { 2 } else { 3 });
        }
    }

    // Ordinal 133: AllowDarkModeForWindow
    let p_win = unsafe { GetProcAddress(hmod, 133usize as *const u8) };
    if !p_win.is_null() {
        let f: AllowDarkModeForWindowFn = unsafe { std::mem::transmute(p_win) };
        unsafe {
            f(hwnd, i32::from(dark));
        }
    }

    // Ordinal 136: FlushMenuThemes
    let p_flush = unsafe { GetProcAddress(hmod, 136usize as *const u8) };
    if !p_flush.is_null() {
        let f: FlushMenuThemesFn = unsafe { std::mem::transmute(p_flush) };
        unsafe {
            f();
        }
    }
}

/// Opens Windows' native "Select an app to open this file" dialog (`SHOpenWithDialog`).
pub fn show_open_with_dialog(path: &str) {
    let owned = path.to_string();
    std::thread::spawn(move || unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let wide = wide_null(&owned);
        let info = OPENASINFO {
            pcszFile: PCWSTR(wide.as_ptr()),
            pcszClass: PCWSTR::null(),
            oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION,
        };
        let _ = SHOpenWithDialog(None, &info);
        if com_ok {
            CoUninitialize();
        }
    });
}

/// Opens the native Windows Shell right-click menu (`IContextMenu`) at the current cursor position
/// in dark or light mode matching the active Modern FM theme.
pub fn show_windows_context_menu(path: &str, dark: bool) {
    let owned = path.to_string();
    std::thread::spawn(move || unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let _ = show_windows_context_menu_inner(&owned, dark);
        if com_ok {
            CoUninitialize();
        }
    });
}

unsafe fn show_windows_context_menu_inner(path: &str, dark: bool) -> Option<()> {
    let wide = wide_null(path);
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.ok()?;
    let cm: IContextMenu = unsafe { item.BindToHandler(None, &BHID_SFUIObject) }.ok()?;

    let class_name = wide_null("ModernFMShellMenuHost");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(menu_owner_wndproc),
        hInstance: HINSTANCE::default(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    let _ = unsafe { RegisterClassW(&wc) };

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    }
    .ok()?;

    unsafe { apply_win32_menu_theme(hwnd, dark) };

    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        let _ = unsafe { DestroyWindow(hwnd) };
        return None;
    };

    let query_ok = unsafe {
        cm.QueryContextMenu(
            hmenu,
            0,
            ID_CMD_FIRST,
            ID_CMD_LAST,
            CMF_NORMAL | CMF_EXPLORE,
        )
        .is_ok()
    };

    if query_ok {
        let cm2 = cm.cast::<IContextMenu2>().ok();
        ACTIVE_CM2.with(|cell| {
            *cell.borrow_mut() = cm2;
        });

        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        let _ = unsafe { SetForegroundWindow(hwnd) };

        let flags = (TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0;
        let cmd = unsafe { TrackPopupMenuEx(hmenu, flags, pt.x, pt.y, hwnd, None) }.0 as u32;

        ACTIVE_CM2.with(|cell| {
            *cell.borrow_mut() = None;
        });

        if cmd >= ID_CMD_FIRST && cmd <= ID_CMD_LAST {
            let ici = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                fMask: 0,
                hwnd,
                lpVerb: PCSTR((cmd - ID_CMD_FIRST) as usize as *const u8),
                lpParameters: PCSTR::null(),
                lpDirectory: PCSTR::null(),
                nShow: SW_SHOWNORMAL.0,
                dwHotKey: 0,
                hIcon: HANDLE::default(),
            };
            let _ = unsafe { cm.InvokeCommand(&ici) };
        }
    }

    let _ = unsafe { DestroyMenu(hmenu) };
    let _ = unsafe { DestroyWindow(hwnd) };
    Some(())
}
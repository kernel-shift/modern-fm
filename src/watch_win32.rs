use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_EVENT, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SIZE,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};

/// Kernel-blocking folder watcher (0% idle CPU). Dropping this handle wakes and stops the thread cleanly.
pub struct DirWatcher {
    stop_event: Arc<Mutex<Option<isize>>>,
}

impl DirWatcher {
    pub fn start(dir: String, on_change: flume::Sender<()>) -> Option<Self> {
        let stop_handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?;
        let stop_raw = stop_handle.0 as isize;
        let stop_event = Arc::new(Mutex::new(Some(stop_raw)));
        let stop_bg = Arc::clone(&stop_event);

        std::thread::Builder::new()
            .name("dir-watch".to_string())
            .spawn(move || {
                let wide: Vec<u16> = OsStr::new(&dir)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();

                let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE;

                let change_res = unsafe {
                    FindFirstChangeNotificationW(PCWSTR(wide.as_ptr()), false, filter)
                };

                if let Ok(change_handle) = change_res {
                    let handles = [HANDLE(stop_raw as *mut c_void), change_handle];

                    loop {
                        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                        if wait == WAIT_OBJECT_0 {
                            // Stop event signaled
                            break;
                        }
                        if wait == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                            // Coalesce bursty writes (e.g., multi-file copies) before notifying UI
                            std::thread::sleep(Duration::from_millis(220));
                            if on_change.send(()).is_err() {
                                break;
                            }
                            if unsafe { FindNextChangeNotification(change_handle) }.is_err() {
                                break;
                            }
                        } else {
                            break;
                        }
                    }

                    let _ = unsafe { FindCloseChangeNotification(change_handle) };
                }

                // Safely take and close the stop event handle
                if let Ok(mut guard) = stop_bg.lock() {
                    if let Some(raw) = guard.take() {
                        let _ = unsafe { CloseHandle(HANDLE(raw as *mut c_void)) };
                    }
                }
            })
            .ok()?;

        Some(Self { stop_event })
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        if let Ok(guard) = self.stop_event.lock() {
            if let Some(raw) = *guard {
                let _ = unsafe { SetEvent(HANDLE(raw as *mut c_void)) };
            }
        }
    }
}
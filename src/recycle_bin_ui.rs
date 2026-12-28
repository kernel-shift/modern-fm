use crate::fs_win32::{display_name, format_size, open_recycle_bin, DriveInfo};
use crate::icons;
use crate::preview_ui::HoverTarget;
use crate::theme::Theme;
use crate::{wrap_filename, FileManager, ViewMode};
use gpui::{
    div, img, prelude::*, px, uniform_list, ClickEvent, Context, ObjectFit, SharedString,
};
use std::collections::HashSet;
use std::fs;
use std::ops::Range;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO};

pub(crate) const RECYCLE_BIN_PATH: &str = "Recycle Bin";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) fn is_recycle_bin(path: &str) -> bool {
    let clean = path.trim().trim_end_matches(['\\', '/']);
    clean.eq_ignore_ascii_case("recycle bin")
        || clean.eq_ignore_ascii_case("shell:recyclebinfolder")
}

#[derive(Clone, Debug)]
pub(crate) struct RecycleBinItem {
    pub name: String,
    pub original_dir: String,
    pub original_path: String,
    pub data_path: String,
    pub meta_path: String,
    pub size_bytes: u64,
    pub deleted_ticks: u64,
    pub deleted_label: String,
    pub is_dir: bool,
    pub ext: String,
}

fn strip_bidi(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
                    | '\r'
            )
        })
        .collect::<String>()
        .replace('\u{00A0}', " ")
        .trim()
        .to_string()
}

fn parse_shell_size(raw: &str) -> Option<u64> {
    let clean = strip_bidi(raw).replace(',', "");
    if clean.is_empty() {
        return None;
    }
    let mut parts = clean.split_whitespace();
    let num_str = parts.next()?;
    let val: f64 = num_str.parse().ok()?;
    let unit = parts.next().unwrap_or("B").to_ascii_uppercase();
    let mult: f64 = match unit.as_str() {
        "B" | "BYTE" | "BYTES" => 1.0,
        "KB" | "KIB" => 1024.0,
        "MB" | "MIB" => 1024.0 * 1024.0,
        "GB" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        "TB" | "TIB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    if val >= 0.0 {
        Some((val * mult).round() as u64)
    } else {
        None
    }
}

fn capped_dir_size(path: &Path, max_entries: usize) -> u64 {
    let mut stack = vec![path.to_path_buf()];
    let mut total = 0u64;
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            seen += 1;
            if seen > max_entries {
                return total;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn find_companion_meta_path(data_path: &str) -> String {
    let p = Path::new(data_path);
    let Some(parent) = p.parent() else {
        return String::new();
    };
    let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
        return String::new();
    };
    if fname.len() < 2
        || !fname
            .get(..2)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("$R"))
    {
        return String::new();
    }
    let suffix = &fname[2..];
    for prefix in ["$I", "$i"] {
        let cand = parent.join(format!("{prefix}{suffix}"));
        if fs::symlink_metadata(&cand).is_ok() {
            return cand.to_string_lossy().to_string();
        }
    }
    String::new()
}

fn current_user_sid() -> Option<String> {
    let out = std::process::Command::new("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let last = text.trim().rsplit(',').next()?;
    let sid = last.trim().trim_matches('"').trim();
    sid.starts_with("S-1-").then(|| sid.to_string())
}

fn query_shell_recycle_count() -> Option<i64> {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }
        .ok()
        .map(|_| info.i64NumItems)
}

fn scan_shell_recycle_bin_fallback() -> Vec<RecycleBinItem> {
    let script = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$rb = (New-Object -ComObject Shell.Application).NameSpace(0xA)
if ($rb) {
    foreach ($it in $rb.Items()) {
        $name = ($it.Name -replace "[\r\n\t]", " ")
        $orig = ($rb.GetDetailsOf($it, 1) -replace "[\r\n\t]", " ")
        $ddel = ($rb.GetDetailsOf($it, 2) -replace "[\r\n\t]", " ")
        $sstr = ($rb.GetDetailsOf($it, 3) -replace "[\r\n\t]", " ")
        $itype = ($rb.GetDetailsOf($it, 4) -replace "[\r\n\t]", " ")
        $size = $it.Size
        $isDir = if ($it.IsFolder) { "1" } else { "0" }
        $path = ($it.Path -replace "[\r\n\t]", " ")
        Write-Output "$name`t$orig`t$ddel`t$sstr`t$itype`t$size`t$isDir`t$path"
    }
}
"#;
    let Ok(out) = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let mut items = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.splitn(8, '\t').collect();
        if cols.len() < 8 {
            continue;
        }
        let name = strip_bidi(cols[0]);
        if name.is_empty() {
            continue;
        }
        let original_dir = strip_bidi(cols[1]);
        let del_raw = strip_bidi(cols[2]);
        let deleted_label = if del_raw.is_empty() {
            "—".to_string()
        } else {
            del_raw
        };
        let size_detail_str = strip_bidi(cols[3]);
        let item_type = strip_bidi(cols[4]);
        let raw_size = cols[5].trim().parse::<u64>().unwrap_or(0);
        let data_path = strip_bidi(cols[7]);
        let is_dir = cols[6].trim() == "1"
            || item_type.eq_ignore_ascii_case("File folder")
            || (!data_path.is_empty()
                && fs::symlink_metadata(&data_path)
                    .map(|m| m.is_dir())
                    .unwrap_or(false));

        let mut size_bytes = if raw_size > 0 {
            raw_size
        } else {
            parse_shell_size(&size_detail_str).unwrap_or(0)
        };
        if size_bytes == 0 && !data_path.is_empty() {
            let dp = Path::new(&data_path);
            if is_dir {
                size_bytes = capped_dir_size(dp, 2500);
            } else if let Ok(m) = fs::symlink_metadata(dp) {
                size_bytes = m.len();
            }
        }

        let meta_path = if !data_path.is_empty() {
            find_companion_meta_path(&data_path)
        } else {
            String::new()
        };

        let original_path = if original_dir.is_empty() {
            String::new()
        } else {
            Path::new(&original_dir)
                .join(&name)
                .to_string_lossy()
                .to_string()
        };
        let ext = if is_dir {
            String::new()
        } else {
            Path::new(&name)
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_uppercase())
                .unwrap_or_default()
        };

        items.push(RecycleBinItem {
            name,
            original_dir: if original_dir.is_empty() {
                "(Unknown location)".to_string()
            } else {
                original_dir
            },
            original_path,
            data_path,
            meta_path,
            size_bytes,
            deleted_ticks: 0,
            deleted_label,
            is_dir,
            ext,
        });
    }
    items
}

fn format_ticks_local(ticks: u64) -> String {
    if ticks == 0 {
        return "—".to_string();
    }
    let ft = FILETIME {
        dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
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

fn decode_utf16_le(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

fn parse_i_file(meta_path: &Path) -> Option<(u64, u64, String)> {
    let bytes = fs::read(meta_path).ok()?;
    if bytes.len() < 24 {
        return None;
    }
    let version = u64::from_le_bytes(bytes[0..8].try_into().ok()?);
    let orig_size = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let del_ticks = u64::from_le_bytes(bytes[16..24].try_into().ok()?);

    let orig_path = if version == 2 && bytes.len() >= 28 {
        let char_len = u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize;
        let max_bytes = if char_len > 0 {
            (char_len.saturating_mul(2)).min(bytes.len().saturating_sub(28))
        } else {
            bytes.len().saturating_sub(28)
        };
        decode_utf16_le(&bytes[28..28 + max_bytes])
    } else if version == 1 {
        decode_utf16_le(&bytes[24..])
    } else {
        return None;
    };

    if orig_path.trim().is_empty() {
        return None;
    }
    Some((orig_size, del_ticks, orig_path))
}

fn find_matching_data_path(sid_path: &Path, suffix: &str) -> Option<(PathBuf, fs::Metadata)> {
    let upper = sid_path.join(format!("$R{suffix}"));
    if let Ok(meta) = fs::symlink_metadata(&upper) {
        return Some((upper, meta));
    }
    let lower = sid_path.join(format!("$r{suffix}"));
    if let Ok(meta) = fs::symlink_metadata(&lower) {
        return Some((lower, meta));
    }
    None
}

pub(crate) fn scan_recycle_bin_with_shell_count(
    drives: &[DriveInfo],
) -> (Vec<RecycleBinItem>, Option<i64>) {
    let shell_count = query_shell_recycle_count();
    let user_sid = current_user_sid();
    let mut out = Vec::new();
    let mut seen_sid_dirs = HashSet::new();
    let mut seen_data_paths = HashSet::new();

    for drive in drives {
        let rb_root = Path::new(&drive.path).join("$RECYCLE.BIN");
        let mut sid_candidates = Vec::new();

        // Direct user SID lookup bypasses parent ACL listing restrictions on $RECYCLE.BIN.
        if let Some(ref sid) = user_sid {
            let direct = rb_root.join(sid);
            if fs::symlink_metadata(&direct)
                .map(|m| m.is_dir())
                .unwrap_or(false)
            {
                sid_candidates.push(direct);
            }
        }

        if let Ok(sid_dirs) = fs::read_dir(&rb_root) {
            for sid_entry in sid_dirs.flatten() {
                let p = sid_entry.path();
                if fs::symlink_metadata(&p)
                    .map(|m| m.is_dir())
                    .unwrap_or(false)
                {
                    sid_candidates.push(p);
                }
            }
        }

        for sid_path in sid_candidates {
            let dedup_key = sid_path.to_string_lossy().to_lowercase();
            if !seen_sid_dirs.insert(dedup_key) {
                continue;
            }
            let Ok(entries) = fs::read_dir(&sid_path) else {
                continue;
            };

            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string();
                let is_i_file = fname
                    .get(..2)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("$I"));
                if !is_i_file {
                    continue;
                }
                let suffix = &fname[2..];
                let meta_path = entry.path();
                let Some((data_path, data_meta)) = find_matching_data_path(&sid_path, suffix)
                else {
                    continue;
                };

                let Some((size_bytes, deleted_ticks, original_path)) = parse_i_file(&meta_path)
                else {
                    continue;
                };

                let data_path_str = data_path.to_string_lossy().to_string();
                seen_data_paths.insert(data_path_str.to_lowercase());

                let orig_p = Path::new(&original_path);
                let name = orig_p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| original_path.clone());
                let original_dir = orig_p
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                let is_dir = data_meta.is_dir();
                let ext = if is_dir {
                    String::new()
                } else {
                    orig_p
                        .extension()
                        .map(|e| e.to_string_lossy().to_ascii_uppercase())
                        .unwrap_or_default()
                };

                out.push(RecycleBinItem {
                    name,
                    original_dir,
                    original_path,
                    data_path: data_path_str,
                    meta_path: meta_path.to_string_lossy().to_string(),
                    size_bytes,
                    deleted_ticks,
                    deleted_label: format_ticks_local(deleted_ticks),
                    is_dir,
                    ext,
                });
            }
        }
    }

    // Fallback: if Windows reports more items than our direct $I/$R scan found
    // (e.g. entries with missing/blank $I metadata), query Shell.Application's Recycle Bin.
    if shell_count.is_some_and(|sc| sc > out.len() as i64) {
        let mut seen_fallback = HashSet::new();
        for item in scan_shell_recycle_bin_fallback() {
            let dp_key = item.data_path.to_lowercase();
            let dup_data = !dp_key.is_empty() && seen_data_paths.contains(&dp_key);
            let fallback_key = format!(
                "{}|{}|{}",
                item.name.to_lowercase(),
                item.original_dir.to_lowercase(),
                dp_key
            );
            if !dup_data && seen_fallback.insert(fallback_key) {
                out.push(item);
            }
        }
    }

    out.sort_unstable_by(|a, b| {
        b.deleted_ticks
            .cmp(&a.deleted_ticks)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    (out, shell_count)
}

fn unique_restore_target(orig: &Path) -> PathBuf {
    if !orig.exists() {
        return orig.to_path_buf();
    }
    let parent = orig.parent().unwrap_or_else(|| Path::new("."));
    let stem = orig
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Restored".to_string());
    let ext = orig
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    let mut n = 2usize;
    loop {
        let cand = parent.join(format!("{stem} ({n}){ext}"));
        if !cand.exists() {
            return cand;
        }
        n += 1;
    }
}

fn restore_items_blocking(items: &[RecycleBinItem]) -> Result<usize, String> {
    let mut restored = 0usize;
    for item in items {
        if item.original_path.is_empty() || item.data_path.is_empty() {
            return Err(format!(
                "'{}' has no original path metadata — click 'Open in Explorer' to manage it",
                item.name
            ));
        }
        let src = Path::new(&item.data_path);
        if fs::symlink_metadata(src).is_err() {
            continue;
        }
        let orig = Path::new(&item.original_path);
        if let Some(parent) = orig.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
        }
        let dst = unique_restore_target(orig);
        fs::rename(src, &dst).map_err(|e| format!("Cannot restore {}: {e}", item.name))?;
        if !item.meta_path.is_empty() {
            let _ = fs::remove_file(&item.meta_path);
        }
        restored += 1;
    }
    Ok(restored)
}

fn delete_permanently_blocking(items: &[RecycleBinItem]) -> Result<usize, String> {
    let mut removed = 0usize;
    for item in items {
        if item.data_path.is_empty() {
            return Err(format!(
                "'{}' is managed by Windows Shell — use 'Empty Recycle Bin' or 'Open in Explorer'",
                item.name
            ));
        }
        let src = Path::new(&item.data_path);
        if let Ok(meta) = fs::symlink_metadata(src) {
            if meta.is_dir() {
                fs::remove_dir_all(src)
                    .map_err(|e| format!("Cannot delete {}: {e}", item.name))?;
            } else {
                fs::remove_file(src).map_err(|e| format!("Cannot delete {}: {e}", item.name))?;
            }
        }
        if !item.meta_path.is_empty() {
            let _ = fs::remove_file(&item.meta_path);
        }
        removed += 1;
    }
    Ok(removed)
}

impl FileManager {
    pub(crate) fn reload_recycle_bin(&mut self, cx: &mut Context<Self>) {
        self.recycle_loading = true;
        self.recycle_selected.clear();
        self.recycle_anchor = None;
        self.clear_hover_tip();
        let drives = self.drives.clone();

        let task = cx.spawn(async move |this, cx| {
            let (items, shell_count) = cx
                .background_executor()
                .spawn(async move {
                    let list = if drives.is_empty() {
                        crate::fs_win32::list_drives()
                    } else {
                        drives
                    };
                    scan_recycle_bin_with_shell_count(&list)
                })
                .await;

            let _ = this.update(cx, |fm, cx| {
                fm.recycle_items = items;
                fm.recycle_shell_count = shell_count;
                fm.recycle_loading = false;
                cx.notify();
            });
        });
        self._recycle_task = Some(task);
        cx.notify();
    }

    pub(crate) fn selected_recycle_items(&self) -> Vec<RecycleBinItem> {
        let mut idxs: Vec<usize> = self
            .recycle_selected
            .iter()
            .copied()
            .filter(|&i| i < self.recycle_items.len())
            .collect();
        idxs.sort_unstable();
        idxs.into_iter()
            .map(|i| self.recycle_items[i].clone())
            .collect()
    }

    pub(crate) fn restore_recycle_items(&mut self, restore_all: bool, cx: &mut Context<Self>) {
        let items = if restore_all {
            self.recycle_items.clone()
        } else {
            self.selected_recycle_items()
        };
        if items.is_empty() {
            return;
        }
        let count = items.len();
        self.status_notice = Some(format!("Restoring {count} item(s)..."));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(restore_items_blocking(&items));
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(n) => {
                        fm.status_notice = Some(format!("Restored {n} item(s)"));
                        fm.reload_recycle_bin(cx);
                        fm.refresh_drives(cx);
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("Restore failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn delete_recycle_items_permanently(&mut self, cx: &mut Context<Self>) {
        let items = self.selected_recycle_items();
        if items.is_empty() {
            return;
        }
        let count = items.len();
        self.status_notice = Some(format!("Permanently deleting {count} item(s)..."));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(delete_permanently_blocking(&items));
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(n) => {
                        fm.status_notice = Some(format!("Permanently deleted {n} item(s)"));
                        fm.reload_recycle_bin(cx);
                        fm.refresh_drives(cx);
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("Permanent delete failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn empty_recycle_bin(&mut self, cx: &mut Context<Self>) {
        if self.recycle_items.is_empty() && self.recycle_shell_count.unwrap_or(0) == 0 {
            return;
        }
        self.status_notice = Some("Opening Windows Empty Recycle Bin...".to_string());
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let res = unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), 0) };
            let _ = tx.send(res.is_ok());
        });

        cx.spawn(async move |this, cx| {
            if let Ok(ok) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| {
                    fm.status_notice = if ok {
                        Some("Recycle Bin emptied".to_string())
                    } else {
                        None
                    };
                    fm.reload_recycle_bin(cx);
                    fm.refresh_drives(cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn render_recycle_bin_view(
        &mut self,
        pane_idx: usize,
        th: Theme,
        pane_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = self.recycle_items.len();
        let shell_count = self.recycle_shell_count;
        let sel_count = self.recycle_selected.len();
        let loading = self.recycle_loading;
        let view_mode = self.view_mode;
        let details_thumbs = self.details_thumbs;
        let thumb_size = self.thumb_size;
        let fs_val = self.font_size as f32;
        let fs_sm = (fs_val - 1.0).max(10.0);
        let scroll_handle = self.recycle_scroll_handle.clone();

        let tile_w = (thumb_size as f32 + 28.0).max(116.0);
        let grid_cols =
            (((pane_width - 28.0).max(140.0) / (tile_w + 10.0)).floor() as usize).max(1);
        let grid_rows = count.div_ceil(grid_cols);

        let count_label = if loading {
            "Scanning Recycle Bin...".to_string()
        } else if let Some(sc) = shell_count {
            if sc > count as i64 {
                format!("{count} items (Windows reports {sc})")
            } else {
                format!("{count} items")
            }
        } else {
            format!("{count} items")
        };

        let can_empty = count > 0 || shell_count.unwrap_or(0) > 0;

        let action_bar = div()
            .h(px(36.0))
            .flex_shrink_0()
            .w_full()
            .px(px(12.0))
            .bg(th.header_bg)
            .border_b_1()
            .border_color(th.border)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_xs()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id(("rb-empty", pane_idx))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .text_color(if can_empty { th.text } else { th.text_disabled })
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                this.empty_recycle_bin(cx);
                            }))
                            .child(icons::glyph(
                                icons::DELETE,
                                12.0,
                                if can_empty { th.text } else { th.text_disabled },
                            ))
                            .child("Empty Recycle Bin"),
                    )
                    .child(
                        div()
                            .id(("rb-restore-all", pane_idx))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .text_color(if count > 0 { th.text } else { th.text_disabled })
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                this.restore_recycle_items(true, cx);
                            }))
                            .child(icons::glyph(
                                icons::SYNC,
                                11.0,
                                if count > 0 { th.text } else { th.text_disabled },
                            ))
                            .child("Restore All"),
                    )
                    .child(
                        div()
                            .id(("rb-restore-sel", pane_idx))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(if sel_count > 0 {
                                th.accent_bg
                            } else {
                                th.input_bg
                            })
                            .border_1()
                            .border_color(if sel_count > 0 {
                                th.accent_bg
                            } else {
                                th.border
                            })
                            .text_color(if sel_count > 0 {
                                th.accent_fg
                            } else {
                                th.text_disabled
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                this.restore_recycle_items(false, cx);
                            }))
                            .child(if sel_count > 1 {
                                format!("Restore ({sel_count})")
                            } else {
                                "Restore Selected".to_string()
                            }),
                    )
                    .child(
                        div()
                            .id(("rb-del-perm", pane_idx))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_color(if sel_count > 0 {
                                th.text
                            } else {
                                th.text_disabled
                            })
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                this.delete_recycle_items_permanently(cx);
                            }))
                            .child("Delete Permanently"),
                    )
                    .child(
                        div()
                            .id(("rb-open-explorer", pane_idx))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_color(th.text_muted)
                            .hover(move |s| s.bg(th.row_hover).text_color(th.text))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                open_recycle_bin();
                            }))
                            .child("Open in Explorer"),
                    ),
            )
            .child(div().text_color(th.text_muted).child(count_label));

        let content = if count == 0 {
            let empty_msg = if loading {
                "Loading Recycle Bin...".to_string()
            } else if let Some(sc) = shell_count.filter(|&n| n > 0) {
                format!(
                    "Windows reports {sc} item(s) not directly readable — click 'Open in Explorer'"
                )
            } else {
                "Recycle Bin is empty".to_string()
            };

            div()
                .flex_grow(1.0)
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(icons::glyph(icons::DELETE, 28.0, th.text_muted))
                .child(
                    div()
                        .text_size(px(fs_val + 1.0))
                        .text_color(th.text_muted)
                        .child(empty_msg),
                )
                .into_any_element()
        } else if view_mode == ViewMode::Details {
            let row_h = if details_thumbs {
                62.0
            } else {
                (fs_val + 18.0).round().max(30.0)
            };
            let thumb_req = if details_thumbs { 128 } else { 32 };
            let icon_only = !details_thumbs;

            div()
                .flex_grow(1.0)
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(26.0))
                        .flex_shrink_0()
                        .w_full()
                        .px(px(12.0))
                        .bg(th.header_bg)
                        .border_b_1()
                        .border_color(th.border)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .text_xs()
                        .text_color(th.text_muted)
                        .child(div().flex_grow(1.0).min_w(px(0.0)).child("NAME"))
                        .child(div().w(px(230.0)).flex_shrink_0().child("ORIGINAL LOCATION"))
                        .child(div().w(px(140.0)).flex_shrink_0().child("DATE DELETED"))
                        .child(
                            div()
                                .w(px(82.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .child("SIZE"),
                        ),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .min_h(px(0.0))
                        .w_full()
                        .child(
                            uniform_list(
                                SharedString::from(format!(
                                    "rb-list-{pane_idx}-{details_thumbs}-{fs_val}"
                                )),
                                count,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let mut rows = Vec::with_capacity(range.len());
                                    for ix in range {
                                        let Some(item) = this.recycle_items.get(ix).cloned() else {
                                            continue;
                                        };
                                        let hover_item = item.clone();
                                        let hover_id = format!("rb-row-{pane_idx}-{ix}");
                                        let is_sel = this.recycle_selected.contains(&ix);
                                        let icon_img = if !item.data_path.is_empty() {
                                            this.get_or_request_thumb(
                                                &item.data_path,
                                                thumb_req,
                                                icon_only,
                                            )
                                        } else {
                                            None
                                        };
                                        let row_bg = if is_sel { th.row_selected } else { th.bg };
                                        let hover_bg = if is_sel {
                                            th.row_selected_hover
                                        } else {
                                            th.row_hover
                                        };

                                        let icon_el = if details_thumbs {
                                            if let Some(icon) = icon_img {
                                                div()
                                                    .w(px(72.0))
                                                    .h(px(50.0))
                                                    .flex_shrink_0()
                                                    .rounded(px(5.0))
                                                    .bg(th.card_bg)
                                                    .border_1()
                                                    .border_color(th.border)
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .overflow_hidden()
                                                    .child(
                                                        img(icon)
                                                            .w(px(70.0))
                                                            .h(px(48.0))
                                                            .object_fit(ObjectFit::Contain),
                                                    )
                                            } else {
                                                div()
                                                    .w(px(72.0))
                                                    .h(px(50.0))
                                                    .flex_shrink_0()
                                                    .rounded(px(5.0))
                                                    .bg(if item.is_dir {
                                                        th.folder_badge_bg
                                                    } else {
                                                        th.file_badge_bg
                                                    })
                                                    .text_color(if item.is_dir {
                                                        th.folder_badge_fg
                                                    } else {
                                                        th.file_badge_fg
                                                    })
                                                    .text_xs()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(if item.is_dir {
                                                        "FOLDER".to_string()
                                                    } else if item.ext.is_empty() {
                                                        "FILE".to_string()
                                                    } else {
                                                        item.ext.chars().take(6).collect()
                                                    })
                                            }
                                        } else if let Some(icon) = icon_img {
                                            div()
                                                .w(px(22.0))
                                                .h(px(22.0))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    img(icon)
                                                        .w(px(20.0))
                                                        .h(px(20.0))
                                                        .object_fit(ObjectFit::Contain),
                                                )
                                        } else {
                                            div()
                                                .w(px(22.0))
                                                .h(px(22.0))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(icons::glyph(
                                                    if item.is_dir {
                                                        icons::FOLDER
                                                    } else {
                                                        icons::DOCUMENTS
                                                    },
                                                    14.0,
                                                    th.folder_badge_fg,
                                                ))
                                        };

                                        rows.push(
                                            div()
                                                .id(("rb-row", pane_idx * 100_000 + ix))
                                                .w_full()
                                                .h(px(row_h))
                                                .px(px(12.0))
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(12.0))
                                                .cursor_pointer()
                                                .bg(row_bg)
                                                .hover(move |s| s.bg(hover_bg))
                                                .on_hover(cx.listener(
                                                    move |this, hovered: &bool, _window, cx| {
                                                        if *hovered {
                                                            this.begin_hover_tip(
                                                                hover_id.clone(),
                                                                HoverTarget::Recycle(
                                                                    hover_item.clone(),
                                                                ),
                                                                cx,
                                                            );
                                                        } else {
                                                            this.end_hover_tip(&hover_id, cx);
                                                        }
                                                    },
                                                ))
                                                .on_click(cx.listener(
                                                    move |this, event: &ClickEvent, window, cx| {
                                                        cx.stop_propagation();
                                                        window.focus(&this.focus_handle, cx);
                                                        this.switch_active_pane(pane_idx, cx);
                                                        let mods = event.modifiers();
                                                        if mods.shift {
                                                            let anchor =
                                                                this.recycle_anchor.unwrap_or(ix);
                                                            this.recycle_selected.clear();
                                                            let (lo, hi) = if anchor <= ix {
                                                                (anchor, ix)
                                                            } else {
                                                                (ix, anchor)
                                                            };
                                                            for i in lo..=hi {
                                                                this.recycle_selected.insert(i);
                                                            }
                                                        } else if mods.control {
                                                            if !this.recycle_selected.remove(&ix) {
                                                                this.recycle_selected.insert(ix);
                                                            }
                                                            this.recycle_anchor = Some(ix);
                                                        } else {
                                                            this.recycle_selected.clear();
                                                            this.recycle_selected.insert(ix);
                                                            this.recycle_anchor = Some(ix);
                                                        }
                                                        cx.notify();
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .flex_grow(1.0)
                                                        .min_w(px(0.0))
                                                        .flex()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(if details_thumbs {
                                                            10.0
                                                        } else {
                                                            8.0
                                                        }))
                                                        .overflow_hidden()
                                                        .child(icon_el)
                                                        .child(
                                                            div()
                                                                .flex_grow(1.0)
                                                                .min_w(px(0.0))
                                                                .overflow_hidden()
                                                                .whitespace_nowrap()
                                                                .text_ellipsis()
                                                                .text_size(px(fs_val))
                                                                .text_color(th.text)
                                                                .child(display_name(
                                                                    &item.name,
                                                                    item.is_dir,
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(230.0))
                                                        .flex_shrink_0()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(px(fs_sm))
                                                        .text_color(th.text_muted)
                                                        .child(item.original_dir),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(140.0))
                                                        .flex_shrink_0()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(px(fs_sm))
                                                        .text_color(th.text_muted)
                                                        .child(item.deleted_label),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(82.0))
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .justify_end()
                                                        .text_size(px(fs_sm))
                                                        .text_color(th.text_muted)
                                                        .child(format_size(item.size_bytes)),
                                                ),
                                        );
                                    }
                                    rows
                                }),
                            )
                            .track_scroll(&scroll_handle)
                            .size_full(),
                        ),
                )
                .into_any_element()
        } else {
            let label_h = (fs_val * 2.0 + 10.0).round().max(34.0);
            let row_h = thumb_size as f32 + label_h + 52.0;
            uniform_list(
                SharedString::from(format!(
                    "rb-grid-{pane_idx}-{grid_cols}-{thumb_size}-{fs_val}"
                )),
                grid_rows,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    let total = this.recycle_items.len();
                    let mut rows = Vec::with_capacity(range.len());

                    for row_ix in range {
                        let start = row_ix * grid_cols;
                        let end = (start + grid_cols).min(total);
                        let mut row_el = div()
                            .w_full()
                            .h(px(row_h))
                            .px(px(12.0))
                            .py(px(6.0))
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(10.0));

                        for ix in start..end {
                            let Some(item) = this.recycle_items.get(ix).cloned() else {
                                continue;
                            };
                            let hover_item = item.clone();
                            let hover_id = format!("rb-tile-{pane_idx}-{ix}");
                            let is_sel = this.recycle_selected.contains(&ix);
                            let thumb_img = if !item.data_path.is_empty() {
                                this.get_or_request_thumb(&item.data_path, thumb_size, false)
                            } else {
                                None
                            };
                            let box_w = thumb_size as f32;
                            let box_h = (thumb_size as f32 * 0.82).max(54.0);
                            let card_bg = if is_sel { th.row_selected } else { th.card_bg };
                            let hover_bg = if is_sel {
                                th.row_selected_hover
                            } else {
                                th.row_hover
                            };

                            let preview_el = if let Some(timg) = thumb_img {
                                div()
                                    .w(px(box_w))
                                    .h(px(box_h))
                                    .rounded(px(6.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .overflow_hidden()
                                    .child(
                                        img(timg)
                                            .w(px(box_w))
                                            .h(px(box_h))
                                            .object_fit(ObjectFit::Contain),
                                    )
                            } else {
                                div()
                                    .w(px(box_w))
                                    .h(px(box_h))
                                    .rounded(px(6.0))
                                    .bg(if item.is_dir {
                                        th.folder_badge_bg
                                    } else {
                                        th.file_badge_bg
                                    })
                                    .text_color(if item.is_dir {
                                        th.folder_badge_fg
                                    } else {
                                        th.file_badge_fg
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(if item.is_dir {
                                        "FOLDER".to_string()
                                    } else if item.ext.is_empty() {
                                        "FILE".to_string()
                                    } else {
                                        item.ext.clone()
                                    })
                            };

                            row_el = row_el.child(
                                div()
                                    .id(("rb-tile", pane_idx * 100_000 + ix))
                                    .w(px(tile_w))
                                    .flex_shrink_0()
                                    .p(px(8.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(if is_sel { th.accent_bg } else { th.border })
                                    .bg(card_bg)
                                    .hover(move |s| s.bg(hover_bg))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(6.0))
                                    .on_hover(cx.listener(
                                        move |this, hovered: &bool, _window, cx| {
                                            if *hovered {
                                                this.begin_hover_tip(
                                                    hover_id.clone(),
                                                    HoverTarget::Recycle(hover_item.clone()),
                                                    cx,
                                                );
                                            } else {
                                                this.end_hover_tip(&hover_id, cx);
                                            }
                                        },
                                    ))
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            window.focus(&this.focus_handle, cx);
                                            this.switch_active_pane(pane_idx, cx);
                                            let mods = event.modifiers();
                                            if mods.shift {
                                                let anchor = this.recycle_anchor.unwrap_or(ix);
                                                this.recycle_selected.clear();
                                                let (lo, hi) = if anchor <= ix {
                                                    (anchor, ix)
                                                } else {
                                                    (ix, anchor)
                                                };
                                                for i in lo..=hi {
                                                    this.recycle_selected.insert(i);
                                                }
                                            } else if mods.control {
                                                if !this.recycle_selected.remove(&ix) {
                                                    this.recycle_selected.insert(ix);
                                                }
                                                this.recycle_anchor = Some(ix);
                                            } else {
                                                this.recycle_selected.clear();
                                                this.recycle_selected.insert(ix);
                                                this.recycle_anchor = Some(ix);
                                            }
                                            cx.notify();
                                        },
                                    ))
                                    .child(preview_el)
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(label_h))
                                            .overflow_hidden()
                                            .text_center()
                                            .line_height(px(fs_val + 4.0))
                                            .text_size(px(fs_val))
                                            .text_color(th.text)
                                            .child(wrap_filename(&display_name(
                                                &item.name,
                                                item.is_dir,
                                            ))),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(fs_sm))
                                            .text_color(th.text_muted)
                                            .child(format_size(item.size_bytes)),
                                    ),
                            );
                        }
                        rows.push(row_el);
                    }
                    rows
                }),
            )
            .track_scroll(&scroll_handle)
            .size_full()
            .into_any_element()
        };

        div()
            .flex_grow(1.0)
            .min_h(px(0.0))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(action_bar)
            .child(content)
    }
}
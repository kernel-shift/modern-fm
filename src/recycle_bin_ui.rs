use crate::fs_win32::{format_size, DriveInfo};
use crate::icons;
use crate::theme::Theme;
use crate::{wrap_filename, FileManager, ViewMode};
use gpui::{
    div, img, prelude::*, px, uniform_list, ClickEvent, Context, ObjectFit, SharedString,
};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::SHEmptyRecycleBinW;

pub(crate) const RECYCLE_BIN_PATH: &str = "Recycle Bin";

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
    if bytes.len() < 28 {
        return None;
    }
    let version = u64::from_le_bytes(bytes[0..8].try_into().ok()?);
    let orig_size = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let del_ticks = u64::from_le_bytes(bytes[16..24].try_into().ok()?);

    let orig_path = if version == 2 {
        let char_len = u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize;
        let max_bytes = (char_len.saturating_mul(2)).min(bytes.len().saturating_sub(28));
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

pub(crate) fn scan_recycle_bin(drives: &[DriveInfo]) -> Vec<RecycleBinItem> {
    let mut out = Vec::new();

    for drive in drives {
        let rb_root = Path::new(&drive.path).join("$RECYCLE.BIN");
        let Ok(sid_dirs) = fs::read_dir(&rb_root) else {
            continue;
        };

        for sid_entry in sid_dirs.flatten() {
            let sid_path = sid_entry.path();
            if !sid_path.is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(&sid_path) else {
                continue;
            };

            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string();
                let Some(suffix) = fname.strip_prefix("$I") else {
                    continue;
                };
                let meta_path = entry.path();
                let data_path = sid_path.join(format!("$R{suffix}"));
                if !data_path.exists() {
                    continue;
                }

                let Some((size_bytes, deleted_ticks, original_path)) = parse_i_file(&meta_path)
                else {
                    continue;
                };

                let orig_p = Path::new(&original_path);
                let name = orig_p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| original_path.clone());
                let original_dir = orig_p
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                let is_dir = data_path.is_dir();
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
                    data_path: data_path.to_string_lossy().to_string(),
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

    out.sort_unstable_by(|a, b| {
        b.deleted_ticks
            .cmp(&a.deleted_ticks)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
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
        let src = Path::new(&item.data_path);
        if !src.exists() {
            continue;
        }
        let orig = Path::new(&item.original_path);
        if let Some(parent) = orig.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
        }
        let dst = unique_restore_target(orig);
        fs::rename(src, &dst)
            .map_err(|e| format!("Cannot restore {}: {e}", item.name))?;
        let _ = fs::remove_file(&item.meta_path);
        restored += 1;
    }
    Ok(restored)
}

fn delete_permanently_blocking(items: &[RecycleBinItem]) -> Result<usize, String> {
    let mut removed = 0usize;
    for item in items {
        let src = Path::new(&item.data_path);
        if src.exists() {
            if src.is_dir() {
                fs::remove_dir_all(src)
                    .map_err(|e| format!("Cannot delete {}: {e}", item.name))?;
            } else {
                fs::remove_file(src).map_err(|e| format!("Cannot delete {}: {e}", item.name))?;
            }
        }
        let _ = fs::remove_file(&item.meta_path);
        removed += 1;
    }
    Ok(removed)
}

impl FileManager {
    pub(crate) fn reload_recycle_bin(&mut self, cx: &mut Context<Self>) {
        self.recycle_loading = true;
        self.recycle_selected.clear();
        self.recycle_anchor = None;
        let drives = self.drives.clone();

        let task = cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move {
                    let list = if drives.is_empty() {
                        crate::fs_win32::list_drives()
                    } else {
                        drives
                    };
                    scan_recycle_bin(&list)
                })
                .await;

            let _ = this.update(cx, |fm, cx| {
                fm.recycle_items = items;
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
        if self.recycle_items.is_empty() {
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
        let sel_count = self.recycle_selected.len();
        let loading = self.recycle_loading;
        let view_mode = self.view_mode;
        let details_thumbs = self.details_thumbs;
        let thumb_size = self.thumb_size;
        let scroll_handle = self.recycle_scroll_handle.clone();

        let tile_w = (thumb_size as f32 + 28.0).max(116.0);
        let grid_cols =
            (((pane_width - 28.0).max(140.0) / (tile_w + 10.0)).floor() as usize).max(1);
        let grid_rows = count.div_ceil(grid_cols);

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
                            .text_color(if count > 0 {
                                th.text
                            } else {
                                th.text_disabled
                            })
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                this.empty_recycle_bin(cx);
                            }))
                            .child(icons::glyph(
                                icons::DELETE,
                                12.0,
                                if count > 0 {
                                    th.text
                                } else {
                                    th.text_disabled
                                },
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
                            .text_color(if count > 0 {
                                th.text
                            } else {
                                th.text_disabled
                            })
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                this.restore_recycle_items(true, cx);
                            }))
                            .child(icons::glyph(
                                icons::SYNC,
                                11.0,
                                if count > 0 {
                                    th.text
                                } else {
                                    th.text_disabled
                                },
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
                    ),
            )
            .child(div().text_color(th.text_muted).child(if loading {
                "Scanning Recycle Bin...".to_string()
            } else {
                format!("{count} items")
            }));

        let content = if count == 0 {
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
                        .text_sm()
                        .text_color(th.text_muted)
                        .child(if loading {
                            "Loading Recycle Bin..."
                        } else {
                            "Recycle Bin is empty"
                        }),
                )
                .into_any_element()
        } else if view_mode == ViewMode::Details {
            let row_h = if details_thumbs { 62.0 } else { 30.0 };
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
                        .child(div().w(px(124.0)).flex_shrink_0().child("DATE DELETED"))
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
                                SharedString::from(format!("rb-list-{pane_idx}-{details_thumbs}")),
                                count,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let mut rows = Vec::with_capacity(range.len());
                                    for ix in range {
                                        let Some(item) = this.recycle_items.get(ix).cloned() else {
                                            continue;
                                        };
                                        let is_sel = this.recycle_selected.contains(&ix);
                                        let icon_img = this.get_or_request_thumb(
                                            &item.data_path,
                                            thumb_req,
                                            icon_only,
                                        );
                                        let row_bg =
                                            if is_sel { th.row_selected } else { th.bg };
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
                                                                .text_color(th.text)
                                                                .child(item.name),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(230.0))
                                                        .flex_shrink_0()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_xs()
                                                        .text_color(th.text_muted)
                                                        .child(item.original_dir),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(124.0))
                                                        .flex_shrink_0()
                                                        .text_xs()
                                                        .text_color(th.text_muted)
                                                        .child(item.deleted_label),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(82.0))
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .justify_end()
                                                        .text_xs()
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
            let row_h = thumb_size as f32 + 86.0;
            uniform_list(
                SharedString::from(format!("rb-grid-{pane_idx}-{grid_cols}-{thumb_size}")),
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
                            let is_sel = this.recycle_selected.contains(&ix);
                            let thumb_img =
                                this.get_or_request_thumb(&item.data_path, thumb_size, false);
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
                                            .h(px(34.0))
                                            .overflow_hidden()
                                            .text_center()
                                            .line_height(px(16.0))
                                            .text_xs()
                                            .text_color(th.text)
                                            .child(wrap_filename(&item.name)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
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
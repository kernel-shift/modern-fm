use crate::fs_win32::{display_name, format_size, open_recycle_bin};
use crate::icons;
use crate::image_viewer_ui::{is_viewable_image, read_image_dimensions};
use crate::ops_win32;
use crate::recycle_bin_ui::{is_recycle_bin, RecycleBinItem};
use crate::shell_menu_win32;
use crate::theme::Theme;
use crate::this_pc_ui::is_this_pc;
use crate::{normalize_path, FileManager};
use gpui::{div, img, prelude::*, px, rgb, Context, Div, ObjectFit, Window};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

const MAX_TEXT_PREVIEW_BYTES: usize = 12 * 1024;
const MAX_TEXT_PREVIEW_LINES: usize = 36;
const MAX_FOLDER_PEEK_ITEMS: usize = 500;

#[derive(Clone, Debug)]
pub(crate) struct TextPreview {
    pub lines: Vec<String>,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct PreviewData {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub ext: String,
    pub size_bytes: Option<u64>,
    pub dimensions: Option<(u32, u32)>,
    pub modified: String,
    pub created: String,
    pub attributes: String,
    pub text: Option<TextPreview>,
    pub folder_counts: Option<(usize, usize, bool)>,
    pub is_recycle: bool,
    pub original_dir: Option<String>,
    pub deleted_label: Option<String>,
}

#[derive(Clone)]
pub(crate) enum HoverTarget {
    Entry {
        path: String,
        display_title: String,
        is_dir: bool,
        ext: String,
        size: u64,
        size_known: bool,
        modified_label: String,
        parent_override: Option<String>,
    },
    Recycle(RecycleBinItem),
}

#[derive(Clone)]
pub(crate) struct HoverTipState {
    pub id: String,
    pub x: f32,
    pub y: f32,
    pub title: String,
    pub is_dir: bool,
    pub rows: Vec<(&'static str, String)>,
}

fn is_media_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4"
            | "mkv"
            | "webm"
            | "avi"
            | "mov"
            | "wmv"
            | "m4v"
            | "ts"
            | "mp3"
            | "flac"
            | "wav"
            | "m4a"
            | "ogg"
            | "aac"
            | "opus"
    )
}

fn is_text_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "txt"
            | "md"
            | "rs"
            | "toml"
            | "json"
            | "yaml"
            | "yml"
            | "py"
            | "js"
            | "ts"
            | "jsx"
            | "tsx"
            | "html"
            | "htm"
            | "css"
            | "scss"
            | "xml"
            | "csv"
            | "log"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "bat"
            | "cmd"
            | "ps1"
            | "sh"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cs"
            | "java"
            | "go"
            | "sql"
            | "gitignore"
            | "lock"
    )
}

fn format_filetime_local(ft: FILETIME) -> String {
    let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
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

fn query_win_times_local(path: &Path) -> (String, String) {
    let wide: Vec<u16> = OsStr::new(path.as_os_str())
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut data = WIN32_FIND_DATAW::default();
    let Ok(handle) = (unsafe { FindFirstFileW(PCWSTR(wide.as_ptr()), &mut data) }) else {
        return ("—".to_string(), "—".to_string());
    };
    unsafe {
        let _ = FindClose(handle);
    }
    (
        format_filetime_local(data.ftLastWriteTime),
        format_filetime_local(data.ftCreationTime),
    )
}

fn format_win_attrs(attrs: u32) -> String {
    let mut flags = Vec::new();
    if (attrs & 0x01) != 0 {
        flags.push("Read-only");
    }
    if (attrs & 0x02) != 0 {
        flags.push("Hidden");
    }
    if (attrs & 0x04) != 0 {
        flags.push("System");
    }
    if (attrs & 0x20) != 0 {
        flags.push("Archive");
    }
    if flags.is_empty() {
        "Normal".to_string()
    } else {
        flags.join(", ")
    }
}

fn format_exact_bytes(bytes: u64) -> String {
    let s = bytes.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn peek_folder_counts(p: &Path) -> Option<(usize, usize, bool)> {
    std::fs::read_dir(p).ok().map(|rd| {
        let mut dirs = 0usize;
        let mut files = 0usize;
        let mut capped = false;
        for entry in rd.flatten() {
            if dirs + files >= MAX_FOLDER_PEEK_ITEMS {
                capped = true;
                break;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                dirs += 1;
            } else {
                files += 1;
            }
        }
        (dirs, files, capped)
    })
}

fn read_text_snippet(path: &Path) -> Option<TextPreview> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; MAX_TEXT_PREVIEW_BYTES + 1];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);

    let hit_byte_cap = buf.len() > MAX_TEXT_PREVIEW_BYTES;
    if hit_byte_cap {
        buf.truncate(MAX_TEXT_PREVIEW_BYTES);
    }

    if buf.iter().take(1024).any(|&b| b == 0) {
        return None;
    }

    let text = String::from_utf8_lossy(&buf);
    let mut lines = Vec::new();
    let mut hit_line_cap = false;

    for raw_line in text.lines() {
        if lines.len() >= MAX_TEXT_PREVIEW_LINES {
            hit_line_cap = true;
            break;
        }
        let clean = raw_line.replace('\t', "  ");
        if clean.chars().count() > 140 {
            let trimmed: String = clean.chars().take(139).collect();
            lines.push(format!("{trimmed}…"));
        } else {
            lines.push(clean);
        }
    }

    Some(TextPreview {
        lines,
        truncated: hit_byte_cap || hit_line_cap,
    })
}

fn inspect_path_blocking(path: String, cached_dir_size: Option<u64>) -> PreviewData {
    let p = Path::new(&path);
    let raw_name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.clone());

    let meta = std::fs::metadata(p).ok();
    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let name = display_name(&raw_name, is_dir);
    let ext = if is_dir {
        String::new()
    } else {
        p.extension()
            .map(|e| e.to_string_lossy().to_ascii_uppercase())
            .unwrap_or_default()
    };

    let size_bytes = if is_dir {
        cached_dir_size
    } else {
        meta.as_ref().map(|m| m.len())
    };

    let dimensions = if !is_dir && is_viewable_image(&path) {
        read_image_dimensions(&path)
    } else {
        None
    };

    let (modified, created) = query_win_times_local(p);

    let attributes = meta
        .as_ref()
        .map(|m| format_win_attrs(m.file_attributes()))
        .unwrap_or_else(|| "—".to_string());

    let text = if !is_dir && is_text_extension(&ext) {
        read_text_snippet(p)
    } else {
        None
    };

    let folder_counts = if is_dir { peek_folder_counts(p) } else { None };

    PreviewData {
        path,
        name,
        is_dir,
        ext,
        size_bytes,
        dimensions,
        modified,
        created,
        attributes,
        text,
        folder_counts,
        is_recycle: false,
        original_dir: None,
        deleted_label: None,
    }
}

fn inspect_recycle_item_blocking(item: RecycleBinItem) -> PreviewData {
    let dp = Path::new(&item.data_path);
    let has_data = !item.data_path.is_empty() && std::fs::symlink_metadata(dp).is_ok();
    let (modified, created) = if has_data {
        query_win_times_local(dp)
    } else {
        ("—".to_string(), "—".to_string())
    };
    let dimensions = if has_data && !item.is_dir && is_viewable_image(&item.data_path) {
        read_image_dimensions(&item.data_path)
    } else {
        None
    };
    let folder_counts = if has_data && item.is_dir {
        peek_folder_counts(dp)
    } else {
        None
    };
    let text = if has_data && !item.is_dir && is_text_extension(&item.ext) {
        read_text_snippet(dp)
    } else {
        None
    };

    PreviewData {
        path: item.data_path,
        name: display_name(&item.name, item.is_dir),
        is_dir: item.is_dir,
        ext: item.ext,
        size_bytes: (item.size_bytes > 0).then_some(item.size_bytes),
        dimensions,
        modified,
        created,
        attributes: "Recycled".to_string(),
        text,
        folder_counts,
        is_recycle: true,
        original_dir: Some(item.original_dir),
        deleted_label: Some(item.deleted_label),
    }
}

fn build_hover_tip_blocking(
    id: String,
    target: HoverTarget,
    x: f32,
    y: f32,
    cached_dir_size: Option<u64>,
) -> HoverTipState {
    match target {
        HoverTarget::Recycle(item) => {
            let mut rows = Vec::new();
            let type_label = if item.is_dir {
                "File folder".to_string()
            } else if item.ext.is_empty() {
                "File".to_string()
            } else {
                format!("{} File", item.ext)
            };
            rows.push(("Type", type_label));
            if item.size_bytes > 0 {
                rows.push(("Size", format_size(item.size_bytes)));
            }
            if !item.original_dir.is_empty() {
                rows.push(("Original", item.original_dir));
            }
            if !item.deleted_label.is_empty() && item.deleted_label != "—" {
                rows.push(("Deleted", item.deleted_label));
            }
            if item.is_dir && !item.data_path.is_empty() {
                let dp = Path::new(&item.data_path);
                if let Some((dirs, files, capped)) = peek_folder_counts(dp) {
                    let s = if capped { "+" } else { "" };
                    rows.push(("Contents", format!("{dirs} folders, {files}{s} files")));
                }
                let (_, created) = query_win_times_local(dp);
                if created != "—" {
                    rows.push(("Created", created));
                }
            } else if !item.data_path.is_empty() && is_viewable_image(&item.data_path) {
                if let Some((w, h)) = read_image_dimensions(&item.data_path) {
                    rows.push(("Dimensions", format!("{w} × {h} px")));
                }
            }

            HoverTipState {
                id,
                x,
                y,
                title: display_name(&item.name, item.is_dir),
                is_dir: item.is_dir,
                rows,
            }
        }
        HoverTarget::Entry {
            path,
            display_title,
            is_dir,
            ext,
            size,
            size_known,
            modified_label,
            parent_override,
        } => {
            let p = Path::new(&path);
            let mut rows = Vec::new();
            let type_label = if is_dir {
                "Folder".to_string()
            } else if ext.is_empty() {
                "File".to_string()
            } else {
                format!("{ext} File")
            };
            rows.push(("Type", type_label));

            if !is_dir && is_viewable_image(&path) {
                if let Some((w, h)) = read_image_dimensions(&path) {
                    rows.push(("Dimensions", format!("{w} × {h} px")));
                }
            }

            if size_known {
                rows.push((
                    "Size",
                    format!("{} ({} B)", format_size(size), format_exact_bytes(size)),
                ));
            } else if let Some(sz) = cached_dir_size {
                rows.push(("Size", format_size(sz)));
            }

            if is_dir {
                if let Some((dirs, files, capped)) = peek_folder_counts(p) {
                    let s = if capped { "+" } else { "" };
                    rows.push(("Contents", format!("{dirs} folders, {files}{s} files")));
                }
            }

            let (mod_win, created) = query_win_times_local(p);
            let mod_show = if !modified_label.is_empty() && modified_label != "—" {
                modified_label
            } else {
                mod_win
            };
            if mod_show != "—" {
                rows.push(("Modified", mod_show));
            }
            if created != "—" {
                rows.push(("Created", created));
            }
            if let Some(loc) = parent_override {
                rows.push(("Location", loc));
            }

            HoverTipState {
                id,
                x,
                y,
                title: display_title,
                is_dir,
                rows,
            }
        }
    }
}

fn meta_row(label: &'static str, value: String, th: Theme) -> Div {
    div()
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(8.0))
        .text_xs()
        .child(div().flex_shrink_0().text_color(th.text_muted).child(label))
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(th.text)
                .child(value),
        )
}

impl FileManager {
    pub(crate) fn clear_hover_tip(&mut self) {
        self.hover_pending_id = None;
        self.hover_tip = None;
        self._hover_task = None;
    }

    pub(crate) fn begin_hover_tip(
        &mut self,
        id: String,
        target: HoverTarget,
        cx: &mut Context<Self>,
    ) {
        if self.active_drag.is_some()
            || self.pending_item_drag.is_some()
            || self.marquee.is_some()
            || self.context_menu.is_some()
            || self.tab_context_menu.is_some()
            || self.settings_modal.is_some()
            || self.batch_rename.is_some()
            || self.image_viewer.is_some()
            || self.address_edit.is_some()
        {
            return;
        }
        if self.hover_pending_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.hover_pending_id = Some(id.clone());
        self.hover_tip = None;

        let cached_dir_size = match &target {
            HoverTarget::Entry { path, is_dir, .. } if *is_dir => {
                self.folder_size_cache.get(&path.to_lowercase()).copied()
            }
            _ => None,
        };

        let check_id = id.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(420))
                .await;

            let pos_opt = this
                .update(cx, |fm, _| {
                    if fm.hover_pending_id.as_deref() != Some(check_id.as_str()) {
                        return None;
                    }
                    if fm.active_drag.is_some()
                        || fm.marquee.is_some()
                        || fm.context_menu.is_some()
                        || fm.tab_context_menu.is_some()
                        || fm.settings_modal.is_some()
                        || fm.image_viewer.is_some()
                        || fm.address_edit.is_some()
                    {
                        return None;
                    }
                    Some(fm.last_mouse_pos)
                })
                .ok()
                .flatten();

            let Some((mx, my)) = pos_opt else {
                return;
            };

            let tip = cx
                .background_executor()
                .spawn(async move { build_hover_tip_blocking(id, target, mx, my, cached_dir_size) })
                .await;

            let _ = this.update(cx, |fm, cx| {
                if fm.hover_pending_id.as_deref() == Some(check_id.as_str())
                    && fm.context_menu.is_none()
                    && fm.image_viewer.is_none()
                    && fm.settings_modal.is_none()
                {
                    fm.hover_tip = Some(tip);
                    cx.notify();
                }
            });
        });

        self._hover_task = Some(task);
    }

    pub(crate) fn end_hover_tip(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.hover_pending_id.as_deref() == Some(id) {
            self.hover_pending_id = None;
            self._hover_task = None;
            if self.hover_tip.as_ref().is_some_and(|t| t.id == id) {
                self.hover_tip = None;
                cx.notify();
            }
        }
    }

    pub(crate) fn render_hover_tip(
        &self,
        tip: &HoverTipState,
        th: Theme,
        window: &Window,
    ) -> impl IntoElement {
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width);
        let vp_h = f32::from(vp.height);
        let tip_w = 310.0f32;
        let est_h = (42.0 + tip.rows.len() as f32 * 18.0).clamp(64.0, 220.0);

        let left = if tip.x + 16.0 + tip_w > vp_w - 8.0 {
            (tip.x - tip_w - 12.0).max(8.0)
        } else {
            (tip.x + 16.0).max(8.0)
        };
        let top = if tip.y + 18.0 + est_h > vp_h - 32.0 {
            (tip.y - est_h - 10.0).max(8.0)
        } else {
            (tip.y + 18.0).max(8.0)
        };

        div()
            .id("hover-infotip")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(tip_w))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.0))
            .bg(th.toolbar_bg)
            .border_1()
            .border_color(th.border)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .pb(px(3.0))
                    .border_b_1()
                    .border_color(th.border)
                    .child(icons::glyph(
                        if tip.is_dir {
                            icons::FOLDER
                        } else {
                            icons::DOCUMENTS
                        },
                        11.0,
                        if tip.is_dir {
                            th.folder_badge_fg
                        } else {
                            th.file_badge_fg
                        },
                    ))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_grow(1.0)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_xs()
                            .text_color(th.text)
                            .child(tip.title.clone()),
                    ),
            )
            .children(
                tip.rows
                    .iter()
                    .map(|(k, v)| meta_row(k, v.clone(), th)),
            )
    }

    pub(crate) fn toggle_preview_pane(&mut self, cx: &mut Context<Self>) {
        self.show_preview_pane = !self.show_preview_pane;
        if !self.show_preview_pane {
            self.preview_target_path = None;
            self.preview_data = None;
            self.preview_loading = false;
            self._preview_task = None;
        }
        self.save_config();
        cx.notify();
    }

    pub(crate) fn sync_preview_if_needed(&mut self, cx: &mut Context<Self>) {
        if !self.show_preview_pane {
            return;
        }

        let global_search = self.is_global_search_active();
        let tab_path = self.active_tab_path();
        let on_this_pc = !global_search && is_this_pc(&tab_path);
        let on_recycle = !global_search && is_recycle_bin(&tab_path);

        if on_recycle {
            let selected = self.selected_recycle_items();
            let desired = (selected.len() == 1)
                .then(|| format!("rb::{}::{}", selected[0].data_path, selected[0].name));
            if self.preview_target_path == desired {
                return;
            }
            self.preview_target_path = desired.clone();
            self._preview_task = None;
            let Some(check_key) = desired else {
                self.preview_data = None;
                self.preview_loading = false;
                return;
            };
            let item = selected[0].clone();
            self.preview_loading = true;
            let task = cx.spawn(async move |this, cx| {
                let data = cx
                    .background_executor()
                    .spawn(async move { inspect_recycle_item_blocking(item) })
                    .await;
                let _ = this.update(cx, |fm, cx| {
                    if fm.preview_target_path.as_deref() == Some(check_key.as_str()) {
                        fm.preview_data = Some(data);
                        fm.preview_loading = false;
                        cx.notify();
                    }
                });
            });
            self._preview_task = Some(task);
            return;
        }

        let desired = if on_this_pc {
            self.this_pc_selected.clone().map(|p| normalize_path(&p))
        } else {
            self.primary_selected_entry().map(|(p, _)| normalize_path(&p))
        };

        if self.preview_target_path == desired {
            if let (Some(data), Some(path)) = (&mut self.preview_data, &desired) {
                if data.is_dir && data.size_bytes.is_none() {
                    if let Some(&sz) = self.folder_size_cache.get(&path.to_lowercase()) {
                        data.size_bytes = Some(sz);
                    }
                }
            }
            return;
        }

        self.preview_target_path = desired.clone();
        self._preview_task = None;

        let Some(target_path) = desired else {
            self.preview_data = None;
            self.preview_loading = false;
            return;
        };

        let cached_dir_size = self
            .folder_size_cache
            .get(&target_path.to_lowercase())
            .copied();

        self.preview_loading = true;
        let check_path = target_path.clone();
        let task = cx.spawn(async move |this, cx| {
            let data = cx
                .background_executor()
                .spawn(async move { inspect_path_blocking(target_path, cached_dir_size) })
                .await;

            let _ = this.update(cx, |fm, cx| {
                if fm.preview_target_path.as_deref() == Some(check_path.as_str()) {
                    fm.preview_data = Some(data);
                    fm.preview_loading = false;
                    cx.notify();
                }
            });
        });

        self._preview_task = Some(task);
    }

    pub(crate) fn render_preview_pane(
        &mut self,
        th: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let prev_w = self.preview_width;
        let img_w = (prev_w - 40.0).max(140.0);
        let img_h = (img_w * 0.78).clamp(180.0, 320.0);
        let bar_track_w = (prev_w - 28.0).max(120.0);

        let global_search = self.is_global_search_active();
        let tab_path = self.active_tab_path();
        let on_this_pc = !global_search && is_this_pc(&tab_path);
        let on_recycle = !global_search && is_recycle_bin(&tab_path);

        let pc_selected = if on_this_pc {
            self.this_pc_selected.clone()
        } else {
            None
        };
        let pc_drive = pc_selected.as_ref().and_then(|sel| {
            self.drives
                .iter()
                .find(|d| d.path.eq_ignore_ascii_case(sel))
                .cloned()
        });

        let rb_selected = if on_recycle {
            self.selected_recycle_items()
        } else {
            Vec::new()
        };

        let selected_list = if on_recycle || on_this_pc {
            Vec::new()
        } else {
            self.selected_entries()
        };

        let sel_count = if on_this_pc {
            usize::from(pc_selected.is_some())
        } else if on_recycle {
            rb_selected.len()
        } else {
            selected_list.len()
        };

        let preview_loading = self.preview_loading;
        let preview_data = self.preview_data.clone();

        let drive_thumb = pc_drive
            .as_ref()
            .and_then(|d| self.get_or_request_thumb(&d.path, 128, true));

        let thumb_opt = if pc_drive.is_none() && sel_count == 1 {
            if let Some(ref d) = preview_data {
                if d.text.is_none() && !d.path.is_empty() {
                    self.get_or_request_thumb(&d.path, 512, false)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let header = div()
            .h(px(34.0))
            .flex_shrink_0()
            .w_full()
            .px(px(12.0))
            .bg(th.sidebar_bg)
            .border_b_1()
            .border_color(th.border)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(div().text_xs().text_color(th.text_muted).child("INSPECTOR"))
            .child(
                div()
                    .id("preview-close")
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(th.text_muted)
                    .hover(move |s| s.bg(th.row_hover).text_color(th.text))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_preview_pane(cx);
                    }))
                    .child("×"),
            );

        let body = if let Some(drive) = pc_drive {
            let used_bytes = drive.total_bytes.saturating_sub(drive.free_bytes);
            let used_pct = if drive.total_bytes > 0 {
                (used_bytes as f32 / drive.total_bytes as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let pct_num = (used_pct * 100.0).round() as u32;
            let bar_w = bar_track_w * used_pct;
            let bar_color = if used_pct >= 0.90 {
                rgb(0xEF4444)
            } else {
                th.bar_fill
            };

            let open_p = drive.path.clone();
            let menu_p = drive.path.clone();
            let props_p = drive.path.clone();

            let icon_box = if let Some(timg) = drive_thumb {
                div()
                    .w_full()
                    .h(px(130.0))
                    .rounded(px(8.0))
                    .bg(th.card_bg)
                    .border_1()
                    .border_color(th.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(timg)
                            .w(px(80.0))
                            .h(px(80.0))
                            .object_fit(ObjectFit::Contain),
                    )
            } else {
                div()
                    .w_full()
                    .h(px(130.0))
                    .rounded(px(8.0))
                    .bg(th.card_bg)
                    .border_1()
                    .border_color(th.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icons::glyph(icons::DRIVE, 42.0, th.file_badge_fg))
            };

            div()
                .flex_grow(1.0)
                .min_h(px(0.0))
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .overflow_hidden()
                .child(icon_box)
                .child(div().text_sm().text_color(th.text).child(drive.label))
                .child(
                    div()
                        .w(px(bar_track_w))
                        .h(px(7.0))
                        .rounded(px(4.0))
                        .bg(th.bar_track)
                        .overflow_hidden()
                        .child(div().w(px(bar_w)).h_full().bg(bar_color)),
                )
                .child(
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(th.card_bg)
                        .border_1()
                        .border_color(th.border)
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(meta_row("Type", "Local Disk".to_string(), th))
                        .child(meta_row("File system", drive.file_system, th))
                        .child(meta_row(
                            "Space used",
                            format!("{} ({pct_num}%)", format_size(used_bytes)),
                            th,
                        ))
                        .child(meta_row("Space free", format_size(drive.free_bytes), th))
                        .child(meta_row("Total size", format_size(drive.total_bytes), th)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("prev-drv-open")
                                .flex_grow(1.0)
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(th.accent_bg)
                                .text_color(th.accent_fg)
                                .flex()
                                .justify_center()
                                .text_xs()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    this.navigate(open_p.clone(), true, cx);
                                }))
                                .child("Open"),
                        )
                        .child(
                            div()
                                .id("prev-drv-winmenu")
                                .flex_grow(1.0)
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(th.input_bg)
                                .border_1()
                                .border_color(th.border)
                                .text_color(th.text)
                                .hover(move |s| s.bg(th.row_hover))
                                .flex()
                                .justify_center()
                                .text_xs()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    shell_menu_win32::show_windows_context_menu(
                                        &menu_p,
                                        th.bg.r < 0.5,
                                    );
                                }))
                                .child("Win Menu"),
                        )
                        .child(
                            div()
                                .id("prev-drv-props")
                                .px(px(9.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(th.input_bg)
                                .border_1()
                                .border_color(th.border)
                                .text_color(th.text)
                                .hover(move |s| s.bg(th.row_hover))
                                .flex()
                                .justify_center()
                                .text_xs()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    let p = props_p.clone();
                                    std::thread::spawn(move || {
                                        ops_win32::show_properties(&p);
                                    });
                                }))
                                .child("Props"),
                        ),
                )
        } else if sel_count == 0 {
            div()
                .flex_grow(1.0)
                .p(px(16.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .child(div().text_xs().text_color(th.text).child("No item selected"))
                .child(
                    div()
                        .text_xs()
                        .text_color(th.text_muted)
                        .child(if on_recycle {
                            "Click a deleted item to inspect"
                        } else {
                            "Click a drive, folder, or file to inspect"
                        }),
                )
        } else if sel_count > 1 && on_recycle {
            let dirs = rb_selected.iter().filter(|i| i.is_dir).count();
            let files = sel_count - dirs;
            let total_bytes: u64 = rb_selected
                .iter()
                .map(|i| i.size_bytes)
                .fold(0u64, u64::saturating_add);

            div()
                .flex_grow(1.0)
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .p(px(14.0))
                        .rounded(px(8.0))
                        .bg(th.card_bg)
                        .border_1()
                        .border_color(th.border)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_sm()
                                .text_color(th.text)
                                .child(format!("{sel_count} recycled items")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.text_muted)
                                .child(format!("{dirs} folders  •  {files} files")),
                        ),
                )
                .child(meta_row("Total Size", format_size(total_bytes), th))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("prev-rb-multi-restore")
                                .flex_grow(1.0)
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(th.accent_bg)
                                .text_color(th.accent_fg)
                                .flex()
                                .justify_center()
                                .text_xs()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    this.restore_recycle_items(false, cx);
                                }))
                                .child("Restore"),
                        )
                        .child(
                            div()
                                .id("prev-rb-multi-del")
                                .flex_grow(1.0)
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(th.input_bg)
                                .border_1()
                                .border_color(th.border)
                                .text_color(th.text)
                                .flex()
                                .justify_center()
                                .text_xs()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    this.delete_recycle_items_permanently(cx);
                                }))
                                .child("Delete"),
                        ),
                )
        } else if sel_count > 1 {
            let dirs = selected_list.iter().filter(|(_, e)| e.is_dir).count();
            let files = sel_count - dirs;
            let known_bytes: u64 = selected_list
                .iter()
                .filter(|(_, e)| e.size_known)
                .map(|(_, e)| e.size)
                .fold(0u64, u64::saturating_add);

            div()
                .flex_grow(1.0)
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .p(px(14.0))
                        .rounded(px(8.0))
                        .bg(th.card_bg)
                        .border_1()
                        .border_color(th.border)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_sm()
                                .text_color(th.text)
                                .child(format!("{sel_count} items selected")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.text_muted)
                                .child(format!("{dirs} folders  •  {files} files")),
                        ),
                )
                .child(meta_row(
                    "Known Size",
                    if known_bytes > 0 {
                        format_size(known_bytes)
                    } else {
                        "—".to_string()
                    },
                    th,
                ))
                .child(
                    div()
                        .mt(px(4.0))
                        .id("prev-multi-copy-paths")
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(th.input_bg)
                        .border_1()
                        .border_color(th.border)
                        .flex()
                        .justify_center()
                        .text_xs()
                        .text_color(th.text)
                        .hover(move |s| s.bg(th.row_hover))
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.copy_selected_paths_to_clipboard(cx);
                        }))
                        .child("Copy All Paths"),
                )
        } else if let Some(data) = preview_data {
            let type_label = if data.is_dir {
                "Folder".to_string()
            } else if data.ext.is_empty() {
                "File".to_string()
            } else {
                format!("{} File", data.ext)
            };

            let size_label = match data.size_bytes {
                Some(b) => format!("{} ({} B)", format_size(b), format_exact_bytes(b)),
                None => "Calculating…".to_string(),
            };

            let visual_box = if let Some(tp) = data.text {
                let line_count = tp.lines.len();
                let mut code_box = div()
                    .w_full()
                    .h(px(230.0))
                    .flex_shrink_0()
                    .p(px(8.0))
                    .rounded(px(7.0))
                    .bg(th.input_bg)
                    .border_1()
                    .border_color(th.border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(2.0));

                if tp.lines.is_empty() {
                    code_box = code_box.child(
                        div()
                            .text_xs()
                            .text_color(th.text_muted)
                            .child("(Empty text file)"),
                    );
                } else {
                    for line in tp.lines {
                        code_box = code_box.child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_xs()
                                .text_color(th.text)
                                .child(if line.is_empty() { " ".to_string() } else { line }),
                        );
                    }
                    if tp.truncated {
                        code_box = code_box.child(
                            div()
                                .mt(px(4.0))
                                .text_xs()
                                .text_color(th.text_muted)
                                .child(format!("… showing first {line_count} lines")),
                        );
                    }
                }
                code_box
            } else if let Some(timg) = thumb_opt {
                div()
                    .w_full()
                    .h(px(img_h + 14.0))
                    .flex_shrink_0()
                    .p(px(6.0))
                    .rounded(px(8.0))
                    .bg(th.card_bg)
                    .border_1()
                    .border_color(th.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        img(timg)
                            .w(px(img_w))
                            .h(px(img_h))
                            .object_fit(ObjectFit::Contain),
                    )
            } else {
                let tag = if data.is_dir {
                    "FOLDER".to_string()
                } else if data.ext.is_empty() {
                    "FILE".to_string()
                } else {
                    data.ext.clone()
                };
                div()
                    .w_full()
                    .h(px(170.0))
                    .flex_shrink_0()
                    .rounded(px(8.0))
                    .bg(if data.is_dir {
                        th.folder_badge_bg
                    } else {
                        th.file_badge_bg
                    })
                    .border_1()
                    .border_color(th.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(if data.is_dir {
                        th.folder_badge_fg
                    } else {
                        th.file_badge_fg
                    })
                    .child(tag)
            };

            let mut meta_card = div()
                .w_full()
                .p(px(10.0))
                .rounded(px(7.0))
                .bg(th.card_bg)
                .border_1()
                .border_color(th.border)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(meta_row("Type", type_label, th))
                .child(meta_row("Size", size_label, th));

            if let Some((w, h)) = data.dimensions {
                meta_card = meta_card.child(meta_row("Dimensions", format!("{w} × {h} px"), th));
            }
            if let Some(ref orig) = data.original_dir {
                meta_card = meta_card.child(meta_row("Original", orig.clone(), th));
            }
            if let Some(ref del) = data.deleted_label {
                meta_card = meta_card.child(meta_row("Deleted", del.clone(), th));
            } else {
                meta_card = meta_card
                    .child(meta_row("Modified", data.modified, th))
                    .child(meta_row("Created", data.created, th))
                    .child(meta_row("Attributes", data.attributes, th));
            }

            let mut details = div()
                .flex_grow(1.0)
                .min_h(px(0.0))
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .overflow_hidden()
                .child(visual_box)
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_sm()
                        .text_color(th.text)
                        .child(data.name.clone()),
                )
                .child(meta_card);

            if let Some((dirs, files, capped)) = data.folder_counts {
                let suffix = if capped { "+" } else { "" };
                details = details.child(meta_row(
                    "Contents",
                    format!("{dirs} folders, {files}{suffix} files"),
                    th,
                ));
            }

            let actions = if data.is_recycle {
                div()
                    .mt(px(2.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("prev-rb-restore")
                            .flex_grow(1.0)
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.accent_bg)
                            .text_color(th.accent_fg)
                            .flex()
                            .justify_center()
                            .text_xs()
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.restore_recycle_items(false, cx);
                            }))
                            .child("Restore"),
                    )
                    .child(
                        div()
                            .id("prev-rb-del")
                            .flex_grow(1.0)
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_color(th.text)
                            .hover(move |s| s.bg(th.row_hover))
                            .flex()
                            .justify_center()
                            .text_xs()
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.delete_recycle_items_permanently(cx);
                            }))
                            .child("Delete"),
                    )
                    .child(
                        div()
                            .id("prev-rb-expl")
                            .px(px(9.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_color(th.text)
                            .hover(move |s| s.bg(th.row_hover))
                            .flex()
                            .justify_center()
                            .text_xs()
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                open_recycle_bin();
                            }))
                            .child("Explorer"),
                    )
            } else {
                let open_p = data.path.clone();
                let open_is_dir = data.is_dir;
                let is_media = !data.is_dir && is_media_extension(&data.ext);
                let is_wall = !data.is_dir && ops_win32::is_wallpaper_image(&data.path);
                let props_p = data.path.clone();

                let mut row = div()
                    .mt(px(2.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("prev-open")
                            .flex_grow(1.0)
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.accent_bg)
                            .text_color(th.accent_fg)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(5.0))
                            .text_xs()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                if open_is_dir {
                                    this.navigate(open_p.clone(), true, cx);
                                } else {
                                    crate::fs_win32::open_with_default_app(&open_p);
                                }
                            }))
                            .when(is_media, |el| {
                                el.child(icons::glyph(icons::PLAY, 10.0, th.accent_fg))
                            })
                            .child(if is_media { "Play" } else { "Open" }),
                    )
                    .child(
                        div()
                            .id("prev-copy-path")
                            .flex_grow(1.0)
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_color(th.text)
                            .hover(move |s| s.bg(th.row_hover))
                            .flex()
                            .justify_center()
                            .text_xs()
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.copy_selected_paths_to_clipboard(cx);
                            }))
                            .child("Copy Path"),
                    )
                    .child(
                        div()
                            .id("prev-props")
                            .px(px(9.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_color(th.text)
                            .hover(move |s| s.bg(th.row_hover))
                            .flex()
                            .justify_center()
                            .text_xs()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                let p = props_p.clone();
                                std::thread::spawn(move || {
                                    ops_win32::show_properties(&p);
                                });
                            }))
                            .child("Props"),
                    );

                if data.is_dir {
                    let pin_path = data.path.clone();
                    let is_fav = self.is_favorite(&pin_path);
                    row = row.child(
                        div()
                            .id("prev-pin")
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if is_fav { th.accent_bg } else { th.input_bg })
                            .border_1()
                            .border_color(th.border)
                            .text_color(if is_fav { th.accent_fg } else { th.text })
                            .text_xs()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.toggle_favorite(pin_path.clone(), cx);
                            }))
                            .child(if is_fav { "★" } else { "☆" }),
                    );
                } else if is_wall {
                    let wp_path = data.path.clone();
                    row = row.child(
                        div()
                            .id("prev-wallpaper")
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_color(th.text)
                            .hover(move |s| s.bg(th.row_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.set_wallpaper_target(wp_path.clone(), cx);
                            }))
                            .child(icons::glyph(icons::WALLPAPER, 12.0, th.accent_bg)),
                    );
                }
                row
            };

            details
                .child(actions)
                .child(
                    div()
                        .mt(px(2.0))
                        .text_xs()
                        .text_color(th.text_muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(data.path),
                )
        } else {
            div()
                .flex_grow(1.0)
                .p(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(th.text_muted)
                .child(if preview_loading {
                    "Loading details…"
                } else {
                    "Select an item to inspect"
                })
        };

        div()
            .w(px(prev_w))
            .flex_shrink_0()
            .h_full()
            .bg(th.bg)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(body)
    }
}
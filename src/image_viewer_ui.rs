use crate::fs_win32::{format_size, open_with_default_app};
use crate::icons;
use crate::theme::Theme;
use crate::FileManager;
use gpui::{
    div, img, prelude::*, px, rgb, rgba, Context, KeyDownEvent, MouseButton, ObjectFit,
    ScrollStrategy, Window,
};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(crate) struct ViewerItem {
    pub entry_idx: usize,
    pub path: String,
    pub name: String,
    pub size: u64,
}

#[derive(Clone)]
pub(crate) struct ImageViewerState {
    pub pane_idx: usize,
    pub items: Vec<ViewerItem>,
    pub current: usize,
    /// `None` = Fit to window, `Some(scale)` = explicit zoom multiplier (e.g. 1.0 = 100%).
    pub zoom: Option<f32>,
    pub dimensions: Option<(u32, u32)>,
}

pub(crate) fn is_viewable_image(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "jfif" | "ico"
    )
}

/// Fast zero-dependency header reader for PNG, JPEG, GIF, BMP, and WebP dimensions.
pub(crate) fn read_image_dimensions(path: &str) -> Option<(u32, u32)> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; 65536];
    let n = file.read(&mut buf).ok()?;
    let b = &buf[..n];
    if b.len() < 16 {
        return None;
    }

    // PNG
    if b.len() >= 24 && b.starts_with(b"\x89PNG\r\n\x1a\n") {
        let w = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
        let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }

    // GIF
    if b.len() >= 10 && (b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([b[6], b[7]]) as u32;
        let h = u16::from_le_bytes([b[8], b[9]]) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }

    // BMP
    if b.len() >= 26 && b.starts_with(b"BM") {
        let w = i32::from_le_bytes([b[18], b[19], b[20], b[21]]).unsigned_abs();
        let h = i32::from_le_bytes([b[22], b[23], b[24], b[25]]).unsigned_abs();
        return (w > 0 && h > 0).then_some((w, h));
    }

    // WebP
    if b.len() >= 30 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        match &b[12..16] {
            b"VP8X" => {
                let w = (u32::from_le_bytes([b[24], b[25], b[26], 0]) & 0x00FF_FFFF) + 1;
                let h = (u32::from_le_bytes([b[27], b[28], b[29], 0]) & 0x00FF_FFFF) + 1;
                return Some((w, h));
            }
            b"VP8L" if b.len() >= 25 => {
                let bits = u32::from_le_bytes([b[21], b[22], b[23], b[24]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                return Some((w, h));
            }
            b"VP8 " if b.len() >= 30 => {
                let w = (u16::from_le_bytes([b[26], b[27]]) & 0x3FFF) as u32;
                let h = (u16::from_le_bytes([b[28], b[29]]) & 0x3FFF) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            _ => {}
        }
    }

    // JPEG
    if b[0] == 0xFF && b[1] == 0xD8 {
        let mut i = 2usize;
        while i + 9 < b.len() {
            if b[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < b.len() && b[i] == 0xFF {
                i += 1;
            }
            if i >= b.len() {
                break;
            }
            let marker = b[i];
            i += 1;

            if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
                continue;
            }
            if i + 2 > b.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([b[i], b[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > b.len() {
                break;
            }

            if matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            ) && seg_len >= 7
            {
                let h = u16::from_be_bytes([b[i + 3], b[i + 4]]) as u32;
                let w = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }

    None
}

impl FileManager {
    pub(crate) fn open_image_viewer(
        &mut self,
        pane_idx: usize,
        target_path: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_viewable_image(target_path) {
            return false;
        }

        let tab = self.panes[pane_idx].active();
        let mut items = Vec::new();
        let mut current = 0usize;

        for (idx, entry) in tab.display_entries.iter().enumerate() {
            if entry.is_dir {
                continue;
            }
            let full = Self::entry_full_path(&tab.current_path, entry);
            if is_viewable_image(&full) {
                if full.eq_ignore_ascii_case(target_path) {
                    current = items.len();
                }
                items.push(ViewerItem {
                    entry_idx: idx,
                    path: full,
                    name: entry.name.clone(),
                    size: entry.size,
                });
            }
        }

        if items.is_empty() {
            return false;
        }

        let dims = read_image_dimensions(&items[current].path);
        self.context_menu = None;
        self.tab_context_menu = None;
        self.address_edit = None;
        self.search_focused = false;
        self.image_viewer = Some(ImageViewerState {
            pane_idx,
            items,
            current,
            zoom: None,
            dimensions: dims,
        });
        cx.notify();
        true
    }

    pub(crate) fn viewer_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(v) = &mut self.image_viewer else {
            return;
        };
        if v.items.is_empty() {
            return;
        }
        let len = v.items.len() as isize;
        let next = (v.current as isize + delta).rem_euclid(len) as usize;
        v.current = next;
        v.zoom = None;
        v.dimensions = read_image_dimensions(&v.items[next].path);
        let pane_idx = v.pane_idx;
        let entry_idx = v.items[next].entry_idx;

        let cols = self.panes[pane_idx].last_grid_cols.max(1);
        let view_mode = self.view_mode;
        let tab = self.panes[pane_idx].active_mut();
        if entry_idx < tab.display_entries.len() {
            tab.select_single(entry_idx);
            let row = if matches!(view_mode, crate::ViewMode::Grid | crate::ViewMode::Tiles) {
                entry_idx / cols
            } else {
                entry_idx
            };
            tab.scroll_handle.scroll_to_item(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    pub(crate) fn viewer_zoom_step(&mut self, zoom_in: bool, cx: &mut Context<Self>) {
        let Some(v) = &mut self.image_viewer else {
            return;
        };
        let steps: [f32; 7] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0];
        let cur = v.zoom.unwrap_or(1.0);
        let next = if zoom_in {
            steps
                .iter()
                .copied()
                .find(|&s| s > cur + 0.01)
                .unwrap_or(3.0)
        } else {
            steps
                .iter()
                .rev()
                .copied()
                .find(|&s| s < cur - 0.01)
                .unwrap_or(0.25)
        };
        v.zoom = Some(next);
        cx.notify();
    }

    pub(crate) fn viewer_delete_current(&mut self, cx: &mut Context<Self>) {
        let (path, name) = {
            let Some(v) = &self.image_viewer else {
                return;
            };
            let Some(item) = v.items.get(v.current) else {
                return;
            };
            (item.path.clone(), item.name.clone())
        };

        if let Some(v) = &mut self.image_viewer {
            v.items.remove(v.current);
            if v.items.is_empty() {
                self.image_viewer = None;
            } else {
                if v.current >= v.items.len() {
                    v.current = v.items.len() - 1;
                }
                v.zoom = None;
                v.dimensions = read_image_dimensions(&v.items[v.current].path);
            }
        }

        self.status_notice = Some(format!("Moving {name} to Recycle Bin..."));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(crate::ops_win32::delete_items_to_recycle_bin(&[path]));
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(()) => {
                        fm.status_notice = Some(format!("Moved to Recycle Bin: {name}"));
                        fm.refresh_current(cx);
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("Delete failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn handle_image_viewer_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                self.image_viewer = None;
                cx.notify();
            }
            "right" | "space" => self.viewer_step(1, cx),
            "left" | "backspace" => self.viewer_step(-1, cx),
            "home" => {
                if let Some(v) = &mut self.image_viewer {
                    if !v.items.is_empty() {
                        v.current = 0;
                        v.zoom = None;
                        v.dimensions = read_image_dimensions(&v.items[0].path);
                        cx.notify();
                    }
                }
            }
            "end" => {
                if let Some(v) = &mut self.image_viewer {
                    if !v.items.is_empty() {
                        v.current = v.items.len() - 1;
                        v.zoom = None;
                        v.dimensions = read_image_dimensions(&v.items[v.current].path);
                        cx.notify();
                    }
                }
            }
            "=" | "+" => self.viewer_zoom_step(true, cx),
            "-" => self.viewer_zoom_step(false, cx),
            "0" => {
                if let Some(v) = &mut self.image_viewer {
                    v.zoom = None;
                    cx.notify();
                }
            }
            "1" => {
                if let Some(v) = &mut self.image_viewer {
                    v.zoom = Some(1.0);
                    cx.notify();
                }
            }
            "delete" => self.viewer_delete_current(cx),
            _ => {}
        }
    }

    pub(crate) fn render_image_viewer(
        &self,
        viewer: &ImageViewerState,
        th: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(item) = viewer.items.get(viewer.current) else {
            return div().id("viewer-empty");
        };

        let vp = window.viewport_size();
        let avail_w = (f32::from(vp.width) - 120.0).max(260.0);
        let avail_h = (f32::from(vp.height) - 110.0).max(200.0);

        let (img_w, img_h) = match viewer.zoom {
            None => (avail_w, avail_h),
            Some(scale) => {
                if let Some((iw, ih)) = viewer.dimensions {
                    (
                        (iw as f32 * scale).clamp(48.0, 4800.0),
                        (ih as f32 * scale).clamp(48.0, 4800.0),
                    )
                } else {
                    (avail_w * scale, avail_h * scale)
                }
            }
        };

        let zoom_label = match viewer.zoom {
            None => "Fit".to_string(),
            Some(s) => format!("{}%", (s * 100.0).round() as u32),
        };
        let dim_label = match viewer.dimensions {
            Some((w, h)) => format!("{w} × {h}"),
            None => "—".to_string(),
        };
        let count_label = format!("{} / {}", viewer.current + 1, viewer.items.len());
        let size_label = format_size(item.size);
        let open_path = item.path.clone();
        let wp_path = item.path.clone();
        let img_path = PathBuf::from(&item.path);
        let can_nav = viewer.items.len() > 1;

        div()
            .id("image-viewer-overlay")
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .bg(rgba(0x090A0EE8))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            // Top bar
            .child(
                div()
                    .h(px(46.0))
                    .flex_shrink_0()
                    .w_full()
                    .px(px(16.0))
                    .bg(rgba(0x111319F2))
                    .border_b_1()
                    .border_color(rgb(0x2A2D38))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .text_xs()
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_grow(1.0)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(th.accent_bg)
                                    .text_color(th.accent_fg)
                                    .flex_shrink_0()
                                    .child(count_label),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_sm()
                                    .text_color(rgb(0xF3F4F6))
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(rgb(0x9CA3AF))
                                    .child(format!("{dim_label}  •  {size_label}")),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("v-zoom-out")
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .rounded(px(5.0))
                                    .bg(rgb(0x1F2430))
                                    .border_1()
                                    .border_color(rgb(0x323846))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_color(rgb(0xE5E7EB))
                                    .hover(|s| s.bg(rgb(0x2D3445)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.viewer_zoom_step(false, cx);
                                    }))
                                    .child("−"),
                            )
                            .child(
                                div()
                                    .id("v-zoom-fit")
                                    .px(px(9.0))
                                    .h(px(26.0))
                                    .rounded(px(5.0))
                                    .bg(rgb(0x1F2430))
                                    .border_1()
                                    .border_color(rgb(0x323846))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_color(rgb(0xE5E7EB))
                                    .hover(|s| s.bg(rgb(0x2D3445)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(v) = &mut this.image_viewer {
                                            v.zoom = if v.zoom.is_some() { None } else { Some(1.0) };
                                            cx.notify();
                                        }
                                    }))
                                    .child(zoom_label),
                            )
                            .child(
                                div()
                                    .id("v-zoom-in")
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .rounded(px(5.0))
                                    .bg(rgb(0x1F2430))
                                    .border_1()
                                    .border_color(rgb(0x323846))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_color(rgb(0xE5E7EB))
                                    .hover(|s| s.bg(rgb(0x2D3445)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.viewer_zoom_step(true, cx);
                                    }))
                                    .child("+"),
                            )
                            .child(
                                div()
                                    .id("v-wallpaper")
                                    .px(px(9.0))
                                    .h(px(26.0))
                                    .rounded(px(5.0))
                                    .bg(rgb(0x1F2430))
                                    .border_1()
                                    .border_color(rgb(0x323846))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .cursor_pointer()
                                    .text_color(rgb(0xE5E7EB))
                                    .hover(|s| s.bg(rgb(0x2D3445)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_wallpaper_target(wp_path.clone(), cx);
                                    }))
                                    .child(icons::glyph(icons::WALLPAPER, 11.0, rgb(0x60A5FA)))
                                    .child("Wallpaper"),
                            )
                            .child(
                                div()
                                    .id("v-open-ext")
                                    .px(px(9.0))
                                    .h(px(26.0))
                                    .rounded(px(5.0))
                                    .bg(rgb(0x1F2430))
                                    .border_1()
                                    .border_color(rgb(0x323846))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .text_color(rgb(0xE5E7EB))
                                    .hover(|s| s.bg(rgb(0x2D3445)))
                                    .on_click(cx.listener(move |_, _, _, _| {
                                        open_with_default_app(&open_path);
                                    }))
                                    .child("Open External"),
                            )
                            .child(
                                div()
                                    .id("v-delete")
                                    .px(px(9.0))
                                    .h(px(26.0))
                                    .rounded(px(5.0))
                                    .bg(rgb(0x3B181A))
                                    .border_1()
                                    .border_color(rgb(0x7F1D1D))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .cursor_pointer()
                                    .text_color(rgb(0xFCA5A5))
                                    .hover(|s| s.bg(rgb(0x5B1F22)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.viewer_delete_current(cx);
                                    }))
                                    .child(icons::glyph(icons::DELETE, 11.0, rgb(0xF87171)))
                                    .child("Delete"),
                            )
                            .child(
                                div()
                                    .id("v-close")
                                    .w(px(28.0))
                                    .h(px(26.0))
                                    .rounded(px(5.0))
                                    .bg(rgb(0x1F2430))
                                    .border_1()
                                    .border_color(rgb(0x323846))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_color(rgb(0xF3F4F6))
                                    .hover(|s| s.bg(rgb(0xDC2626)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.image_viewer = None;
                                        cx.notify();
                                    }))
                                    .child("×"),
                            ),
                    ),
            )
            // Center stage
            .child(
                div()
                    .id("v-stage")
                    .relative()
                    .flex_grow(1.0)
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.image_viewer = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("v-img-wrap")
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.stop_propagation();
                            }))
                            .child(
                                img(img_path)
                                    .w(px(img_w))
                                    .h(px(img_h))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .when(can_nav, |el| {
                        el.child(
                            div()
                                .id("v-prev")
                                .absolute()
                                .left(px(16.0))
                                .w(px(40.0))
                                .h(px(56.0))
                                .rounded(px(8.0))
                                .bg(rgba(0x181B24CC))
                                .border_1()
                                .border_color(rgb(0x353B4B))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(rgba(0x2A3142EE)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.viewer_step(-1, cx);
                                }))
                                .child(icons::glyph(icons::BACK, 16.0, rgb(0xF3F4F6))),
                        )
                        .child(
                            div()
                                .id("v-next")
                                .absolute()
                                .right(px(16.0))
                                .w(px(40.0))
                                .h(px(56.0))
                                .rounded(px(8.0))
                                .bg(rgba(0x181B24CC))
                                .border_1()
                                .border_color(rgb(0x353B4B))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(rgba(0x2A3142EE)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.viewer_step(1, cx);
                                }))
                                .child(icons::glyph(icons::FORWARD, 16.0, rgb(0xF3F4F6))),
                        )
                    }),
            )
            // Bottom hint bar
            .child(
                div()
                    .h(px(28.0))
                    .flex_shrink_0()
                    .w_full()
                    .px(px(16.0))
                    .bg(rgba(0x111319E8))
                    .border_t_1()
                    .border_color(rgb(0x2A2D38))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(rgb(0x9CA3AF))
                    .child(item.path.clone())
                    .child("← / → Browse   •   + / − Zoom   •   0 Fit   •   1 100%   •   Del Delete   •   Esc Close"),
            )
    }
}
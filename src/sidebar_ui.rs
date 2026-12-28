use crate::config::FavoriteItem;
use crate::fs_win32::{format_size, list_subfolders_fast, DriveInfo};
use crate::icons;
use crate::recycle_bin_ui::{is_recycle_bin, RECYCLE_BIN_PATH};
use crate::theme::Theme;
use crate::this_pc_ui::{is_this_pc, THIS_PC_PATH};
use crate::{breadcrumb_segments, normalize_path, FileManager};
use gpui::{div, img, prelude::*, px, rgb, uniform_list, Context, Image, ObjectFit, SharedString};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) struct TreeRow {
    pub label: String,
    pub path: String,
    pub depth: usize,
    pub expanded: bool,
    pub loading: bool,
}

fn push_tree_children(
    parent_key: &str,
    depth: usize,
    expanded: &HashSet<String>,
    children_map: &HashMap<String, Vec<(String, String)>>,
    loading_set: &HashSet<String>,
    out: &mut Vec<TreeRow>,
) {
    if depth > 16 {
        return;
    }
    let Some(kids) = children_map.get(parent_key) else {
        return;
    };
    for (name, full_path) in kids {
        let norm = normalize_path(full_path);
        let key = norm.to_lowercase();
        let is_exp = expanded.contains(&key);
        let is_load = loading_set.contains(&key);
        out.push(TreeRow {
            label: name.clone(),
            path: norm,
            depth,
            expanded: is_exp,
            loading: is_load,
        });
        if is_exp {
            push_tree_children(&key, depth + 1, expanded, children_map, loading_set, out);
        }
    }
}

fn folder_leaf_name(path: &str) -> String {
    if is_this_pc(path) {
        return THIS_PC_PATH.to_string();
    }
    if is_recycle_bin(path) {
        return RECYCLE_BIN_PATH.to_string();
    }
    let trimmed = path.trim_end_matches('\\');
    if trimmed.len() <= 2 {
        format!("{trimmed}\\")
    } else {
        trimmed.rsplit('\\').next().unwrap_or(path).to_string()
    }
}

fn shell_icon_or_glyph(
    icon: Option<Arc<Image>>,
    size: f32,
    fallback_glyph: &'static str,
    fallback_color: gpui::Rgba,
) -> gpui::AnyElement {
    if let Some(im) = icon {
        img(im)
            .w(px(size))
            .h(px(size))
            .flex_shrink_0()
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        icons::glyph(fallback_glyph, (size - 2.0).max(10.0), fallback_color).into_any_element()
    }
}

impl FileManager {
    pub(crate) fn is_favorite(&self, path: &str) -> bool {
        let norm = normalize_path(path);
        self.favorites
            .iter()
            .any(|f| f.path.eq_ignore_ascii_case(&norm))
    }

    pub(crate) fn toggle_favorite(&mut self, path: String, cx: &mut Context<Self>) {
        if is_this_pc(&path) {
            return;
        }
        let norm = normalize_path(&path);
        if let Some(pos) = self
            .favorites
            .iter()
            .position(|f| f.path.eq_ignore_ascii_case(&norm))
        {
            let removed = self.favorites.remove(pos);
            self.status_notice = Some(format!("Unpinned: {}", removed.name));
        } else {
            let name = folder_leaf_name(&norm);
            self.status_notice = Some(format!("Pinned to Favorites: {name}"));
            self.favorites.push(FavoriteItem { name, path: norm });
            self.show_favorites_bar = true;
        }
        self.save_config();
        cx.notify();
    }

    pub(crate) fn remove_favorite(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.favorites.len() {
            let removed = self.favorites.remove(idx);
            self.status_notice = Some(format!("Unpinned: {}", removed.name));
            self.save_config();
            cx.notify();
        }
    }

    pub(crate) fn rebuild_tree_rows(&mut self) {
        self.tree_rows.clear();
        for drive in &self.drives {
            let norm = normalize_path(&drive.path);
            let key = norm.to_lowercase();
            let is_exp = self.tree_expanded.contains(&key);
            let is_load = self.tree_loading.contains(&key);
            self.tree_rows.push(TreeRow {
                label: drive.label.clone(),
                path: norm,
                depth: 0,
                expanded: is_exp,
                loading: is_load,
            });
            if is_exp {
                push_tree_children(
                    &key,
                    1,
                    &self.tree_expanded,
                    &self.tree_children,
                    &self.tree_loading,
                    &mut self.tree_rows,
                );
            }
        }
    }

    pub(crate) fn load_tree_children(&mut self, path: String, cx: &mut Context<Self>) {
        let norm = normalize_path(&path);
        let key = norm.to_lowercase();
        if !self.tree_loading.insert(key.clone()) {
            return;
        }

        let show_hidden = self.show_hidden;
        let show_system = self.show_system_files;
        cx.spawn(async move |this, cx| {
            let kids = cx
                .background_executor()
                .spawn(async move { list_subfolders_fast(&norm, show_hidden, show_system) })
                .await;
            let _ = this.update(cx, |fm, cx| {
                fm.tree_loading.remove(&key);
                fm.tree_children.insert(key, kids);
                fm.rebuild_tree_rows();
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_tree_node(&mut self, path: String, cx: &mut Context<Self>) {
        let norm = normalize_path(&path);
        let key = norm.to_lowercase();
        if self.tree_expanded.contains(&key) {
            self.tree_expanded.remove(&key);
        } else {
            self.tree_expanded.insert(key.clone());
            if !self.tree_children.contains_key(&key) {
                self.load_tree_children(norm, cx);
            }
        }
        self.rebuild_tree_rows();
        cx.notify();
    }

    pub(crate) fn sync_tree_to_path(&mut self, path: String, cx: &mut Context<Self>) {
        if is_this_pc(&path) || is_recycle_bin(&path) {
            return;
        }
        let segs = breadcrumb_segments(&path);
        for (_, anc_path) in segs {
            if is_this_pc(&anc_path) {
                continue;
            }
            let norm = normalize_path(&anc_path);
            let key = norm.to_lowercase();
            self.tree_expanded.insert(key.clone());
            if !self.tree_children.contains_key(&key) {
                self.load_tree_children(norm, cx);
            }
        }
        self.rebuild_tree_rows();
        cx.notify();
    }

    pub(crate) fn reload_expanded_tree_nodes(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.tree_expanded.iter().cloned().collect();
        self.tree_children.clear();
        self.tree_loading.clear();
        for key in keys {
            self.load_tree_children(key, cx);
        }
        self.rebuild_tree_rows();
    }

    pub(crate) fn render_favorites_bar(
        &mut self,
        current_path: &str,
        th: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let on_this_pc = is_this_pc(current_path) || is_recycle_bin(current_path);
        let pinned_now = !on_this_pc && self.is_favorite(current_path);
        let pin_target = current_path.to_string();
        let cur_path = current_path.to_string();

        let fav_items: Vec<(FavoriteItem, Option<Arc<Image>>)> = self
            .favorites
            .clone()
            .into_iter()
            .map(|fav| {
                let icon = self.get_or_request_thumb(&fav.path, 32, true);
                (fav, icon)
            })
            .collect();

        let mut bar = div()
            .h(px(32.0))
            .flex_shrink_0()
            .w_full()
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .bg(th.header_bg)
            .border_b_1()
            .border_color(th.border)
            .overflow_hidden()
            .child(
                div()
                    .id("fav-pin-btn")
                    .flex_shrink_0()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .text_xs()
                    .bg(if pinned_now { th.accent_bg } else { th.input_bg })
                    .border_1()
                    .border_color(if pinned_now { th.accent_bg } else { th.border })
                    .text_color(if on_this_pc {
                        th.text_disabled
                    } else if pinned_now {
                        th.accent_fg
                    } else {
                        th.text
                    })
                    .hover(move |s| {
                        s.bg(if pinned_now {
                            th.accent_bg
                        } else {
                            th.row_hover
                        })
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.toggle_favorite(pin_target.clone(), cx);
                    }))
                    .child(icons::glyph(
                        if pinned_now {
                            icons::STAR_SOLID
                        } else {
                            icons::STAR_OUTLINE
                        },
                        11.0,
                        if on_this_pc {
                            th.text_disabled
                        } else if pinned_now {
                            th.accent_fg
                        } else {
                            th.folder_badge_fg
                        },
                    ))
                    .child(if pinned_now { "Pinned" } else { "Pin" }),
            );

        if fav_items.is_empty() {
            bar = bar.child(
                div()
                    .text_xs()
                    .text_color(th.text_muted)
                    .child("Pin frequent folders here with Pin or Right-Click → Pin to Favorites"),
            );
        } else {
            for (i, (fav, icon)) in fav_items.into_iter().enumerate() {
                let active = cur_path.eq_ignore_ascii_case(&fav.path);
                let target = fav.path.clone();
                bar = bar.child(
                    div()
                        .h(px(23.0))
                        .flex_shrink_0()
                        .rounded(px(5.0))
                        .bg(if active { th.row_selected } else { th.card_bg })
                        .border_1()
                        .border_color(if active { th.accent_bg } else { th.border })
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(
                            div()
                                .id(("fav-go", i))
                                .h_full()
                                .px(px(7.0))
                                .max_w(px(160.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .cursor_pointer()
                                .overflow_hidden()
                                .text_xs()
                                .text_color(if active { th.text } else { th.text_muted })
                                .hover(move |s| s.text_color(th.text))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    this.navigate(target.clone(), true, cx);
                                }))
                                .child(shell_icon_or_glyph(
                                    icon,
                                    14.0,
                                    icons::FOLDER,
                                    th.folder_badge_fg,
                                ))
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(fav.name),
                                ),
                        )
                        .child(
                            div()
                                .id(("fav-rm", i))
                                .w(px(18.0))
                                .h(px(18.0))
                                .mr(px(2.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(th.text_muted)
                                .hover(move |s| s.bg(th.row_hover).text_color(th.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_favorite(i, cx);
                                }))
                                .child("×"),
                        ),
                );
            }
        }

        bar
    }

    pub(crate) fn render_sidebar(
        &mut self,
        current_path: String,
        th: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let show_quick = self.show_quick_access;
        let show_drives = self.show_drives_panel;
        let on_this_pc = is_this_pc(&current_path);
        let on_recycle = is_recycle_bin(&current_path);
        let tree_count = self.tree_rows.len();
        let tree_scroll = self.tree_scroll_handle.clone();
        let sync_path = current_path.clone();
        let cur_for_tree = current_path.clone();
        let sb_w = self.sidebar_width;
        let bar_track_w = (sb_w - 46.0).max(80.0);

        let pc_icon = self.get_or_request_thumb(THIS_PC_PATH, 32, true);
        let rb_icon = self.get_or_request_thumb(RECYCLE_BIN_PATH, 32, true);

        let quick_items: Vec<(String, String, Option<Arc<Image>>)> = self
            .quick_links
            .clone()
            .into_iter()
            .map(|(label, path)| {
                let icon = self.get_or_request_thumb(&path, 32, true);
                (label, path, icon)
            })
            .collect();

        let drive_items: Vec<(DriveInfo, Option<Arc<Image>>)> = self
            .drives
            .clone()
            .into_iter()
            .map(|drive| {
                let icon = self.get_or_request_thumb(&drive.path, 32, true);
                (drive, icon)
            })
            .collect();

        let mut sb = div()
            .w(px(sb_w))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(th.sidebar_bg)
            .border_r_1()
            .border_color(th.border)
            .p(px(10.0))
            .gap(px(4.0))
            .overflow_hidden()
            // Top "This PC" shortcut
            .child(
                div()
                    .id("sb-this-pc")
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .text_xs()
                    .bg(if on_this_pc {
                        th.row_selected
                    } else {
                        th.sidebar_bg
                    })
                    .text_color(th.text)
                    .hover(move |s| {
                        s.bg(if on_this_pc {
                            th.row_selected_hover
                        } else {
                            th.row_hover
                        })
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.navigate(THIS_PC_PATH.to_string(), true, cx);
                    }))
                    .child(shell_icon_or_glyph(
                        pc_icon,
                        16.0,
                        icons::THIS_PC,
                        th.file_badge_fg,
                    ))
                    .child("This PC"),
            )
            // Collapsible Quick Access Header
            .child(
                div()
                    .id("sb-hdr-quick")
                    .mt(px(4.0))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(th.text_muted)
                    .hover(move |s| s.bg(th.row_hover).text_color(th.text))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_quick_access = !this.show_quick_access;
                        cx.notify();
                    }))
                    .child("QUICK ACCESS")
                    .child(if show_quick { "▾" } else { "▸" }),
            );

        if show_quick {
            sb = sb
                .children(
                    quick_items
                        .into_iter()
                        .enumerate()
                        .map(|(i, (label, path, icon))| {
                            let active = current_path.eq_ignore_ascii_case(&path);
                            let target = path.clone();
                            let glyph_code = icons::quick_link_glyph(&label);
                            div()
                                .id(("quick", i))
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .text_xs()
                                .bg(if active { th.row_selected } else { th.sidebar_bg })
                                .hover(move |s| {
                                    s.bg(if active {
                                        th.row_selected_hover
                                    } else {
                                        th.row_hover
                                    })
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    this.navigate(target.clone(), true, cx);
                                }))
                                .child(shell_icon_or_glyph(
                                    icon,
                                    16.0,
                                    glyph_code,
                                    th.folder_badge_fg,
                                ))
                                .child(label)
                        }),
                )
                .child(
                    div()
                        .id("sb-recycle-bin")
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .text_xs()
                        .bg(if on_recycle {
                            th.row_selected
                        } else {
                            th.sidebar_bg
                        })
                        .text_color(th.text)
                        .hover(move |s| {
                            s.bg(if on_recycle {
                                th.row_selected_hover
                            } else {
                                th.row_hover
                            })
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.navigate(RECYCLE_BIN_PATH.to_string(), true, cx);
                        }))
                        .child(shell_icon_or_glyph(
                            rb_icon,
                            16.0,
                            icons::DELETE,
                            th.text_muted,
                        ))
                        .child("Recycle Bin"),
                );
        }

        // Collapsible Drives Header
        sb = sb.child(
            div()
                .id("sb-hdr-drives")
                .mt(px(6.0))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(th.text_muted)
                .hover(move |s| s.bg(th.row_hover).text_color(th.text))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_drives_panel = !this.show_drives_panel;
                    cx.notify();
                }))
                .child("DRIVES")
                .child(if show_drives { "▾" } else { "▸" }),
        );

        if show_drives {
            sb = sb.children(drive_items.into_iter().enumerate().map(|(i, (drive, icon))| {
                let active = !on_this_pc
                    && !on_recycle
                    && current_path
                        .to_ascii_uppercase()
                        .starts_with(&drive.path.to_ascii_uppercase());
                let target = drive.path.clone();
                let used_pct = if drive.total_bytes > 0 {
                    let used = drive.total_bytes.saturating_sub(drive.free_bytes) as f32;
                    (used / drive.total_bytes as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let bar_w = bar_track_w * used_pct;
                let bar_color = if used_pct >= 0.90 {
                    rgb(0xEF4444)
                } else {
                    th.bar_fill
                };
                let free_str = if drive.total_bytes > 0 {
                    format!(
                        "{} free of {}",
                        format_size(drive.free_bytes),
                        format_size(drive.total_bytes)
                    )
                } else {
                    String::new()
                };

                div()
                    .id(("drive", i))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .bg(if active { th.row_selected } else { th.sidebar_bg })
                    .hover(move |s| {
                        s.bg(if active {
                            th.row_selected_hover
                        } else {
                            th.row_hover
                        })
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.navigate(target.clone(), true, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(shell_icon_or_glyph(
                                icon,
                                16.0,
                                icons::DRIVE,
                                th.file_badge_fg,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(drive.label),
                            ),
                    )
                    .child(
                        div()
                            .w(px(bar_track_w))
                            .h(px(4.0))
                            .rounded(px(2.0))
                            .bg(th.bar_track)
                            .overflow_hidden()
                            .child(div().w(px(bar_w)).h_full().bg(bar_color)),
                    )
                    .child(div().text_xs().text_color(th.text_muted).child(free_str))
            }));
        }

        // Expandable Folder Tree Header + Virtualized Tree List with Guide Lines
        sb.child(
            div()
                .mt(px(8.0))
                .pt(px(6.0))
                .border_t_1()
                .border_color(th.border)
                .px(px(6.0))
                .py(px(3.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(th.text_muted)
                .child("FOLDER TREE")
                .child(
                    div()
                        .id("sb-tree-sync")
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(th.input_bg)
                        .border_1()
                        .border_color(th.border)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .text_color(th.text_muted)
                        .hover(move |s| s.bg(th.row_hover).text_color(th.text))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.sync_tree_to_path(sync_path.clone(), cx);
                        }))
                        .child(icons::glyph(icons::SYNC, 10.0, th.text_muted))
                        .child("Sync"),
                ),
        )
        .child(
            div()
                .flex_grow(1.0)
                .min_h(px(0.0))
                .w_full()
                .overflow_hidden()
                .child(
                    uniform_list(
                        SharedString::from("sidebar-folder-tree"),
                        tree_count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            let mut items = Vec::with_capacity(range.len());
                            for ix in range {
                                let Some(row) = this.tree_rows.get(ix).cloned() else {
                                    continue;
                                };
                                let is_active = cur_for_tree.eq_ignore_ascii_case(&row.path);
                                let indent = (row.depth as f32 * 12.0).min(100.0);
                                let chevron = if row.loading {
                                    "…"
                                } else if row.expanded {
                                    "▾"
                                } else {
                                    "▸"
                                };
                                let (node_icon, node_color) = if row.depth == 0 {
                                    (icons::DRIVE, th.file_badge_fg)
                                } else if row.expanded {
                                    (icons::FOLDER_OPEN, th.folder_badge_fg)
                                } else {
                                    (icons::FOLDER, th.folder_badge_fg)
                                };
                                let shell_icon = this.get_or_request_thumb(&row.path, 32, true);
                                let toggle_path = row.path.clone();
                                let nav_path = row.path.clone();

                                let mut row_el = div()
                                    .id(("tree-row", ix))
                                    .relative()
                                    .w_full()
                                    .h(px(26.0))
                                    .pl(px(3.0 + indent))
                                    .pr(px(4.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .bg(if is_active {
                                        th.row_selected
                                    } else {
                                        th.sidebar_bg
                                    })
                                    .hover(move |s| {
                                        s.bg(if is_active {
                                            th.row_selected_hover
                                        } else {
                                            th.row_hover
                                        })
                                    });

                                for d in 0..row.depth.min(8) {
                                    row_el = row_el.child(
                                        div()
                                            .absolute()
                                            .left(px(10.0 + d as f32 * 12.0))
                                            .top(px(0.0))
                                            .h_full()
                                            .w(px(1.0))
                                            .bg(th.border),
                                    );
                                }

                                items.push(
                                    row_el
                                        .child(
                                            div()
                                                .id(("tree-exp", ix))
                                                .w(px(16.0))
                                                .h(px(20.0))
                                                .flex_shrink_0()
                                                .rounded(px(4.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(th.text_muted)
                                                .hover(move |s| {
                                                    s.bg(th.row_hover).text_color(th.text)
                                                })
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        window.focus(&this.focus_handle, cx);
                                                        this.toggle_tree_node(
                                                            toggle_path.clone(),
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .child(chevron),
                                        )
                                        .child(
                                            div()
                                                .id(("tree-nav", ix))
                                                .flex_grow(1.0)
                                                .min_w(px(0.0))
                                                .h_full()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(6.0))
                                                .cursor_pointer()
                                                .overflow_hidden()
                                                .text_xs()
                                                .text_color(if is_active {
                                                    th.text
                                                } else {
                                                    th.text_muted
                                                })
                                                .hover(move |s| s.text_color(th.text))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        window.focus(&this.focus_handle, cx);
                                                        this.navigate(nav_path.clone(), true, cx);
                                                    },
                                                ))
                                                .child(shell_icon_or_glyph(
                                                    shell_icon,
                                                    15.0,
                                                    node_icon,
                                                    node_color,
                                                ))
                                                .child(
                                                    div()
                                                        .flex_grow(1.0)
                                                        .min_w(px(0.0))
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .child(row.label),
                                                ),
                                        ),
                                );
                            }
                            items
                        }),
                    )
                    .track_scroll(&tree_scroll)
                    .size_full(),
                ),
        )
    }
}
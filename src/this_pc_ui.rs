use crate::fs_win32::format_size;
use crate::icons;
use crate::shell_menu_win32;
use crate::theme::Theme;
use crate::{ContextMenuState, FileManager};
use gpui::{
    div, img, prelude::*, px, rgb, ClickEvent, Context, MouseButton, MouseDownEvent, ObjectFit,
};

pub(crate) const THIS_PC_PATH: &str = "This PC";

pub(crate) fn is_this_pc(path: &str) -> bool {
    let clean = path.trim().trim_end_matches(['\\', '/']);
    clean.is_empty()
        || clean.eq_ignore_ascii_case("this pc")
        || clean.eq_ignore_ascii_case("computer")
        || clean.eq_ignore_ascii_case("my computer")
}

impl FileManager {
    pub(crate) fn render_this_pc_view(
        &mut self,
        pane_idx: usize,
        th: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let quick_links = self.quick_links.clone();
        let drives = self.drives.clone();
        let selected_pc = self.this_pc_selected.clone();
        let is_dark = th.bg.r < 0.5;

        let mut folder_cards = Vec::with_capacity(quick_links.len());
        for (i, (label, path)) in quick_links.into_iter().enumerate() {
            let icon_img = self.get_or_request_thumb(&path, 64, false);
            let target = path.clone();
            let target_r = path.clone();
            let is_sel = selected_pc
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case(&path))
                .unwrap_or(false);
            let fallback_glyph = icons::quick_link_glyph(&label);

            let icon_box = if let Some(timg) = icon_img {
                div()
                    .w(px(36.0))
                    .h(px(36.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(timg)
                            .w(px(34.0))
                            .h(px(34.0))
                            .object_fit(ObjectFit::Contain),
                    )
            } else {
                div()
                    .w(px(36.0))
                    .h(px(36.0))
                    .flex_shrink_0()
                    .rounded(px(7.0))
                    .bg(th.folder_badge_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icons::glyph(fallback_glyph, 18.0, th.folder_badge_fg))
            };

            let card_bg = if is_sel { th.row_selected } else { th.card_bg };
            let card_hover = if is_sel {
                th.row_selected_hover
            } else {
                th.row_hover
            };

            folder_cards.push(
                div()
                    .id(("pc-folder", pane_idx * 1_000 + i))
                    .w(px(196.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(card_bg)
                    .border_1()
                    .border_color(if is_sel { th.accent_bg } else { th.border })
                    .cursor_pointer()
                    .hover(move |s| s.bg(card_hover).border_color(th.accent_bg))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.focus_handle, cx);
                            this.switch_active_pane(pane_idx, cx);
                            this.address_edit = None;
                            this.search_focused = false;
                            this.prompt = None;
                            this.this_pc_selected = Some(target_r.clone());
                            if event.modifiers.shift {
                                this.context_menu = None;
                                shell_menu_win32::show_windows_context_menu(&target_r, is_dark);
                            } else {
                                this.context_menu = Some(ContextMenuState {
                                    pane_idx,
                                    x: f32::from(event.position.x),
                                    y: f32::from(event.position.y),
                                    target_idx: None,
                                    target_path_override: Some(target_r.clone()),
                                    target_is_dir_override: true,
                                });
                            }
                            cx.notify();
                        }),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        this.context_menu = None;
                        this.address_edit = None;
                        this.search_focused = false;
                        this.switch_active_pane(pane_idx, cx);
                        this.this_pc_selected = Some(target.clone());
                        if event.click_count() == 2 {
                            this.navigate_pane(pane_idx, target.clone(), true, cx);
                        } else {
                            cx.notify();
                        }
                    }))
                    .child(icon_box)
                    .child(
                        div()
                            .flex_grow(1.0)
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(th.text)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(th.text_muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(path),
                            ),
                    ),
            );
        }

        let mut drive_cards = Vec::with_capacity(drives.len());
        for (i, drive) in drives.into_iter().enumerate() {
            let icon_img = self.get_or_request_thumb(&drive.path, 64, true);
            let target = drive.path.clone();
            let target_r = drive.path.clone();
            let is_sel = selected_pc
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case(&drive.path))
                .unwrap_or(false);

            let used_pct = if drive.total_bytes > 0 {
                let used = drive.total_bytes.saturating_sub(drive.free_bytes) as f32;
                (used / drive.total_bytes as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let pct_num = (used_pct * 100.0).round() as u32;
            let bar_w = 186.0 * used_pct;
            let bar_color = if used_pct >= 0.90 {
                rgb(0xEF4444)
            } else {
                th.bar_fill
            };

            let space_str = if drive.total_bytes > 0 {
                format!(
                    "{} free of {}  ({}%)",
                    format_size(drive.free_bytes),
                    format_size(drive.total_bytes),
                    pct_num
                )
            } else {
                "Storage details unavailable".to_string()
            };

            let icon_box = if let Some(timg) = icon_img {
                div()
                    .w(px(40.0))
                    .h(px(40.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(timg)
                            .w(px(38.0))
                            .h(px(38.0))
                            .object_fit(ObjectFit::Contain),
                    )
            } else {
                div()
                    .w(px(40.0))
                    .h(px(40.0))
                    .flex_shrink_0()
                    .rounded(px(8.0))
                    .bg(th.file_badge_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icons::glyph(icons::DRIVE, 20.0, th.file_badge_fg))
            };

            let card_bg = if is_sel { th.row_selected } else { th.card_bg };
            let card_hover = if is_sel {
                th.row_selected_hover
            } else {
                th.row_hover
            };

            drive_cards.push(
                div()
                    .id(("pc-drive", pane_idx * 1_000 + i))
                    .w(px(270.0))
                    .p(px(12.0))
                    .rounded(px(9.0))
                    .bg(card_bg)
                    .border_1()
                    .border_color(if is_sel { th.accent_bg } else { th.border })
                    .cursor_pointer()
                    .hover(move |s| s.bg(card_hover).border_color(th.accent_bg))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.focus_handle, cx);
                            this.switch_active_pane(pane_idx, cx);
                            this.address_edit = None;
                            this.search_focused = false;
                            this.prompt = None;
                            this.this_pc_selected = Some(target_r.clone());
                            if event.modifiers.shift {
                                this.context_menu = None;
                                shell_menu_win32::show_windows_context_menu(&target_r, is_dark);
                            } else {
                                this.context_menu = Some(ContextMenuState {
                                    pane_idx,
                                    x: f32::from(event.position.x),
                                    y: f32::from(event.position.y),
                                    target_idx: None,
                                    target_path_override: Some(target_r.clone()),
                                    target_is_dir_override: true,
                                });
                            }
                            cx.notify();
                        }),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        this.context_menu = None;
                        this.address_edit = None;
                        this.search_focused = false;
                        this.switch_active_pane(pane_idx, cx);
                        this.this_pc_selected = Some(target.clone());
                        if event.click_count() == 2 {
                            this.navigate_pane(pane_idx, target.clone(), true, cx);
                        } else {
                            cx.notify();
                        }
                    }))
                    .child(icon_box)
                    .child(
                        div()
                            .flex_grow(1.0)
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(th.text)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(drive.label),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(th.input_bg)
                                            .border_1()
                                            .border_color(th.border)
                                            .text_xs()
                                            .text_color(th.text_muted)
                                            .child(drive.file_system),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(186.0))
                                    .h(px(6.0))
                                    .rounded(px(3.0))
                                    .bg(th.bar_track)
                                    .overflow_hidden()
                                    .child(div().w(px(bar_w)).h_full().bg(bar_color)),
                            )
                            .child(div().text_xs().text_color(th.text_muted).child(space_str)),
                    ),
            );
        }

        div()
            .id(("this-pc-scroll", pane_idx))
            .size_full()
            .p(px(18.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                window.focus(&this.focus_handle, cx);
                this.context_menu = None;
                this.address_edit = None;
                this.search_focused = false;
                this.switch_active_pane(pane_idx, cx);
                this.this_pc_selected = None;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(icons::glyph(icons::THIS_PC, 20.0, th.accent_bg))
                    .child(div().text_base().text_color(th.text).child("This PC")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(th.text_muted)
                            .child("DEVICES AND DRIVES"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(10.0))
                            .children(drive_cards),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(th.text_muted)
                            .child("USER FOLDERS"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(10.0))
                            .children(folder_cards),
                    ),
            )
    }
}
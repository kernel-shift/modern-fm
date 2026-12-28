use crate::icons;
use crate::theme::Theme;
use crate::this_pc_ui::THIS_PC_PATH;
use crate::{parent_path, FileManager, InlinePrompt, PromptKind};
use gpui::{div, prelude::*, px, rgb, Context, MouseButton, Window};

pub(crate) const TAB_COLOR_SWATCHES: &[(u32, &str)] = &[
    (0x3B82F6, "Blue"),
    (0x10B981, "Emerald"),
    (0x22C55E, "Green"),
    (0xF59E0B, "Amber"),
    (0xEF4444, "Red"),
    (0xA855F7, "Purple"),
    (0xEC4899, "Pink"),
    (0x06B6D4, "Cyan"),
];

#[derive(Clone)]
pub(crate) struct TabContextMenuState {
    pub pane_idx: usize,
    pub tab_idx: usize,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone)]
pub(crate) struct ClosedTabInfo {
    pub pane_idx: usize,
    pub path: String,
    pub custom_title: Option<String>,
    pub tab_color: Option<u32>,
}

impl FileManager {
    pub(crate) fn duplicate_tab(&mut self, pane_idx: usize, tab_idx: usize, cx: &mut Context<Self>) {
        let Some(src) = self.panes[pane_idx].tabs.get(tab_idx) else {
            return;
        };
        let path = src.current_path.clone();
        let custom_title = src.custom_title.clone();
        let tab_color = src.tab_color;
        self.open_new_tab(pane_idx, path, cx);
        let tab = self.panes[pane_idx].active_mut();
        tab.custom_title = custom_title;
        tab.tab_color = tab_color;
        cx.notify();
    }

    pub(crate) fn duplicate_tab_to_other_pane(
        &mut self,
        pane_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(src) = self.panes[pane_idx].tabs.get(tab_idx) else {
            return;
        };
        let path = src.current_path.clone();
        let custom_title = src.custom_title.clone();
        let tab_color = src.tab_color;

        if !self.dual_pane {
            self.dual_pane = true;
            self.save_config();
        }
        let other = 1 - pane_idx;
        if self.panes[other].tabs.len() == 1 && self.panes[other].active().current_path.is_empty() {
            self.navigate_pane(other, path, false, cx);
        } else {
            self.open_new_tab(other, path, cx);
        }
        let tab = self.panes[other].active_mut();
        tab.custom_title = custom_title;
        tab.tab_color = tab_color;
        cx.notify();
    }

    pub(crate) fn open_parent_as_tab(
        &mut self,
        pane_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(src) = self.panes[pane_idx].tabs.get(tab_idx) else {
            return;
        };
        if let Some(parent) = parent_path(&src.current_path) {
            self.open_new_tab(pane_idx, parent, cx);
        }
    }

    pub(crate) fn open_rename_tab_prompt(
        &mut self,
        pane_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.panes[pane_idx].tabs.get(tab_idx) else {
            return;
        };
        let current = tab.title();
        self.tab_context_menu = None;
        self.context_menu = None;
        self.address_edit = None;
        self.batch_rename = None;
        self.search_focused = false;
        self.prompt = Some(InlinePrompt {
            kind: PromptKind::RenameTab { pane_idx, tab_idx },
            value: current,
        });
        cx.notify();
    }

    pub(crate) fn set_tab_color(
        &mut self,
        pane_idx: usize,
        tab_idx: usize,
        color: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.panes[pane_idx].tabs.get_mut(tab_idx) {
            tab.tab_color = color;
            cx.notify();
        }
    }

    pub(crate) fn toggle_tab_lock(
        &mut self,
        pane_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.panes[pane_idx].tabs.get_mut(tab_idx) {
            tab.locked = !tab.locked;
            self.status_notice = Some(if tab.locked {
                format!("Locked tab: {}", tab.title())
            } else {
                format!("Unlocked tab: {}", tab.title())
            });
            cx.notify();
        }
    }

    pub(crate) fn undo_close_tab(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.closed_tabs.pop() else {
            return;
        };
        let target_pane = if info.pane_idx == 1 && !self.dual_pane {
            0
        } else {
            info.pane_idx
        };
        self.open_new_tab(target_pane, info.path, cx);
        let tab = self.panes[target_pane].active_mut();
        tab.custom_title = info.custom_title;
        tab.tab_color = info.tab_color;
        cx.notify();
    }

    fn close_tabs_matching(
        &mut self,
        pane_idx: usize,
        anchor_idx: usize,
        predicate: impl Fn(usize) -> bool,
        cx: &mut Context<Self>,
    ) {
        let pane = &mut self.panes[pane_idx];
        if anchor_idx >= pane.tabs.len() {
            return;
        }
        let prev_active_id = pane.active().id;
        let anchor_id = pane.tabs[anchor_idx].id;

        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(pane.tabs.len());
        for (i, tab) in pane.tabs.drain(..).enumerate() {
            if i != anchor_idx && !tab.locked && predicate(i) {
                removed.push(ClosedTabInfo {
                    pane_idx,
                    path: tab.current_path,
                    custom_title: tab.custom_title,
                    tab_color: tab.tab_color,
                });
            } else {
                kept.push(tab);
            }
        }
        pane.tabs = kept;

        if removed.is_empty() {
            return;
        }
        for info in removed {
            self.closed_tabs.push(info);
            if self.closed_tabs.len() > 20 {
                self.closed_tabs.remove(0);
            }
        }

        let new_active = self.panes[pane_idx]
            .tabs
            .iter()
            .position(|t| t.id == prev_active_id)
            .or_else(|| {
                self.panes[pane_idx]
                    .tabs
                    .iter()
                    .position(|t| t.id == anchor_id)
            })
            .unwrap_or(0);
        self.panes[pane_idx].active_tab = new_active;

        let new_path = self.panes[pane_idx].active().current_path.clone();
        let new_tid = self.panes[pane_idx].active().id;
        self.address_edit = None;
        self.marquee = None;
        self.reset_pending_thumbs();
        self.start_pane_watcher(pane_idx, new_path.clone(), cx);
        self.start_folder_sizes(pane_idx, new_tid, new_path, cx);
        cx.notify();
    }

    pub(crate) fn close_tabs_left(&mut self, pane_idx: usize, tab_idx: usize, cx: &mut Context<Self>) {
        self.close_tabs_matching(pane_idx, tab_idx, |i| i < tab_idx, cx);
    }

    pub(crate) fn close_tabs_right(
        &mut self,
        pane_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        self.close_tabs_matching(pane_idx, tab_idx, |i| i > tab_idx, cx);
    }

    pub(crate) fn close_other_tabs(
        &mut self,
        pane_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        self.close_tabs_matching(pane_idx, tab_idx, |i| i != tab_idx, cx);
    }

    pub(crate) fn render_tab_context_menu(
        &self,
        menu: &TabContextMenuState,
        th: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pane_idx = menu.pane_idx;
        let tab_idx = menu.tab_idx;
        let pane = &self.panes[pane_idx];
        let tab_count = pane.tabs.len();
        let Some(tab) = pane.tabs.get(tab_idx) else {
            return div().into_any_element();
        };

        let is_locked = tab.locked;
        let cur_color = tab.tab_color;
        let can_parent = parent_path(&tab.current_path).is_some();
        let has_left = pane.tabs[..tab_idx].iter().any(|t| !t.locked);
        let has_right = pane.tabs.get(tab_idx + 1..).is_some_and(|s| s.iter().any(|t| !t.locked));
        let has_others = has_left || has_right;
        let can_close = tab_count > 1 && !is_locked;
        let has_undo = !self.closed_tabs.is_empty();
        let dual_pane = self.dual_pane;
        let split_horizontal = self.split_horizontal;
        let tab_bar_bottom = self.tab_bar_bottom;

        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width);
        let vp_h = f32::from(vp.height);
        let menu_w = 248.0f32;
        let est_h = 468.0f32;
        let left = menu.x.clamp(8.0, (vp_w - menu_w - 8.0).max(8.0));
        let top = if menu.y + est_h > vp_h - 8.0 {
            (menu.y - est_h).max(8.0)
        } else {
            menu.y.max(8.0)
        };

        let sep = || div().my(px(4.0)).h(px(1.0)).w_full().bg(th.border);

        let mut swatch_row = div()
            .mx(px(4.0))
            .px(px(10.0))
            .py(px(5.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(div().text_color(th.text_muted).child("Tab Color"))
            .child({
                let mut dots = div().flex().flex_row().items_center().gap(px(4.0));
                dots = dots.child(
                    div()
                        .id("tctx-color-none")
                        .w(px(15.0))
                        .h(px(15.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(th.input_bg)
                        .border_1()
                        .border_color(if cur_color.is_none() {
                            th.accent_bg
                        } else {
                            th.border
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(th.text_muted)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.tab_context_menu = None;
                            this.set_tab_color(pane_idx, tab_idx, None, cx);
                        }))
                        .child("×"),
                );
                for (i, &(hex, _name)) in TAB_COLOR_SWATCHES.iter().enumerate() {
                    let active = cur_color == Some(hex);
                    dots = dots.child(
                        div()
                            .id(("tctx-color", i))
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgb(hex))
                            .border_1()
                            .border_color(if active { th.text } else { th.border })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab_context_menu = None;
                                this.set_tab_color(pane_idx, tab_idx, Some(hex), cx);
                            })),
                    );
                }
                dots
            });
        swatch_row = swatch_row;

        let card = div()
            .id("tab-ctx-card")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(menu_w))
            .py(px(5.0))
            .rounded(px(8.0))
            .bg(th.toolbar_bg)
            .border_1()
            .border_color(th.border)
            .shadow_lg()
            .flex()
            .flex_col()
            .text_xs()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("tctx-new")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        this.open_new_tab(pane_idx, THIS_PC_PATH.to_string(), cx);
                    }))
                    .child("Open New Tab")
                    .child(div().text_color(th.text_muted).child("Ctrl+T")),
            )
            .child(
                div()
                    .id("tctx-dup")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        this.duplicate_tab(pane_idx, tab_idx, cx);
                    }))
                    .child("Duplicate Tab"),
            )
            .child(
                div()
                    .id("tctx-dup-other")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        this.duplicate_tab_to_other_pane(pane_idx, tab_idx, cx);
                    }))
                    .child(if dual_pane && split_horizontal {
                        "Duplicate Tab Below"
                    } else {
                        "Duplicate to Other Pane"
                    }),
            )
            .child(sep())
            .child(
                div()
                    .id("tctx-parent")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .text_color(if can_parent {
                        th.text
                    } else {
                        th.text_disabled
                    })
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        if can_parent {
                            this.open_parent_as_tab(pane_idx, tab_idx, cx);
                        }
                    }))
                    .child("Open Parent as Tab"),
            )
            .child(
                div()
                    .id("tctx-split")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tab_context_menu = None;
                        this.toggle_dual_pane(cx);
                    }))
                    .child(if dual_pane {
                        "Exit Dual Display"
                    } else {
                        "Split to Dual Display"
                    })
                    .child(div().text_color(th.text_muted).child("Ctrl+\\")),
            )
            .child(
                div()
                    .id("tctx-undo")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(if has_undo { th.text } else { th.text_disabled })
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        if has_undo {
                            this.undo_close_tab(cx);
                        }
                    }))
                    .child("Undo Close Tab")
                    .child(div().text_color(th.text_muted).child("Ctrl+Shift+T")),
            )
            .child(sep())
            .child(
                div()
                    .id("tctx-rename")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_rename_tab_prompt(pane_idx, tab_idx, cx);
                    }))
                    .child(icons::glyph(icons::RENAME, 12.0, th.text_muted))
                    .child("Rename Tab…"),
            )
            .child(swatch_row)
            .child(
                div()
                    .id("tctx-lock")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        this.toggle_tab_lock(pane_idx, tab_idx, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(icons::glyph(
                                icons::LOCK,
                                12.0,
                                if is_locked {
                                    th.accent_bg
                                } else {
                                    th.text_muted
                                },
                            ))
                            .child(if is_locked { "Unlock Tab" } else { "Lock Tab" }),
                    )
                    .child(
                        div()
                            .text_color(if is_locked {
                                th.accent_bg
                            } else {
                                th.text_muted
                            })
                            .child(if is_locked { "ON" } else { "" }),
                    ),
            )
            .child(sep())
            .child(
                div()
                    .id("tctx-close-left")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_color(if has_left { th.text } else { th.text_disabled })
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        if has_left {
                            this.close_tabs_left(pane_idx, tab_idx, cx);
                        }
                    }))
                    .child("Close Tabs to Left"),
            )
            .child(
                div()
                    .id("tctx-close-right")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_color(if has_right {
                        th.text
                    } else {
                        th.text_disabled
                    })
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        if has_right {
                            this.close_tabs_right(pane_idx, tab_idx, cx);
                        }
                    }))
                    .child("Close Tabs to Right"),
            )
            .child(
                div()
                    .id("tctx-close-others")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_color(if has_others {
                        th.text
                    } else {
                        th.text_disabled
                    })
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        if has_others {
                            this.close_other_tabs(pane_idx, tab_idx, cx);
                        }
                    }))
                    .child("Close All Other Tabs"),
            )
            .child(
                div()
                    .id("tctx-close")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(if can_close {
                        th.text
                    } else {
                        th.text_disabled
                    })
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_context_menu = None;
                        if can_close {
                            this.close_tab(pane_idx, tab_idx, cx);
                        }
                    }))
                    .child("Close Tab")
                    .child(div().text_color(th.text_muted).child("Ctrl+W")),
            )
            .child(sep())
            .child(
                div()
                    .id("tctx-pos")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tab_context_menu = None;
                        this.tab_bar_bottom = !this.tab_bar_bottom;
                        this.save_config();
                        cx.notify();
                    }))
                    .child("Tab Position")
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(th.input_bg)
                            .text_color(th.accent_bg)
                            .child(if tab_bar_bottom { "Bottom" } else { "Top" }),
                    ),
            )
            .child(
                div()
                    .id("tctx-settings")
                    .mx(px(4.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tab_context_menu = None;
                        this.open_settings(cx);
                    }))
                    .child(icons::glyph(icons::SETTINGS, 12.0, th.text_muted))
                    .child("Settings…"),
            );

        div()
            .id("tab-ctx-backdrop")
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.tab_context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.tab_context_menu = None;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element()
    }
}
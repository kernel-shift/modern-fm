use crate::recycle_bin_ui::is_recycle_bin;
use crate::theme::Theme;
use crate::this_pc_ui::is_this_pc;
use crate::{FileManager, ViewMode};
use gpui::{div, prelude::*, px, Context, MouseButton, MouseDownEvent, MouseMoveEvent};
use std::collections::HashSet;

#[derive(Clone)]
pub(crate) struct MarqueeState {
    pub pane_idx: usize,
    pub vp_left: f32,
    pub vp_top: f32,
    pub vp_width: f32,
    pub vp_height: f32,
    pub start_x: f32,
    pub start_y: f32,
    pub start_scroll_y: f32,
    pub cur_x: f32,
    pub cur_y: f32,
    pub additive: bool,
    pub base_selection: HashSet<usize>,
    pub active: bool,
}

impl FileManager {
    pub(crate) fn is_marquee_active(&self) -> bool {
        self.marquee.as_ref().is_some_and(|m| m.active)
    }

    pub(crate) fn begin_marquee(&mut self, pane_idx: usize, event: &MouseDownEvent) {
        if self.active_drag.is_some()
            || self.context_menu.is_some()
            || self.settings_modal.is_some()
            || self.batch_rename.is_some()
            || event.click_count >= 2
        {
            return;
        }

        let (path, bounds, scroll_y, base_selection) = {
            let tab = self.panes[pane_idx].active();
            let st = tab.scroll_handle.0.borrow();
            let b = st.base_handle.bounds();
            let sy = (-f32::from(st.base_handle.offset().y)).max(0.0);
            (
                tab.current_path.clone(),
                b,
                sy,
                tab.selected_indices.clone(),
            )
        };

        if is_this_pc(&path) || is_recycle_bin(&path) {
            return;
        }

        let vp_w = f32::from(bounds.size.width);
        let vp_h = f32::from(bounds.size.height);
        if vp_w <= 1.0 || vp_h <= 1.0 {
            return;
        }

        let sx = f32::from(event.position.x);
        let sy_screen = f32::from(event.position.y);

        self.marquee = Some(MarqueeState {
            pane_idx,
            vp_left: f32::from(bounds.origin.x),
            vp_top: f32::from(bounds.origin.y),
            vp_width: vp_w,
            vp_height: vp_h,
            start_x: sx,
            start_y: sy_screen,
            start_scroll_y: scroll_y,
            cur_x: sx,
            cur_y: sy_screen,
            additive: event.modifiers.control || event.modifiers.shift,
            base_selection,
            active: false,
        });
    }

    pub(crate) fn update_marquee(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(mut m) = self.marquee.clone() else {
            return;
        };

        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_marquee(cx);
            return;
        }

        let mx = f32::from(event.position.x);
        let my = f32::from(event.position.y);
        m.cur_x = mx;
        m.cur_y = my;

        if !m.active {
            if (mx - m.start_x).abs() < 5.0 && (my - m.start_y).abs() < 5.0 {
                self.marquee = Some(m);
                return;
            }
            m.active = true;
            self.switch_active_pane(m.pane_idx, cx);
            self.context_menu = None;
            self.address_edit = None;
            self.search_focused = false;
        }

        let cur_scroll_y = {
            let tab = self.panes[m.pane_idx].active();
            let st = tab.scroll_handle.0.borrow();
            (-f32::from(st.base_handle.offset().y)).max(0.0)
        };

        let x1 = (m.start_x - m.vp_left).clamp(0.0, m.vp_width);
        let x2 = (m.cur_x - m.vp_left).clamp(0.0, m.vp_width);
        let sel_left = x1.min(x2);
        let sel_right = x1.max(x2);

        let y1 = (m.start_y - m.vp_top) + m.start_scroll_y;
        let y2 = (m.cur_y - m.vp_top) + cur_scroll_y;
        let sel_top = y1.min(y2).max(0.0);
        let sel_bottom = y1.max(y2).max(0.0);

        let view_mode = self.view_mode;
        let details_thumbs = self.details_thumbs;
        let thumb_size = self.thumb_size;
        let grid_cols = self.panes[m.pane_idx].last_grid_cols.max(1);
        let entry_len = self.panes[m.pane_idx].active().display_entries.len();

        let mut hit = HashSet::new();
        if view_mode == ViewMode::Details {
            let row_h = if details_thumbs { 62.0 } else { 30.0 };
            for ix in 0..entry_len {
                let top = ix as f32 * row_h;
                let bottom = top + row_h;
                if bottom >= sel_top && top <= sel_bottom {
                    hit.insert(ix);
                }
            }
        } else {
            let (tile_w, _box_h, row_h) = crate::grid_metrics(thumb_size);
            for ix in 0..entry_len {
                let r = ix / grid_cols;
                let c = ix % grid_cols;
                let left = 12.0 + (c as f32) * (tile_w + 10.0);
                let right = left + tile_w;
                let top = (r as f32) * row_h + 6.0;
                let bottom = (r as f32) * row_h + row_h - 6.0;
                if right >= sel_left
                    && left <= sel_right
                    && bottom >= sel_top
                    && top <= sel_bottom
                {
                    hit.insert(ix);
                }
            }
        }

        let tab = self.panes[m.pane_idx].active_mut();
        if m.additive {
            tab.selected_indices = m.base_selection.clone();
            for ix in hit {
                tab.selected_indices.insert(ix);
            }
        } else {
            tab.selected_indices = hit;
        }

        if let Some(&first) = tab.selected_indices.iter().min() {
            tab.anchor_index = Some(first);
            tab.cursor_index = tab.selected_indices.iter().max().copied();
        } else {
            tab.anchor_index = None;
            tab.cursor_index = None;
        }

        self.marquee = Some(m);
        cx.notify();
    }

    pub(crate) fn finish_marquee(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.marquee.take() {
            if m.active {
                cx.notify();
            }
        }
    }

    pub(crate) fn render_marquee_overlay(&self, th: Theme) -> Option<impl IntoElement> {
        let m = self.marquee.as_ref()?;
        if !m.active {
            return None;
        }

        let vp_right = m.vp_left + m.vp_width;
        let vp_bottom = m.vp_top + m.vp_height;

        let cur_scroll_y = {
            let tab = self.panes[m.pane_idx].active();
            let st = tab.scroll_handle.0.borrow();
            (-f32::from(st.base_handle.offset().y)).max(0.0)
        };

        let adj_start_y = m.start_y + (m.start_scroll_y - cur_scroll_y);

        let left = m.start_x.min(m.cur_x).clamp(m.vp_left, vp_right);
        let right = m.start_x.max(m.cur_x).clamp(m.vp_left, vp_right);
        let top = adj_start_y.min(m.cur_y).clamp(m.vp_top, vp_bottom);
        let bottom = adj_start_y.max(m.cur_y).clamp(m.vp_top, vp_bottom);

        let w = (right - left).max(1.0);
        let h = (bottom - top).max(1.0);

        let mut fill = th.accent_bg;
        fill.a = 0.20;

        Some(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(w))
                .h(px(h))
                .rounded(px(3.0))
                .bg(fill)
                .border_1()
                .border_color(th.accent_bg),
        )
    }
}
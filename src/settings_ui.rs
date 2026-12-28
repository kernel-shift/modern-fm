use crate::config::AppConfig;
use crate::fs_win32::format_size;
use crate::theme::{format_hex, parse_hex, ColorSlot, Theme, ThemeSelection, QUICK_SWATCHES};
use crate::updater::{UpdateStatus, CURRENT_VERSION};
use crate::{FileManager, SearchScope, ViewMode};
use gpui::{div, prelude::*, px, rgb, rgba, Context, Div, KeyDownEvent, MouseButton, Window};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    Themes,
    General,
    Updates,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsInputField {
    ThemeName,
    HexColor(ColorSlot),
}

#[derive(Clone)]
pub(crate) struct SettingsModalState {
    pub active_tab: SettingsTab,
    pub editing_custom_id: Option<String>,
    pub focused_field: Option<SettingsInputField>,
    pub input_buffer: String,
    pub input_error: Option<String>,
}

fn settings_row(label: &'static str, th: Theme, control: impl IntoElement) -> Div {
    div()
        .w_full()
        .px(px(12.0))
        .py(px(7.0))
        .rounded(px(7.0))
        .bg(th.card_bg)
        .border_1()
        .border_color(th.border)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(div().text_xs().text_color(th.text).child(label))
        .child(control)
}

impl FileManager {
    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.tab_context_menu = None;
        self.prompt = None;
        self.search_focused = false;

        let editing_custom_id = match &self.theme_selection {
            ThemeSelection::Custom(id) => Some(id.clone()),
            _ => None,
        };

        self.settings_modal = Some(SettingsModalState {
            active_tab: SettingsTab::Themes,
            editing_custom_id,
            focused_field: None,
            input_buffer: String::new(),
            input_error: None,
        });
        cx.notify();
    }

    pub(crate) fn create_custom_theme(
        &mut self,
        duplicate: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let mut n = self.custom_themes.len() + 1;
        let id = loop {
            let candidate = format!("custom-{n}");
            if !self.custom_themes.iter().any(|c| c.id == candidate) {
                break candidate;
            }
            n += 1;
        };

        let name = if duplicate {
            format!("{} Copy", self.theme_selection.label(&self.custom_themes))
        } else {
            format!("Custom Theme {n}")
        };

        let base_sel = if duplicate {
            self.theme_selection.clone()
        } else {
            ThemeSelection::Auto
        };

        let ct = Theme::snapshot_for_custom(
            &base_sel,
            &self.custom_themes,
            window.appearance(),
            id.clone(),
            name.clone(),
        );
        self.custom_themes.push(ct);
        self.theme_selection = ThemeSelection::Custom(id.clone());

        if let Some(m) = &mut self.settings_modal {
            m.editing_custom_id = Some(id);
            m.focused_field = Some(SettingsInputField::ThemeName);
            m.input_buffer = name;
            m.input_error = None;
        }
        self.save_config();
        cx.notify();
    }

    pub(crate) fn delete_active_custom_theme(&mut self, cx: &mut Context<Self>) {
        let Some(target_id) = self
            .settings_modal
            .as_ref()
            .and_then(|m| m.editing_custom_id.clone())
        else {
            return;
        };

        self.custom_themes.retain(|c| c.id != target_id);
        if self.theme_selection == ThemeSelection::Custom(target_id) {
            self.theme_selection = ThemeSelection::Auto;
        }
        if let Some(m) = &mut self.settings_modal {
            m.editing_custom_id = None;
            m.focused_field = None;
            m.input_buffer.clear();
            m.input_error = None;
        }
        self.save_config();
        cx.notify();
    }

    pub(crate) fn apply_swatch_to_editing(
        &mut self,
        slot: ColorSlot,
        hex: u32,
        cx: &mut Context<Self>,
    ) {
        let Some(target_id) = self
            .settings_modal
            .as_ref()
            .and_then(|m| m.editing_custom_id.clone())
        else {
            return;
        };

        if let Some(ct) = self.custom_themes.iter_mut().find(|c| c.id == target_id) {
            slot.set(ct, hex);
        }
        if let Some(m) = &mut self.settings_modal {
            if m.focused_field == Some(SettingsInputField::HexColor(slot)) {
                m.input_buffer = format_hex(hex);
                m.input_error = None;
            }
        }
        self.save_config();
        cx.notify();
    }

    pub(crate) fn handle_settings_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        let Some(focused) = self.settings_modal.as_ref().and_then(|m| m.focused_field) else {
            if key == "escape" {
                self.save_config();
                self.settings_modal = None;
                cx.notify();
            }
            return;
        };

        match key {
            "escape" => {
                if let Some(m) = &mut self.settings_modal {
                    m.focused_field = None;
                    m.input_error = None;
                }
                cx.notify();
            }
            "enter" => {
                let (edit_id, buf) = match &self.settings_modal {
                    Some(m) => (m.editing_custom_id.clone(), m.input_buffer.clone()),
                    None => return,
                };
                let Some(edit_id) = edit_id else { return };

                match focused {
                    SettingsInputField::ThemeName => {
                        let clean = buf.trim();
                        if !clean.is_empty() {
                            if let Some(ct) =
                                self.custom_themes.iter_mut().find(|c| c.id == edit_id)
                            {
                                ct.name = clean.to_string();
                            }
                            self.save_config();
                        }
                        if let Some(m) = &mut self.settings_modal {
                            m.focused_field = None;
                            m.input_error = None;
                        }
                    }
                    SettingsInputField::HexColor(slot) => {
                        if let Some(hex) = parse_hex(&buf) {
                            if let Some(ct) =
                                self.custom_themes.iter_mut().find(|c| c.id == edit_id)
                            {
                                slot.set(ct, hex);
                            }
                            self.save_config();
                            if let Some(m) = &mut self.settings_modal {
                                m.focused_field = None;
                                m.input_error = None;
                            }
                        } else if let Some(m) = &mut self.settings_modal {
                            m.input_error = Some("Use #RRGGBB (6 hex digits)".to_string());
                        }
                    }
                }
                cx.notify();
            }
            "backspace" => {
                if let Some(m) = &mut self.settings_modal {
                    m.input_buffer.pop();
                    m.input_error = None;
                }
                cx.notify();
            }
            _ => {
                if mods.control || mods.alt || mods.platform {
                    return;
                }
                let Some(ch) = &event.keystroke.key_char else {
                    return;
                };
                let clean: String = ch.chars().filter(|c| !c.is_control()).collect();
                if clean.is_empty() {
                    return;
                }

                let mut live_hex: Option<(String, ColorSlot, u32)> = None;
                if let Some(m) = &mut self.settings_modal {
                    match focused {
                        SettingsInputField::ThemeName => {
                            if m.input_buffer.len() < 32 {
                                m.input_buffer.push_str(&clean);
                            }
                        }
                        SettingsInputField::HexColor(slot) => {
                            for c in clean.chars() {
                                if m.input_buffer.len() < 7
                                    && (c == '#' || c.is_ascii_hexdigit())
                                {
                                    m.input_buffer.push(c.to_ascii_uppercase());
                                }
                            }
                            if let (Some(id), Some(hex)) =
                                (m.editing_custom_id.clone(), parse_hex(&m.input_buffer))
                            {
                                live_hex = Some((id, slot, hex));
                            }
                        }
                    }
                    m.input_error = None;
                }

                if let Some((id, slot, hex)) = live_hex {
                    if let Some(ct) = self.custom_themes.iter_mut().find(|c| c.id == id) {
                        slot.set(ct, hex);
                    }
                    self.save_config();
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn render_settings_modal(
        &self,
        modal: &SettingsModalState,
        th: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let appearance = window.appearance();
        let active_tab = modal.active_tab;
        let current_sel = self.theme_selection.clone();
        let customs = self.custom_themes.clone();
        let editing_custom = modal
            .editing_custom_id
            .as_ref()
            .and_then(|id| customs.iter().find(|c| &c.id == id))
            .cloned();
        let focused_field = modal.focused_field;
        let input_buffer = modal.input_buffer.clone();
        let input_error = modal.input_error.clone();

        let view_mode = self.view_mode;
        let details_thumbs = self.details_thumbs;
        let thumb_size = self.thumb_size;
        let font_size = self.font_size;
        let show_hidden = self.show_hidden;
        let checkbox_mode = self.checkbox_mode;
        let row_stripes = self.row_stripes;
        let grid_lines = self.grid_lines;
        let dual_pane = self.dual_pane;
        let tab_bar_bottom = self.tab_bar_bottom;
        let search_scope = self.search_scope;
        let start_in_this_pc = self.start_in_this_pc;
        let auto_check_updates = self.auto_check_updates;
        let update_status = self.update_status.clone();
        let cfg_path = AppConfig::file_path();
        let cfg_path_str = cfg_path.to_string_lossy().to_string();
        let cfg_dir_str = cfg_path
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_string());

        let right_body = match active_tab {
            SettingsTab::Themes => {
                let can_delete = editing_custom.is_some();

                let mut list_col = div()
                    .w(px(230.0))
                    .flex_shrink_0()
                    .h_full()
                    .pr(px(12.0))
                    .border_r_1()
                    .border_color(th.border)
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(div().text_xs().text_color(th.text_muted).child("BUILT-IN PRESETS"));

                for (i, preset) in ThemeSelection::built_ins().into_iter().enumerate() {
                    let selected = current_sel == preset;
                    let swatches = Theme::preview_swatches_for(&preset, &customs, appearance);
                    let label = if preset == ThemeSelection::Auto {
                        "Auto (Windows)".to_string()
                    } else {
                        preset.label(&customs)
                    };
                    let target = preset.clone();

                    list_col = list_col.child(
                        div()
                            .id(("set-preset", i))
                            .w_full()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .border_1()
                            .border_color(if selected { th.accent_bg } else { th.border })
                            .bg(if selected { th.row_selected } else { th.card_bg })
                            .hover(move |s| {
                                s.bg(if selected {
                                    th.row_selected_hover
                                } else {
                                    th.row_hover
                                })
                            })
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.theme_selection = target.clone();
                                if let Some(m) = &mut this.settings_modal {
                                    m.editing_custom_id = None;
                                    m.focused_field = None;
                                    m.input_error = None;
                                }
                                this.save_config();
                                cx.notify();
                            }))
                            .child(div().text_xs().text_color(th.text).child(label))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(3.0))
                                    .children(swatches.into_iter().map(|hex| {
                                        div()
                                            .w(px(10.0))
                                            .h(px(10.0))
                                            .rounded(px(3.0))
                                            .bg(rgb(hex))
                                            .border_1()
                                            .border_color(th.border)
                                    })),
                            ),
                    );
                }

                list_col = list_col.child(
                    div()
                        .mt(px(8.0))
                        .text_xs()
                        .text_color(th.text_muted)
                        .child("CUSTOM THEMES"),
                );

                if customs.is_empty() {
                    list_col = list_col.child(
                        div()
                            .text_xs()
                            .text_color(th.text_muted)
                            .child("Click '+ New' to create one."),
                    );
                } else {
                    for (i, ct) in customs.iter().enumerate() {
                        let selected = current_sel == ThemeSelection::Custom(ct.id.clone());
                        let swatches = ct.preview_swatches();
                        let cid = ct.id.clone();
                        let cname = ct.name.clone();

                        list_col = list_col.child(
                            div()
                                .id(("set-custom", i))
                                .w_full()
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .border_1()
                                .border_color(if selected { th.accent_bg } else { th.border })
                                .bg(if selected { th.row_selected } else { th.card_bg })
                                .hover(move |s| {
                                    s.bg(if selected {
                                        th.row_selected_hover
                                    } else {
                                        th.row_hover
                                    })
                                })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.theme_selection = ThemeSelection::Custom(cid.clone());
                                    if let Some(m) = &mut this.settings_modal {
                                        m.editing_custom_id = Some(cid.clone());
                                        m.focused_field = None;
                                        m.input_error = None;
                                    }
                                    this.save_config();
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex_grow(1.0)
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_xs()
                                        .text_color(th.text)
                                        .child(cname),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .flex_row()
                                        .gap(px(3.0))
                                        .children(swatches.into_iter().map(|hex| {
                                            div()
                                                .w(px(10.0))
                                                .h(px(10.0))
                                                .rounded(px(3.0))
                                                .bg(rgb(hex))
                                                .border_1()
                                                .border_color(th.border)
                                        })),
                                ),
                        );
                    }
                }

                let editor_col = if let Some(ct) = editing_custom {
                    let name_focused = focused_field == Some(SettingsInputField::ThemeName);
                    let name_display = if name_focused {
                        format!("{input_buffer}|")
                    } else {
                        ct.name.clone()
                    };
                    let ct_id_base = ct.id.clone();
                    let ct_is_light = ct.is_light;
                    let target_slot = match focused_field {
                        Some(SettingsInputField::HexColor(s)) => s,
                        _ => ColorSlot::Accent,
                    };

                    let mut ed = div()
                        .flex_grow(1.0)
                        .min_w(px(0.0))
                        .h_full()
                        .pl(px(14.0))
                        .flex()
                        .flex_col()
                        .gap(px(9.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("set-theme-name")
                                        .flex_grow(1.0)
                                        .h(px(30.0))
                                        .px(px(10.0))
                                        .rounded(px(6.0))
                                        .bg(th.input_bg)
                                        .border_1()
                                        .border_color(if name_focused {
                                            th.accent_bg
                                        } else {
                                            th.border
                                        })
                                        .flex()
                                        .items_center()
                                        .cursor_text()
                                        .text_xs()
                                        .text_color(th.text)
                                        .on_click(cx.listener({
                                            let cur_name = ct.name.clone();
                                            move |this, _, _, cx| {
                                                if let Some(m) = &mut this.settings_modal {
                                                    m.focused_field =
                                                        Some(SettingsInputField::ThemeName);
                                                    m.input_buffer = cur_name.clone();
                                                    m.input_error = None;
                                                }
                                                cx.notify();
                                            }
                                        }))
                                        .child(name_display),
                                )
                                .child(
                                    div()
                                        .id("set-base-mode")
                                        .px(px(10.0))
                                        .h(px(30.0))
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .bg(th.input_bg)
                                        .border_1()
                                        .border_color(th.border)
                                        .flex()
                                        .items_center()
                                        .text_xs()
                                        .text_color(th.text)
                                        .hover(move |s| s.bg(th.row_hover))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(c) = this
                                                .custom_themes
                                                .iter_mut()
                                                .find(|c| c.id == ct_id_base)
                                            {
                                                c.is_light = !c.is_light;
                                            }
                                            this.save_config();
                                            cx.notify();
                                        }))
                                        .child(if ct_is_light {
                                            "Base: Light"
                                        } else {
                                            "Base: Dark"
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.text_muted)
                                .child("Click a color slot to type #RRGGBB or pick a swatch below:"),
                        );

                    for (idx, slot) in ColorSlot::all().into_iter().enumerate() {
                        let cur_hex = slot.get(&ct);
                        let is_focused = focused_field == Some(SettingsInputField::HexColor(slot));
                        let hex_text = if is_focused {
                            format!("{input_buffer}|")
                        } else {
                            format_hex(cur_hex)
                        };

                        ed = ed.child(
                            div()
                                .id(("set-slot", idx))
                                .w_full()
                                .h(px(29.0))
                                .px(px(10.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(if is_focused { th.row_selected } else { th.card_bg })
                                .border_1()
                                .border_color(if is_focused { th.accent_bg } else { th.border })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(m) = &mut this.settings_modal {
                                        m.focused_field = Some(SettingsInputField::HexColor(slot));
                                        m.input_buffer = format_hex(cur_hex);
                                        m.input_error = None;
                                    }
                                    cx.notify();
                                }))
                                .child(div().text_xs().text_color(th.text).child(slot.label()))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .w(px(22.0))
                                                .h(px(16.0))
                                                .rounded(px(4.0))
                                                .bg(rgb(cur_hex))
                                                .border_1()
                                                .border_color(th.border),
                                        )
                                        .child(
                                            div()
                                                .w(px(72.0))
                                                .text_xs()
                                                .text_color(th.text)
                                                .child(hex_text),
                                        ),
                                ),
                        );
                    }

                    ed = ed
                        .child(
                            div()
                                .mt(px(2.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(th.text_muted)
                                        .child(format!("Quick pick for {}:", target_slot.label())),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(th.folder_badge_fg)
                                        .child(input_error.unwrap_or_default()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .children(QUICK_SWATCHES.into_iter().enumerate().map(|(si, hex)| {
                                    div()
                                        .id(("set-swatch", si))
                                        .w(px(22.0))
                                        .h(px(22.0))
                                        .rounded(px(5.0))
                                        .cursor_pointer()
                                        .bg(rgb(hex))
                                        .border_1()
                                        .border_color(th.border)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.apply_swatch_to_editing(target_slot, hex, cx);
                                        }))
                                })),
                        );
                    ed
                } else {
                    div()
                        .flex_grow(1.0)
                        .min_w(px(0.0))
                        .h_full()
                        .pl(px(14.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .text_color(th.text)
                                .child(format!("Active Preset: {}", current_sel.label(&customs))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.text_muted)
                                .child(
                                    "Select a custom theme, or click '+ New' / 'Duplicate' to customize.",
                                ),
                        )
                };

                div()
                    .flex_grow(1.0)
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .pb(px(8.0))
                            .border_b_1()
                            .border_color(th.border)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .id("set-btn-new-theme")
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(6.0))
                                            .cursor_pointer()
                                            .bg(th.accent_bg)
                                            .text_color(th.accent_fg)
                                            .text_xs()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.create_custom_theme(false, window, cx);
                                            }))
                                            .child("+ New"),
                                    )
                                    .child(
                                        div()
                                            .id("set-btn-dup-theme")
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(6.0))
                                            .cursor_pointer()
                                            .bg(th.input_bg)
                                            .border_1()
                                            .border_color(th.border)
                                            .text_color(th.text)
                                            .text_xs()
                                            .hover(move |s| s.bg(th.row_hover))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.create_custom_theme(true, window, cx);
                                            }))
                                            .child("Duplicate"),
                                    )
                                    .child(
                                        div()
                                            .id("set-btn-del-theme")
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(6.0))
                                            .cursor_pointer()
                                            .bg(th.input_bg)
                                            .border_1()
                                            .border_color(th.border)
                                            .text_color(if can_delete {
                                                th.text
                                            } else {
                                                th.text_disabled
                                            })
                                            .text_xs()
                                            .hover(move |s| s.bg(th.row_hover))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.delete_active_custom_theme(cx);
                                            }))
                                            .child("Delete"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(th.text_muted)
                                    .child("Changes apply & save automatically"),
                            ),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .min_h(px(0.0))
                            .flex()
                            .flex_row()
                            .overflow_hidden()
                            .child(list_col)
                            .child(editor_col),
                    )
            }
            SettingsTab::General => {
                let is_plain_list = view_mode == ViewMode::Details && !details_thumbs;
                let is_det_thumbs = view_mode == ViewMode::Details && details_thumbs;
                let is_grid = view_mode == ViewMode::Grid;
                let is_tiles = view_mode == ViewMode::Tiles;

                div()
                    .flex_grow(1.0)
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(th.text)
                            .child("Display, Selection & Startup"),
                    )
                    .child(settings_row(
                        "Default View Mode",
                        th,
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id("set-gen-list")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if is_plain_list { th.accent_bg } else { th.input_bg })
                                    .text_color(if is_plain_list {
                                        th.accent_fg
                                    } else {
                                        th.text_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_view_layout(ViewMode::Details, false, cx);
                                    }))
                                    .child("Details"),
                            )
                            .child(
                                div()
                                    .id("set-gen-dthumbs")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if is_det_thumbs { th.accent_bg } else { th.input_bg })
                                    .text_color(if is_det_thumbs {
                                        th.accent_fg
                                    } else {
                                        th.text_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_view_layout(ViewMode::Details, true, cx);
                                    }))
                                    .child("Det+Thumbs"),
                            )
                            .child(
                                div()
                                    .id("set-gen-grid")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if is_grid { th.accent_bg } else { th.input_bg })
                                    .text_color(if is_grid { th.accent_fg } else { th.text_muted })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_view_layout(ViewMode::Grid, false, cx);
                                    }))
                                    .child("Grid"),
                            )
                            .child(
                                div()
                                    .id("set-gen-tiles")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if is_tiles { th.accent_bg } else { th.input_bg })
                                    .text_color(if is_tiles { th.accent_fg } else { th.text_muted })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_view_layout(ViewMode::Tiles, false, cx);
                                    }))
                                    .child("Tiles"),
                            ),
                    ))
                    .child(settings_row(
                        "Text Size",
                        th,
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(5.0))
                            .children(
                                [
                                    (11u32, "Compact (11)"),
                                    (12u32, "Default (12)"),
                                    (14u32, "Medium (14)"),
                                    (16u32, "Large (16)"),
                                ]
                                .into_iter()
                                .map(|(sz, label)| {
                                    let active = font_size == sz;
                                    div()
                                        .id(("set-gen-fs", sz as usize))
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(5.0))
                                        .cursor_pointer()
                                        .text_xs()
                                        .bg(if active { th.accent_bg } else { th.input_bg })
                                        .text_color(if active {
                                            th.accent_fg
                                        } else {
                                            th.text_muted
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.font_size = sz;
                                            this.save_config();
                                            cx.notify();
                                        }))
                                        .child(label)
                                }),
                            ),
                    ))
                    .child(settings_row(
                        "Grid Thumbnail Size",
                        th,
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(5.0))
                            .children([64u32, 128, 192, 256, 320].into_iter().map(|sz| {
                                let active = thumb_size == sz;
                                div()
                                    .id(("set-gen-sz", sz as usize))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if active { th.accent_bg } else { th.input_bg })
                                    .text_color(if active {
                                        th.accent_fg
                                    } else {
                                        th.text_muted
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.thumb_size = sz;
                                        this.reset_pending_thumbs();
                                        this.save_config();
                                        cx.notify();
                                    }))
                                    .child(format!("{sz}px"))
                            })),
                    ))
                    .child(settings_row(
                        "Details Styling",
                        th,
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("set-gen-stripes")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if row_stripes { th.accent_bg } else { th.input_bg })
                                    .text_color(if row_stripes {
                                        th.accent_fg
                                    } else {
                                        th.text_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.row_stripes = !this.row_stripes;
                                        this.save_config();
                                        cx.notify();
                                    }))
                                    .child(if row_stripes {
                                        "Row Stripes: ON"
                                    } else {
                                        "Row Stripes: OFF"
                                    }),
                            )
                            .child(
                                div()
                                    .id("set-gen-gridlines")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if grid_lines { th.accent_bg } else { th.input_bg })
                                    .text_color(if grid_lines {
                                        th.accent_fg
                                    } else {
                                        th.text_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.grid_lines = !this.grid_lines;
                                        this.save_config();
                                        cx.notify();
                                    }))
                                    .child(if grid_lines {
                                        "Grid Lines: ON"
                                    } else {
                                        "Grid Lines: OFF"
                                    }),
                            ),
                    ))
                    .child(settings_row(
                        "Selection & Hidden Files",
                        th,
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("set-gen-checkbox")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if checkbox_mode {
                                        th.accent_bg
                                    } else {
                                        th.input_bg
                                    })
                                    .text_color(if checkbox_mode {
                                        th.accent_fg
                                    } else {
                                        th.text_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.checkbox_mode = !this.checkbox_mode;
                                        this.save_config();
                                        cx.notify();
                                    }))
                                    .child(if checkbox_mode {
                                        "Check Boxes: ON"
                                    } else {
                                        "Check Boxes: OFF"
                                    }),
                            )
                            .child(
                                div()
                                    .id("set-gen-hidden")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if show_hidden { th.accent_bg } else { th.input_bg })
                                    .text_color(if show_hidden {
                                        th.accent_fg
                                    } else {
                                        th.text_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_hidden(cx);
                                    }))
                                    .child(if show_hidden {
                                        "Hidden Files: ON"
                                    } else {
                                        "Hidden Files: OFF"
                                    }),
                            ),
                    ))
                    .child(settings_row(
                        "Panes & Tab Position",
                        th,
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("set-gen-dual")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if dual_pane { th.accent_bg } else { th.input_bg })
                                    .text_color(if dual_pane {
                                        th.accent_fg
                                    } else {
                                        th.text_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_dual_pane(cx);
                                    }))
                                    .child(if dual_pane {
                                        "Dual-Pane: ON"
                                    } else {
                                        "Dual-Pane: OFF"
                                    }),
                            )
                            .child(
                                div()
                                    .id("set-gen-tabpos")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.tab_bar_bottom = !this.tab_bar_bottom;
                                        this.save_config();
                                        cx.notify();
                                    }))
                                    .child(if tab_bar_bottom {
                                        "Tabs: Bottom"
                                    } else {
                                        "Tabs: Top"
                                    }),
                            ),
                    ))
                    .child(settings_row(
                        "Default Search Scope",
                        th,
                        div()
                            .id("set-gen-scope")
                            .px(px(12.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .text_xs()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_color(th.text)
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.search_scope = match this.search_scope {
                                    SearchScope::Global => SearchScope::Folder,
                                    SearchScope::Folder => SearchScope::Global,
                                };
                                this.save_config();
                                cx.notify();
                            }))
                            .child(if search_scope == SearchScope::Global {
                                "All Drives (Everything)"
                            } else {
                                "Current Folder Only"
                            }),
                    ))
                    .child(settings_row(
                        "Startup Location",
                        th,
                        div()
                            .id("set-gen-this-pc")
                            .px(px(12.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .text_xs()
                            .bg(if start_in_this_pc {
                                th.accent_bg
                            } else {
                                th.input_bg
                            })
                            .text_color(if start_in_this_pc {
                                th.accent_fg
                            } else {
                                th.text_muted
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_in_this_pc = !this.start_in_this_pc;
                                this.save_config();
                                cx.notify();
                            }))
                            .child(if start_in_this_pc {
                                "Open This PC"
                            } else {
                                "Remember Last Folders"
                            }),
                    ))
                    .child(settings_row(
                        "Config Backup & Restore",
                        th,
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("set-gen-export")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_xs()
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_config_backup(cx);
                                    }))
                                    .child("Export to Desktop"),
                            )
                            .child(
                                div()
                                    .id("set-gen-import")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_xs()
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.import_config_backup(cx);
                                    }))
                                    .child("Restore Backup"),
                            )
                            .child(
                                div()
                                    .id("set-gen-open-cfg")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_xs()
                                    .text_color(th.text_muted)
                                    .hover(move |s| s.bg(th.row_hover).text_color(th.text))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.settings_modal = None;
                                        this.navigate(cfg_dir_str.clone(), true, cx);
                                    }))
                                    .child("Open Folder"),
                            ),
                    ))
                    .child(
                        div()
                            .mt(px(2.0))
                            .text_xs()
                            .text_color(th.text_muted)
                            .child(format!("Config file: {cfg_path_str}")),
                    )
            }
            SettingsTab::Updates => {
                let status_card = match update_status.clone() {
                    UpdateStatus::Idle => div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.text)
                                .child("Ready to check GitHub Releases"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.text_muted)
                                .child("Repository: github.com/kernel-shift/modern-fm"),
                        ),
                    UpdateStatus::Checking => div()
                        .text_xs()
                        .text_color(th.text)
                        .child("Checking GitHub Releases for updates…"),
                    UpdateStatus::UpToDate => div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.file_badge_fg)
                                .child(format!("You're up to date (v{CURRENT_VERSION}).")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.text_muted)
                                .child("No newer release was found on GitHub."),
                        ),
                    UpdateStatus::Available(rel) => {
                        let asset_opt = rel.asset.clone();
                        let ver = rel.version.clone();
                        let mut card = div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(th.text)
                                    .child(format!("Update available: v{} (current v{CURRENT_VERSION})", rel.version)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(th.text_muted)
                                    .child(if rel.notes.is_empty() {
                                        "No release notes provided.".to_string()
                                    } else {
                                        rel.notes.clone()
                                    }),
                            );

                        if let Some(asset) = asset_opt { let asset_name = asset.name.clone();
                            let sz = if asset.size > 0 {
                                format!(" ({})", format_size(asset.size))
                            } else {
                                String::new()
                            };
                            card = card.child(
                                div()
                                    .id("set-upd-download")
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(th.accent_bg)
                                    .text_color(th.accent_fg)
                                    .text_xs()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.start_update_download(asset.clone(), ver.clone(), cx);
                                    }))
                                    .child(format!("Download & Install {}{sz}", asset_name)),
                            );
                        } else {
                            let url = rel.html_url.clone();
                            card = card.child(
                                div()
                                    .id("set-upd-browser")
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(th.accent_bg)
                                    .text_color(th.accent_fg)
                                    .text_xs()
                                    .on_click(cx.listener(move |_, _, _, _| {
                                        crate::fs_win32::open_with_default_app(&url);
                                    }))
                                    .child("Open Release on GitHub"),
                            );
                        }
                        card
                    }
                    UpdateStatus::Downloading {
                        version,
                        downloaded,
                        total,
                    } => {
                        let pct = if total > 0 {
                            ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
                        } else {
                            0.0
                        };
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(div().text_xs().text_color(th.text).child(format!(
                                "Downloading v{version}… {} / {} ({:.0}%)",
                                format_size(downloaded),
                                if total > 0 {
                                    format_size(total)
                                } else {
                                    "?".to_string()
                                },
                                pct
                            )))
                            .child(
                                div()
                                    .w_full()
                                    .h(px(8.0))
                                    .rounded(px(4.0))
                                    .bg(th.bar_track)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .w(px(480.0 * (pct as f32 / 100.0)))
                                            .h_full()
                                            .bg(th.accent_bg),
                                    ),
                            )
                    }
                    UpdateStatus::ReadyToInstall {
                        version,
                        installer_path,
                        is_msi,
                    } => div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.file_badge_fg)
                                .child(format!("v{version} is downloaded and ready to install.")),
                        )
                        .child(
                            div()
                                .id("set-upd-install")
                                .px(px(12.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(th.accent_bg)
                                .text_color(th.accent_fg)
                                .text_xs()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Err(err) = crate::updater::launch_installer_and_exit(
                                        &installer_path,
                                        is_msi,
                                    ) {
                                        this.update_status = UpdateStatus::Error(err);
                                        cx.notify();
                                    }
                                }))
                                .child("Restart & Install Update"),
                        ),
                    UpdateStatus::Error(err) => div()
                        .text_xs()
                        .text_color(rgb(0xF87171))
                        .child(format!("Update error: {err}")),
                };

                div()
                    .flex_grow(1.0)
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(th.text)
                            .child("GitHub Auto-Updater"),
                    )
                    .child(settings_row(
                        "Installed Version",
                        th,
                        div()
                            .text_xs()
                            .text_color(th.text_muted)
                            .child(format!("v{CURRENT_VERSION}")),
                    ))
                    .child(settings_row(
                        "Check on Startup",
                        th,
                        div()
                            .id("set-upd-auto")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .text_xs()
                            .bg(if auto_check_updates {
                                th.accent_bg
                            } else {
                                th.input_bg
                            })
                            .text_color(if auto_check_updates {
                                th.accent_fg
                            } else {
                                th.text_muted
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.auto_check_updates = !this.auto_check_updates;
                                this.save_config();
                                cx.notify();
                            }))
                            .child(if auto_check_updates {
                                "Enabled"
                            } else {
                                "Disabled"
                            }),
                    ))
                    .child(
                        div()
                            .w_full()
                            .p(px(12.0))
                            .rounded(px(7.0))
                            .bg(th.card_bg)
                            .border_1()
                            .border_color(th.border)
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(status_card),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("set-upd-check")
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(th.accent_bg)
                                    .text_color(th.accent_fg)
                                    .text_xs()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.check_for_updates(false, cx);
                                    }))
                                    .child("Check for Updates"),
                            )
                            .child(
                                div()
                                    .id("set-upd-releases")
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_xs()
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|_, _, _, _| {
                                        crate::fs_win32::open_with_default_app(
                                            "https://github.com/kernel-shift/modern-fm/releases",
                                        );
                                    }))
                                    .child("Open Releases Page"),
                            ),
                    )
            }
        };

        let modal_card = div()
            .id("settings-modal-card")
            .w(px(790.0))
            .h(px(590.0))
            .rounded(px(10.0))
            .bg(th.bg)
            .border_1()
            .border_color(th.border)
            .shadow_lg()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(px(44.0))
                    .flex_shrink_0()
                    .px(px(16.0))
                    .bg(th.toolbar_bg)
                    .border_b_1()
                    .border_color(th.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(th.text).child("Preferences — Modern FM"))
                    .child(
                        div()
                            .id("set-close-x")
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(th.text_muted)
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_config();
                                this.settings_modal = None;
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .flex_grow(1.0)
                    .min_h(px(0.0))
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(155.0))
                            .flex_shrink_0()
                            .h_full()
                            .p(px(10.0))
                            .bg(th.sidebar_bg)
                            .border_r_1()
                            .border_color(th.border)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("set-tab-themes")
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if active_tab == SettingsTab::Themes {
                                        th.row_selected
                                    } else {
                                        th.sidebar_bg
                                    })
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(m) = &mut this.settings_modal {
                                            m.active_tab = SettingsTab::Themes;
                                            m.focused_field = None;
                                            m.input_error = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child("Colours & Themes"),
                            )
                            .child(
                                div()
                                    .id("set-tab-general")
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if active_tab == SettingsTab::General {
                                        th.row_selected
                                    } else {
                                        th.sidebar_bg
                                    })
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(m) = &mut this.settings_modal {
                                            m.active_tab = SettingsTab::General;
                                            m.focused_field = None;
                                            m.input_error = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child("General & Display"),
                            )
                            .child(
                                div()
                                    .id("set-tab-updates")
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .text_xs()
                                    .bg(if active_tab == SettingsTab::Updates {
                                        th.row_selected
                                    } else {
                                        th.sidebar_bg
                                    })
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(m) = &mut this.settings_modal {
                                            m.active_tab = SettingsTab::Updates;
                                            m.focused_field = None;
                                            m.input_error = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child("Updates"),
                            ),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .min_w(px(0.0))
                            .h_full()
                            .p(px(14.0))
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(right_body),
                    ),
            )
            .child(
                div()
                    .h(px(46.0))
                    .flex_shrink_0()
                    .px(px(16.0))
                    .bg(th.header_bg)
                    .border_t_1()
                    .border_color(th.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("set-reset-defaults")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_xs()
                            .text_color(th.text_muted)
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reset_config_defaults(cx);
                            }))
                            .child("Reset Defaults"),
                    )
                    .child(
                        div()
                            .id("set-done")
                            .px(px(16.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(th.accent_bg)
                            .text_color(th.accent_fg)
                            .text_xs()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_config();
                                this.settings_modal = None;
                                cx.notify();
                            }))
                            .child("Done"),
                    ),
            );

        div()
            .id("settings-backdrop")
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.save_config();
                    this.settings_modal = None;
                    cx.notify();
                }),
            )
            .child(modal_card)
    }
}
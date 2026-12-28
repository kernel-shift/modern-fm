use crate::theme::Theme;
use crate::FileManager;
use gpui::{div, prelude::*, px, rgba, Context, KeyDownEvent, MouseButton};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchField {
    Find,
    Replace,
    Prefix,
    Suffix,
}

impl BatchField {
    fn next(self) -> Self {
        match self {
            Self::Find => Self::Replace,
            Self::Replace => Self::Prefix,
            Self::Prefix => Self::Suffix,
            Self::Suffix => Self::Find,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaseMode {
    Keep,
    Lower,
    Upper,
}

impl CaseMode {
    fn next(self) -> Self {
        match self {
            Self::Keep => Self::Lower,
            Self::Lower => Self::Upper,
            Self::Upper => Self::Keep,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Keep => "Keep Case",
            Self::Lower => "lowercase",
            Self::Upper => "UPPERCASE",
        }
    }
}

#[derive(Clone)]
pub(crate) struct BatchRenameItem {
    pub full_path: String,
    pub parent_dir: String,
    pub orig_name: String,
    pub is_dir: bool,
}

#[derive(Clone)]
pub(crate) struct BatchRenameState {
    pub items: Vec<BatchRenameItem>,
    pub find: String,
    pub replace: String,
    pub prefix: String,
    pub suffix: String,
    pub add_numbering: bool,
    pub start_num: usize,
    pub pad_digits: usize,
    pub keep_extension: bool,
    pub case_mode: CaseMode,
    pub focused: BatchField,
}

impl BatchRenameState {
    pub fn compute_new_name(&self, item: &BatchRenameItem, idx: usize) -> String {
        let (mut base, ext) = if !item.is_dir && self.keep_extension {
            match item.orig_name.rsplit_once('.') {
                Some((stem, e)) if !stem.is_empty() => (stem.to_string(), format!(".{e}")),
                _ => (item.orig_name.clone(), String::new()),
            }
        } else {
            (item.orig_name.clone(), String::new())
        };

        if !self.find.is_empty() {
            base = base.replace(&self.find, &self.replace);
        }

        base = match self.case_mode {
            CaseMode::Keep => base,
            CaseMode::Lower => base.to_lowercase(),
            CaseMode::Upper => base.to_uppercase(),
        };

        let num_str = if self.add_numbering {
            let n = self.start_num + idx;
            let w = self.pad_digits;
            format!("_{n:0w$}")
        } else {
            String::new()
        };

        format!("{}{}{}{}{}", self.prefix, base, self.suffix, num_str, ext)
    }

    pub fn preview_pairs(&self) -> (Vec<(String, String, bool)>, bool) {
        let mut seen = HashSet::new();
        let mut has_conflict = false;
        let mut out = Vec::with_capacity(self.items.len());

        for (i, item) in self.items.iter().enumerate() {
            let new_name = self.compute_new_name(item, i);
            let bad_chars = new_name.trim().is_empty()
                || new_name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']);
            let key = format!("{}\\{}", item.parent_dir.to_lowercase(), new_name.to_lowercase());
            let dup = !seen.insert(key);
            let invalid = bad_chars || dup;
            if invalid {
                has_conflict = true;
            }
            out.push((item.orig_name.clone(), new_name, invalid));
        }

        (out, has_conflict)
    }

    fn active_buf_mut(&mut self) -> &mut String {
        match self.focused {
            BatchField::Find => &mut self.find,
            BatchField::Replace => &mut self.replace,
            BatchField::Prefix => &mut self.prefix,
            BatchField::Suffix => &mut self.suffix,
        }
    }
}

fn execute_batch_rename(plan: Vec<(PathBuf, PathBuf)>) -> Result<usize, String> {
    let mut changes: Vec<(PathBuf, PathBuf)> = plan
        .into_iter()
        .filter(|(src, dst)| src != dst)
        .collect();

    if changes.is_empty() {
        return Ok(0);
    }

    // Two-pass rename through temporary names so swapped or shifted numbers never collide
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(changes.len());
    for (i, (src, dst)) in changes.drain(..).enumerate() {
        let Some(parent) = src.parent() else {
            continue;
        };
        let tmp = parent.join(format!(".modernfm_batch_{}_{}", std::process::id(), i));
        std::fs::rename(&src, &tmp)
            .map_err(|e| format!("Failed staging {}: {e}", src.display()))?;
        staged.push((tmp, dst));
    }

    let mut renamed = 0usize;
    for (tmp, dst) in staged {
        std::fs::rename(&tmp, &dst)
            .map_err(|e| format!("Failed renaming to {}: {e}", dst.display()))?;
        renamed += 1;
    }

    Ok(renamed)
}

impl FileManager {
    pub(crate) fn open_batch_rename(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_entries();
        if selected.len() < 2 {
            return;
        }

        let items: Vec<BatchRenameItem> = selected
            .into_iter()
            .map(|(full_path, entry)| {
                let parent_dir = Path::new(&full_path)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                BatchRenameItem {
                    full_path,
                    parent_dir,
                    orig_name: entry.name,
                    is_dir: entry.is_dir,
                }
            })
            .collect();

        let pad_digits = if items.len() >= 100 { 3 } else { 2 };

        self.context_menu = None;
        self.prompt = None;
        self.address_edit = None;
        self.search_focused = false;
        self.batch_rename = Some(BatchRenameState {
            items,
            find: String::new(),
            replace: String::new(),
            prefix: String::new(),
            suffix: String::new(),
            add_numbering: false,
            start_num: 1,
            pad_digits,
            keep_extension: true,
            case_mode: CaseMode::Keep,
            focused: BatchField::Find,
        });
        cx.notify();
    }

    pub(crate) fn submit_batch_rename(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.batch_rename.clone() else {
            return;
        };
        let (pairs, has_conflict) = state.preview_pairs();
        if has_conflict {
            self.status_notice =
                Some("Fix duplicate or invalid target names before applying".to_string());
            cx.notify();
            return;
        }

        let plan: Vec<(PathBuf, PathBuf)> = state
            .items
            .iter()
            .zip(pairs.into_iter())
            .map(|(item, (_, new_name, _))| {
                let src = PathBuf::from(&item.full_path);
                let dst = Path::new(&item.parent_dir).join(&new_name);
                (src, dst)
            })
            .collect();

        self.batch_rename = None;
        self.status_notice = Some("Applying batch rename...".to_string());
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(execute_batch_rename(plan));
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(n) => {
                        fm.status_notice = Some(format!("Batch renamed {n} items"));
                        fm.refresh_current(cx);
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("Batch rename error: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn handle_batch_rename_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if mods.control && !mods.alt && key.eq_ignore_ascii_case("v") {
            if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                let clean: String = text
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect();
                if let Some(st) = &mut self.batch_rename {
                    st.active_buf_mut().push_str(&clean);
                    cx.notify();
                }
            }
            return;
        }

        match key {
            "escape" => {
                self.batch_rename = None;
                cx.notify();
            }
            "enter" => self.submit_batch_rename(cx),
            "tab" => {
                if let Some(st) = &mut self.batch_rename {
                    st.focused = st.focused.next();
                    cx.notify();
                }
            }
            "backspace" => {
                if let Some(st) = &mut self.batch_rename {
                    st.active_buf_mut().pop();
                    cx.notify();
                }
            }
            _ => {
                if mods.control || mods.alt || mods.platform {
                    return;
                }
                if let Some(ch) = &event.keystroke.key_char {
                    let clean: String = ch.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty() {
                        if let Some(st) = &mut self.batch_rename {
                            st.active_buf_mut().push_str(&clean);
                            cx.notify();
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn render_batch_rename_modal(
        &self,
        st: &BatchRenameState,
        th: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let total = st.items.len();
        let (pairs, has_conflict) = st.preview_pairs();
        let changed_count = pairs.iter().filter(|(a, b, _)| a != b).count();
        let focused = st.focused;

        let make_field = |id: &'static str,
                          label: &'static str,
                          val: &str,
                          field: BatchField,
                          placeholder: &'static str,
                          cx: &mut Context<Self>| {
            let is_foc = focused == field;
            let text = if val.is_empty() && !is_foc {
                placeholder.to_string()
            } else if is_foc {
                format!("{val}|")
            } else {
                val.to_string()
            };
            div()
                .flex_grow(1.0)
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().text_xs().text_color(th.text_muted).child(label))
                .child(
                    div()
                        .id(id)
                        .h(px(30.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .cursor_text()
                        .bg(th.input_bg)
                        .border_1()
                        .border_color(if is_foc { th.accent_bg } else { th.border })
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_xs()
                        .text_color(if val.is_empty() && !is_foc {
                            th.text_muted
                        } else {
                            th.text
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(br) = &mut this.batch_rename {
                                br.focused = field;
                            }
                            cx.notify();
                        }))
                        .child(text),
                )
        };

        let mut preview_list = div()
            .flex_grow(1.0)
            .min_h(px(0.0))
            .w_full()
            .rounded(px(7.0))
            .bg(th.card_bg)
            .border_1()
            .border_color(th.border)
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .overflow_hidden()
            .child(
                div()
                    .pb(px(4.0))
                    .border_b_1()
                    .border_color(th.border)
                    .flex()
                    .flex_row()
                    .text_xs()
                    .text_color(th.text_muted)
                    .child(div().flex_grow(1.0).child("ORIGINAL"))
                    .child(div().w(px(22.0)).child(""))
                    .child(div().flex_grow(1.0).child("NEW NAME")),
            );

        for (orig, new_name, invalid) in pairs.iter().take(9) {
            let changed = orig != new_name;
            preview_list = preview_list.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .text_xs()
                    .child(
                        div()
                            .flex_grow(1.0)
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(th.text_muted)
                            .child(orig.clone()),
                    )
                    .child(
                        div()
                            .w(px(22.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .text_color(th.text_muted)
                            .child("→"),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(if *invalid {
                                th.folder_badge_fg
                            } else if changed {
                                th.text
                            } else {
                                th.text_muted
                            })
                            .child(if *invalid {
                                format!("{new_name}  (conflict/invalid)")
                            } else {
                                new_name.clone()
                            }),
                    ),
            );
        }

        if total > 9 {
            preview_list = preview_list.child(
                div()
                    .mt(px(2.0))
                    .text_xs()
                    .text_color(th.text_muted)
                    .child(format!("… and {} more items", total - 9)),
            );
        }

        let card = div()
            .id("batch-rename-card")
            .w(px(720.0))
            .h(px(510.0))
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
            // Header
            .child(
                div()
                    .h(px(42.0))
                    .flex_shrink_0()
                    .px(px(16.0))
                    .bg(th.toolbar_bg)
                    .border_b_1()
                    .border_color(th.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .text_color(th.text)
                            .child(format!("Batch Rename — {total} items")),
                    )
                    .child(
                        div()
                            .id("br-close")
                            .w(px(24.0))
                            .h(px(24.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(th.text_muted)
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.batch_rename = None;
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            )
            // Controls + Preview Body
            .child(
                div()
                    .flex_grow(1.0)
                    .min_h(px(0.0))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.0))
                            .child(make_field(
                                "br-find",
                                "Find Text",
                                &st.find,
                                BatchField::Find,
                                "Text to replace...",
                                cx,
                            ))
                            .child(make_field(
                                "br-replace",
                                "Replace With",
                                &st.replace,
                                BatchField::Replace,
                                "Replacement...",
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.0))
                            .child(make_field(
                                "br-prefix",
                                "Add Prefix",
                                &st.prefix,
                                BatchField::Prefix,
                                "e.g. Vacation_",
                                cx,
                            ))
                            .child(make_field(
                                "br-suffix",
                                "Add Suffix",
                                &st.suffix,
                                BatchField::Suffix,
                                "e.g. _final",
                                cx,
                            )),
                    )
                    // Toggle options row
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .text_xs()
                            .child(
                                div()
                                    .id("br-num-toggle")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(if st.add_numbering {
                                        th.accent_bg
                                    } else {
                                        th.input_bg
                                    })
                                    .border_1()
                                    .border_color(th.border)
                                    .text_color(if st.add_numbering {
                                        th.accent_fg
                                    } else {
                                        th.text
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(br) = &mut this.batch_rename {
                                            br.add_numbering = !br.add_numbering;
                                        }
                                        cx.notify();
                                    }))
                                    .child(if st.add_numbering {
                                        format!("Numbering: ON (#{}..)", st.start_num)
                                    } else {
                                        "Numbering: OFF".to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .id("br-start-dec")
                                    .px(px(7.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(br) = &mut this.batch_rename {
                                            br.start_num = br.start_num.saturating_sub(1);
                                        }
                                        cx.notify();
                                    }))
                                    .child("−"),
                            )
                            .child(
                                div()
                                    .id("br-start-inc")
                                    .px(px(7.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(br) = &mut this.batch_rename {
                                            br.start_num += 1;
                                        }
                                        cx.notify();
                                    }))
                                    .child("+"),
                            )
                            .child(
                                div()
                                    .id("br-case-toggle")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(br) = &mut this.batch_rename {
                                            br.case_mode = br.case_mode.next();
                                        }
                                        cx.notify();
                                    }))
                                    .child(st.case_mode.label()),
                            )
                            .child(
                                div()
                                    .id("br-ext-toggle")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(if st.keep_extension {
                                        th.accent_bg
                                    } else {
                                        th.input_bg
                                    })
                                    .border_1()
                                    .border_color(th.border)
                                    .text_color(if st.keep_extension {
                                        th.accent_fg
                                    } else {
                                        th.text
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(br) = &mut this.batch_rename {
                                            br.keep_extension = !br.keep_extension;
                                        }
                                        cx.notify();
                                    }))
                                    .child(if st.keep_extension {
                                        "Keep Ext: ON"
                                    } else {
                                        "Keep Ext: OFF"
                                    }),
                            ),
                    )
                    .child(preview_list),
            )
            // Footer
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
                            .text_xs()
                            .text_color(if has_conflict {
                                th.folder_badge_fg
                            } else {
                                th.text_muted
                            })
                            .child(if has_conflict {
                                "Conflict or invalid filename detected".to_string()
                            } else {
                                format!("{changed_count} of {total} items will be renamed (Tab switches fields)")
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("br-cancel")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_xs()
                                    .text_color(th.text)
                                    .hover(move |s| s.bg(th.row_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.batch_rename = None;
                                        cx.notify();
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("br-apply")
                                    .px(px(14.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(if !has_conflict && changed_count > 0 {
                                        th.accent_bg
                                    } else {
                                        th.input_bg
                                    })
                                    .text_xs()
                                    .text_color(if !has_conflict && changed_count > 0 {
                                        th.accent_fg
                                    } else {
                                        th.text_disabled
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit_batch_rename(cx);
                                    }))
                                    .child("Rename All (Enter)"),
                            ),
                    ),
            );

        div()
            .id("batch-rename-backdrop")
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
                    this.batch_rename = None;
                    cx.notify();
                }),
            )
            .child(card)
    }
}
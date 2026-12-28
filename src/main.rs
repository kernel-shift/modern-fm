#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod archive_ops;
mod batch_rename_ui;
mod clipboard_win32;
mod config;
mod dnd_win32;
mod everything_win32;
mod fs_win32;
mod icons;
mod image_viewer_ui;
mod marquee_ui;
mod ops_win32;
mod preview_ui;
mod recycle_bin_ui;
mod settings_ui;
mod shell_menu_win32;
mod sidebar_ui;
mod tab_menu_ui;
mod theme;
mod this_pc_ui;
mod thumb_win32;
mod updater;
mod watch_win32;

use batch_rename_ui::BatchRenameState;
use config::{AppConfig, FavoriteItem};
use fs_win32::{
    entry_display_name, format_size, known_folders, list_drives, open_with_default_app,
    read_dir_fast, DriveInfo, FileEntry,
};
use gpui::{
    div, img, prelude::*, px, rgb, size, uniform_list, AnyElement, App, Bounds, ClickEvent,
    ClipboardItem, Context, FocusHandle, Image, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, NavigationDirection, ObjectFit, ScrollStrategy, SharedString, Task,
    TitlebarOptions, UniformListScrollHandle, Window, WindowBounds, WindowOptions,
};
use gpui_platform::application;
use image_viewer_ui::ImageViewerState;
use marquee_ui::MarqueeState;
use preview_ui::{HoverTarget, HoverTipState, PreviewData};
use recycle_bin_ui::{is_recycle_bin, RecycleBinItem, RECYCLE_BIN_PATH};
use settings_ui::SettingsModalState;
use sidebar_ui::TreeRow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tab_menu_ui::{ClosedTabInfo, TabContextMenuState};
use theme::{CustomTheme, Theme, ThemeSelection};
use this_pc_ui::{is_this_pc, THIS_PC_PATH};
use thumb_win32::{ThumbKey, ThumbPool};
use watch_win32::DirWatcher;

const MAX_CACHED_THUMBS: usize = 1200;
const SIDEBAR_DIVIDER_W: f32 = 5.0;
const SPLIT_DIVIDER_SIZE: f32 = 6.0;
const PREVIEW_DIVIDER_W: f32 = 5.0;

pub(crate) fn grid_metrics(thumb_size: u32) -> (f32, f32, f32) {
    let ts = thumb_size.clamp(48, 320) as f32;
    let tile_w = (ts + 20.0).max(96.0);
    let box_h = (ts * 0.78).max(46.0);
    let row_h = box_h + 74.0;
    (tile_w, box_h, row_h)
}

pub(crate) fn grid_row_layout(thumb_size: u32, pane_width: f32) -> (usize, f32, f32, f32) {
    let (base_tile_w, box_h, row_h) = grid_metrics(thumb_size);
    let usable_w = (pane_width - 28.0).max(140.0);
    let cols = (((usable_w + 10.0) / (base_tile_w + 10.0)).floor() as usize).max(1);
    let tile_w = ((usable_w - 10.0 * (cols.saturating_sub(1)) as f32) / cols as f32)
        .floor()
        .max(base_tile_w);
    (cols, tile_w, box_h, row_h)
}

pub(crate) fn tiles_row_layout(pane_width: f32) -> (usize, f32, f32) {
    let base_tile_w = 276.0f32;
    let usable_w = (pane_width - 28.0).max(200.0);
    let cols = (((usable_w + 10.0) / (base_tile_w + 10.0)).floor() as usize).max(1);
    let tile_w = ((usable_w - 10.0 * (cols.saturating_sub(1)) as f32) / cols as f32)
        .floor()
        .max(220.0);
    (cols, tile_w, 74.0)
}

fn thumb_bucket(size: u32) -> u32 {
    if size <= 64 {
        64
    } else if size <= 128 {
        128
    } else if size <= 192 {
        192
    } else if size <= 256 {
        256
    } else {
        320
    }
}

fn blend_rgba(base: gpui::Rgba, tint: gpui::Rgba, alpha: f32) -> gpui::Rgba {
    let inv = 1.0 - alpha;
    gpui::Rgba {
        r: base.r * inv + tint.r * alpha,
        g: base.g * inv + tint.g * alpha,
        b: base.b * inv + tint.b * alpha,
        a: 1.0,
    }
}

fn small_shell_icon(
    icon: Option<Arc<Image>>,
    size: f32,
    fallback_glyph: &'static str,
    fallback_color: gpui::Rgba,
) -> AnyElement {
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortField {
    Name,
    Type,
    Modified,
    Size,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewMode {
    Details,
    Grid,
    Tiles,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchScope {
    Global,
    Folder,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipboardOp {
    Copy,
    Cut,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum DragDivider {
    Sidebar,
    Split,
    Preview,
    ThumbSlider { track_left: f32, track_w: f32 },
}

#[derive(Clone)]
struct PendingItemDrag {
    pane_idx: usize,
    item_idx: usize,
    start_x: f32,
    start_y: f32,
}

#[derive(Clone)]
struct FileClipboard {
    paths: Vec<String>,
    names: Vec<String>,
    op: ClipboardOp,
}

impl FileClipboard {
    fn summary(&self) -> String {
        let verb = if self.op == ClipboardOp::Copy {
            "Copy"
        } else {
            "Cut"
        };
        if self.names.len() == 1 {
            format!("{verb}: {}", self.names[0])
        } else {
            format!("{verb}: {} items", self.names.len())
        }
    }
}

#[derive(Clone)]
pub(crate) struct AddressEditState {
    pub pane_idx: usize,
    pub value: String,
    pub select_all: bool,
    pub suggestions: Vec<String>,
    pub selected_suggestion: Option<usize>,
}

#[derive(Clone)]
pub(crate) enum PromptKind {
    Rename { target_path: String },
    NewFolder { parent_dir: String },
    RenameTab { pane_idx: usize, tab_idx: usize },
}

#[derive(Clone)]
pub(crate) struct InlinePrompt {
    pub kind: PromptKind,
    pub value: String,
}

#[derive(Clone)]
pub(crate) struct ContextMenuState {
    pub pane_idx: usize,
    pub x: f32,
    pub y: f32,
    pub target_idx: Option<usize>,
    pub target_path_override: Option<String>,
    pub target_is_dir_override: bool,
}

enum ThumbSlot {
    Ready(Arc<Image>),
    Missing,
}

pub(crate) struct TabState {
    pub(crate) id: usize,
    pub(crate) current_path: String,
    pub(crate) custom_title: Option<String>,
    pub(crate) tab_color: Option<u32>,
    pub(crate) locked: bool,
    entries: Vec<FileEntry>,
    pub(crate) display_entries: Vec<FileEntry>,
    folder_count: usize,
    file_count: usize,
    hidden_count: usize,
    total_file_bytes: u64,
    back_stack: Vec<String>,
    forward_stack: Vec<String>,
    pub(crate) selected_indices: HashSet<usize>,
    pub(crate) anchor_index: Option<usize>,
    pub(crate) cursor_index: Option<usize>,
    sort_field: SortField,
    sort_asc: bool,
    loading: bool,
    load_task: Option<Task<()>>,
    pub(crate) scroll_handle: UniformListScrollHandle,
}

impl TabState {
    fn new(id: usize) -> Self {
        Self {
            id,
            current_path: String::new(),
            custom_title: None,
            tab_color: None,
            locked: false,
            entries: Vec::new(),
            display_entries: Vec::new(),
            folder_count: 0,
            file_count: 0,
            hidden_count: 0,
            total_file_bytes: 0,
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            selected_indices: HashSet::new(),
            anchor_index: None,
            cursor_index: None,
            sort_field: SortField::Name,
            sort_asc: true,
            loading: false,
            load_task: None,
            scroll_handle: UniformListScrollHandle::new(),
        }
    }

    fn clear_selection(&mut self) {
        self.selected_indices.clear();
        self.anchor_index = None;
        self.cursor_index = None;
    }

    fn select_single(&mut self, idx: usize) {
        self.selected_indices.clear();
        self.selected_indices.insert(idx);
        self.anchor_index = Some(idx);
        self.cursor_index = Some(idx);
    }

    fn toggle_select(&mut self, idx: usize) {
        if !self.selected_indices.remove(&idx) {
            self.selected_indices.insert(idx);
        }
        self.anchor_index = Some(idx);
        self.cursor_index = Some(idx);
    }

    fn select_range(&mut self, to: usize) {
        let anchor = self.anchor_index.unwrap_or(to);
        self.selected_indices.clear();
        let (lo, hi) = if anchor <= to {
            (anchor, to)
        } else {
            (to, anchor)
        };
        for i in lo..=hi {
            if i < self.display_entries.len() {
                self.selected_indices.insert(i);
            }
        }
        self.anchor_index = Some(anchor);
        self.cursor_index = Some(to);
    }

    fn select_all(&mut self) {
        self.selected_indices.clear();
        let len = self.display_entries.len();
        for i in 0..len {
            self.selected_indices.insert(i);
        }
        if len > 0 {
            self.anchor_index = Some(0);
            self.cursor_index = Some(len - 1);
        }
    }

    fn is_selected(&self, idx: usize) -> bool {
        self.selected_indices.contains(&idx)
    }

    fn selected_count(&self) -> usize {
        self.selected_indices.len()
    }

    fn ordered_selected_indices(&self) -> Vec<usize> {
        let mut idxs: Vec<usize> = self
            .selected_indices
            .iter()
            .copied()
            .filter(|&i| i < self.display_entries.len())
            .collect();
        idxs.sort_unstable();
        idxs
    }

    pub(crate) fn title(&self) -> String {
        if let Some(ref custom) = self.custom_title {
            if !custom.trim().is_empty() {
                return custom.clone();
            }
        }
        if is_this_pc(&self.current_path) {
            return THIS_PC_PATH.to_string();
        }
        if is_recycle_bin(&self.current_path) {
            return RECYCLE_BIN_PATH.to_string();
        }
        let trimmed = self.current_path.trim_end_matches('\\');
        if trimmed.len() <= 2 {
            self.current_path.clone()
        } else {
            trimmed
                .rsplit('\\')
                .next()
                .unwrap_or(&self.current_path)
                .to_string()
        }
    }

    fn total_known_bytes(&self) -> u64 {
        self.entries
            .iter()
            .filter(|e| e.size_known)
            .map(|e| e.size)
            .fold(0u64, u64::saturating_add)
    }

    fn sort_vec(list: &mut [FileEntry], field: SortField, asc: bool) {
        list.sort_unstable_by(|a, b| {
            let dir_ord = b.is_dir.cmp(&a.is_dir);
            if dir_ord != std::cmp::Ordering::Equal {
                return dir_ord;
            }

            let ord = match field {
                SortField::Name => {
                    let an = a.display_label.as_deref().unwrap_or(&a.name);
                    let bn = b.display_label.as_deref().unwrap_or(&b.name);
                    an.to_lowercase().cmp(&bn.to_lowercase())
                }
                SortField::Type => a
                    .ext
                    .cmp(&b.ext)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
                SortField::Modified => a
                    .modified_ticks
                    .cmp(&b.modified_ticks)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
                SortField::Size => a
                    .size
                    .cmp(&b.size)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            };

            if asc { ord } else { ord.reverse() }
        });
    }

    fn sort_entries(&mut self) {
        Self::sort_vec(&mut self.entries, self.sort_field, self.sort_asc);
        Self::sort_vec(&mut self.display_entries, self.sort_field, self.sort_asc);
    }

    fn sort_label(&self, field: SortField, label: &str) -> String {
        if self.sort_field == field {
            if self.sort_asc {
                format!("{label} ▲")
            } else {
                format!("{label} ▼")
            }
        } else {
            label.to_string()
        }
    }
}

pub(crate) struct PaneState {
    pub(crate) tabs: Vec<TabState>,
    pub(crate) active_tab: usize,
    pub(crate) last_grid_cols: usize,
    watcher: Option<DirWatcher>,
    _watch_task: Option<Task<()>>,
    size_gen: Arc<AtomicU64>,
    _size_task: Option<Task<()>>,
}

impl PaneState {
    fn new(first_tab_id: usize) -> Self {
        Self {
            tabs: vec![TabState::new(first_tab_id)],
            active_tab: 0,
            last_grid_cols: 4,
            watcher: None,
            _watch_task: None,
            size_gen: Arc::new(AtomicU64::new(1)),
            _size_task: None,
        }
    }

    pub(crate) fn active(&self) -> &TabState {
        &self.tabs[self.active_tab]
    }

    pub(crate) fn active_mut(&mut self) -> &mut TabState {
        &mut self.tabs[self.active_tab]
    }
}

pub(crate) struct FileManager {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) panes: [PaneState; 2],
    active_pane: usize,
    pub(crate) dual_pane: bool,
    pub(crate) split_horizontal: bool,
    pub(crate) split_ratio: f32,
    pub(crate) sidebar_width: f32,
    pub(crate) preview_width: f32,
    pub(crate) active_drag: Option<DragDivider>,
    pending_item_drag: Option<PendingItemDrag>,
    dnd_active: bool,
    pub(crate) marquee: Option<MarqueeState>,
    pub(crate) tab_bar_bottom: bool,
    pub(crate) tab_context_menu: Option<TabContextMenuState>,
    pub(crate) closed_tabs: Vec<ClosedTabInfo>,
    next_tab_id: usize,
    pub(crate) drives: Vec<DriveInfo>,
    pub(crate) quick_links: Vec<(String, String)>,
    pub(crate) this_pc_selected: Option<String>,
    pub(crate) recycle_items: Vec<RecycleBinItem>,
    pub(crate) recycle_shell_count: Option<i64>,
    pub(crate) recycle_selected: HashSet<usize>,
    pub(crate) recycle_anchor: Option<usize>,
    pub(crate) recycle_loading: bool,
    pub(crate) _recycle_task: Option<Task<()>>,
    pub(crate) recycle_scroll_handle: UniformListScrollHandle,
    pub(crate) favorites: Vec<FavoriteItem>,
    pub(crate) show_favorites_bar: bool,
    pub(crate) show_quick_access: bool,
    pub(crate) show_drives_panel: bool,
    pub(crate) show_preview_pane: bool,
    pub(crate) preview_target_path: Option<String>,
    pub(crate) preview_data: Option<PreviewData>,
    pub(crate) preview_loading: bool,
    pub(crate) _preview_task: Option<Task<()>>,
    pub(crate) hover_pending_id: Option<String>,
    pub(crate) hover_tip: Option<HoverTipState>,
    pub(crate) _hover_task: Option<Task<()>>,
    pub(crate) last_mouse_pos: (f32, f32),
    pub(crate) tree_expanded: HashSet<String>,
    pub(crate) tree_children: HashMap<String, Vec<(String, String)>>,
    pub(crate) tree_loading: HashSet<String>,
    pub(crate) tree_rows: Vec<TreeRow>,
    pub(crate) tree_scroll_handle: UniformListScrollHandle,
    pub(crate) show_hidden: bool,
    pub(crate) show_system_files: bool,
    pub(crate) checkbox_mode: bool,
    pub(crate) row_stripes: bool,
    pub(crate) grid_lines: bool,
    pub(crate) view_mode: ViewMode,
    pub(crate) details_thumbs: bool,
    pub(crate) thumb_size: u32,
    pub(crate) font_size: u32,
    pub(crate) theme_selection: ThemeSelection,
    pub(crate) custom_themes: Vec<CustomTheme>,
    pub(crate) start_in_this_pc: bool,
    pub(crate) remember_last_folders: bool,
    pub(crate) auto_check_updates: bool,
    pub(crate) update_status: updater::UpdateStatus,
    pub(crate) update_dismissed: bool,
    _update_task: Option<Task<()>>,
    clipboard: Option<FileClipboard>,
    pub(crate) address_edit: Option<AddressEditState>,
    pub(crate) prompt: Option<InlinePrompt>,
    pending_perm_delete: Option<(Vec<String>, String)>,
    type_ahead_buf: String,
    type_ahead_until: Option<Instant>,
    _type_ahead_task: Option<Task<()>>,
    pub(crate) batch_rename: Option<BatchRenameState>,
    pub(crate) context_menu: Option<ContextMenuState>,
    pub(crate) settings_modal: Option<SettingsModalState>,
    pub(crate) image_viewer: Option<ImageViewerState>,
    pub(crate) status_notice: Option<String>,
    search_query: String,
    pub(crate) search_focused: bool,
    pub(crate) search_scope: SearchScope,
    search_loading: bool,
    everything_online: bool,
    search_task: Option<Task<()>>,
    pub(crate) folder_size_cache: HashMap<String, u64>,
    thumb_pool: ThumbPool,
    thumb_cache: HashMap<ThumbKey, ThumbSlot>,
    thumb_order: VecDeque<ThumbKey>,
    thumb_inflight: HashSet<ThumbKey>,
    _thumb_listener: Task<()>,
    _drives_task: Option<Task<()>>,
}

impl FileManager {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cfg = AppConfig::load();
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let quick_links = known_folders();

        let (thumb_pool, thumb_rx) = ThumbPool::start(5);

        let thumb_listener = cx.spawn(async move |this, cx| {
            while let Ok(first) = thumb_rx.recv_async().await {
                let mut batch = vec![first];
                while let Ok(more) = thumb_rx.try_recv() {
                    batch.push(more);
                    if batch.len() >= 16 {
                        break;
                    }
                }

                let keep_going = this
                    .update(cx, |fm, cx| {
                        for res in batch {
                            fm.thumb_inflight.remove(&res.key);
                            let slot = match res.image {
                                Some(img) => ThumbSlot::Ready(img),
                                None => ThumbSlot::Missing,
                            };
                            if !fm.thumb_cache.contains_key(&res.key) {
                                fm.thumb_order.push_back(res.key.clone());
                            }
                            fm.thumb_cache.insert(res.key, slot);

                            while fm.thumb_cache.len() > MAX_CACHED_THUMBS {
                                if let Some(oldest) = fm.thumb_order.pop_front() {
                                    fm.thumb_cache.remove(&oldest);
                                } else {
                                    break;
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();

                if !keep_going {
                    break;
                }
            }
        });

        let (view_mode, details_thumbs) = match cfg.view_mode.to_ascii_lowercase().as_str() {
            "grid" => (ViewMode::Grid, false),
            "tiles" => (ViewMode::Tiles, false),
            "details_thumbs" => (ViewMode::Details, true),
            _ => (ViewMode::Details, false),
        };
        let thumb_size = cfg.thumb_size.clamp(48, 320);
        let font_size = cfg.font_size.clamp(10, 20);
        let search_scope = if cfg.search_scope.eq_ignore_ascii_case("folder") {
            SearchScope::Folder
        } else {
            SearchScope::Global
        };

        let cli_path = std::env::args().nth(1).and_then(|arg| {
            if is_this_pc(&arg) {
                return Some(THIS_PC_PATH.to_string());
            }
            if is_recycle_bin(&arg) {
                return Some(RECYCLE_BIN_PATH.to_string());
            }
            let expanded = expand_env_vars(&arg);
            let p = Path::new(&expanded);
            if p.is_dir() {
                Some(expanded)
            } else if p.is_file() {
                p.parent().map(|d| d.to_string_lossy().to_string())
            } else {
                None
            }
        });

        let left_start = if let Some(p) = cli_path {
            p
        } else if cfg.start_in_this_pc {
            THIS_PC_PATH.to_string()
        } else if cfg.remember_last_folders
            && (is_this_pc(&cfg.last_left_path)
                || is_recycle_bin(&cfg.last_left_path)
                || Path::new(&cfg.last_left_path).exists())
        {
            cfg.last_left_path.clone()
        } else {
            THIS_PC_PATH.to_string()
        };

        let right_start = if cfg.start_in_this_pc {
            THIS_PC_PATH.to_string()
        } else if cfg.remember_last_folders
            && (is_this_pc(&cfg.last_right_path)
                || is_recycle_bin(&cfg.last_right_path)
                || Path::new(&cfg.last_right_path).exists())
        {
            cfg.last_right_path.clone()
        } else {
            left_start.clone()
        };

        let mut fm = Self {
            focus_handle,
            panes: [PaneState::new(1), PaneState::new(2)],
            active_pane: 0,
            dual_pane: cfg.dual_pane,
            split_horizontal: cfg.split_horizontal,
            split_ratio: cfg.split_ratio.clamp(0.18, 0.82),
            sidebar_width: cfg.sidebar_width.clamp(160.0, 420.0),
            preview_width: cfg.preview_width.clamp(220.0, 520.0),
            active_drag: None,
            pending_item_drag: None,
            dnd_active: false,
            marquee: None,
            tab_bar_bottom: cfg.tab_bar_bottom,
            tab_context_menu: None,
            closed_tabs: Vec::new(),
            next_tab_id: 3,
            drives: Vec::new(),
            quick_links,
            this_pc_selected: None,
            recycle_items: Vec::new(),
            recycle_shell_count: None,
            recycle_selected: HashSet::new(),
            recycle_anchor: None,
            recycle_loading: false,
            _recycle_task: None,
            recycle_scroll_handle: UniformListScrollHandle::new(),
            favorites: cfg.favorites,
            show_favorites_bar: cfg.show_favorites_bar,
            show_quick_access: true,
            show_drives_panel: true,
            show_preview_pane: cfg.show_preview_pane,
            preview_target_path: None,
            preview_data: None,
            preview_loading: false,
            _preview_task: None,
            hover_pending_id: None,
            hover_tip: None,
            _hover_task: None,
            last_mouse_pos: (0.0, 0.0),
            tree_expanded: HashSet::new(),
            tree_children: HashMap::new(),
            tree_loading: HashSet::new(),
            tree_rows: Vec::new(),
            tree_scroll_handle: UniformListScrollHandle::new(),
            show_hidden: cfg.show_hidden,
            show_system_files: cfg.show_system_files,
            checkbox_mode: cfg.checkbox_mode,
            row_stripes: cfg.row_stripes,
            grid_lines: cfg.grid_lines,
            view_mode,
            details_thumbs,
            thumb_size,
            font_size,
            theme_selection: cfg.theme,
            custom_themes: cfg.custom_themes,
            start_in_this_pc: cfg.start_in_this_pc,
            remember_last_folders: cfg.remember_last_folders,
            auto_check_updates: cfg.auto_check_updates,
            update_status: updater::UpdateStatus::Idle,
            update_dismissed: false,
            _update_task: None,
            clipboard: None,
            address_edit: None,
            prompt: None,
            pending_perm_delete: None,
            type_ahead_buf: String::new(),
            type_ahead_until: None,
            _type_ahead_task: None,
            batch_rename: None,
            context_menu: None,
            settings_modal: None,
            image_viewer: None,
            status_notice: None,
            search_query: String::new(),
            search_focused: false,
            search_scope,
            search_loading: false,
            everything_online: everything_win32::is_everything_running(),
            search_task: None,
            folder_size_cache: HashMap::with_capacity(512),
            thumb_pool,
            thumb_cache: HashMap::with_capacity(MAX_CACHED_THUMBS),
            thumb_order: VecDeque::with_capacity(MAX_CACHED_THUMBS),
            thumb_inflight: HashSet::new(),
            _thumb_listener: thumb_listener,
            _drives_task: None,
        };
        fm.refresh_drives(cx);
        fm.navigate_pane_tab(0, 0, left_start, false, cx);
        if fm.dual_pane {
            fm.navigate_pane_tab(1, 0, right_start, false, cx);
        }
        if fm.auto_check_updates {
            fm.check_for_updates(true, cx);
        }
        fm
    }

    pub(crate) fn check_for_updates(&mut self, silent: bool, cx: &mut Context<Self>) {
        self.update_status = updater::UpdateStatus::Checking;
        self.update_dismissed = false;
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(updater::check_latest_release());
        });

        self._update_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| {
                    fm.update_status = match res {
                        Ok(Some(info)) => updater::UpdateStatus::Available(info),
                        Ok(None) => updater::UpdateStatus::UpToDate,
                        Err(err) => {
                            if silent {
                                updater::UpdateStatus::Idle
                            } else {
                                updater::UpdateStatus::Error(err)
                            }
                        }
                    };
                    cx.notify();
                });
            }
        }));
    }

    pub(crate) fn start_update_download(
        &mut self,
        asset: updater::ReleaseAssetInfo,
        version: String,
        cx: &mut Context<Self>,
    ) {
        let is_msi = asset.name.to_ascii_lowercase().ends_with(".msi");
        self.update_dismissed = false;
        self.update_status = updater::UpdateStatus::Downloading {
            version: version.clone(),
            downloaded: 0,
            total: asset.size,
        };
        cx.notify();

        let (tx, rx) = flume::unbounded::<Result<(u64, u64), String>>();
        let (done_tx, done_rx) = flume::bounded::<Result<std::path::PathBuf, String>>(1);
        let ver_bg = version.clone();

        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let res = updater::download_update_asset(&asset, |dl, tot| {
                let _ = tx_p.send(Ok((dl, tot)));
            });
            let _ = done_tx.send(res);
        });

        self._update_task = Some(cx.spawn(async move |this, cx| {
            loop {
                if let Ok(path_res) = done_rx.try_recv() {
                    let _ = this.update(cx, |fm, cx| {
                        fm.update_status = match path_res {
                            Ok(installer_path) => updater::UpdateStatus::ReadyToInstall {
                                version: ver_bg.clone(),
                                installer_path,
                                is_msi,
                            },
                            Err(err) => updater::UpdateStatus::Error(err),
                        };
                        cx.notify();
                    });
                    break;
                }

                while let Ok(Ok((dl, tot))) = rx.try_recv() {
                    let _ = this.update(cx, |fm, cx| {
                        fm.update_status = updater::UpdateStatus::Downloading {
                            version: ver_bg.clone(),
                            downloaded: dl,
                            total: tot,
                        };
                        cx.notify();
                    });
                }

                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
            }
        }));
    }

    fn build_config(&self) -> AppConfig {
        let left_path = {
            let p = &self.panes[0].active().current_path;
            if p.is_empty() {
                THIS_PC_PATH.to_string()
            } else {
                p.clone()
            }
        };
        let right_path = {
            let p = &self.panes[1].active().current_path;
            if p.is_empty() {
                left_path.clone()
            } else {
                p.clone()
            }
        };

        AppConfig {
            theme: self.theme_selection.clone(),
            custom_themes: self.custom_themes.clone(),
            view_mode: match (self.view_mode, self.details_thumbs) {
                (ViewMode::Details, false) => "details".to_string(),
                (ViewMode::Details, true) => "details_thumbs".to_string(),
                (ViewMode::Grid, _) => "grid".to_string(),
                (ViewMode::Tiles, _) => "tiles".to_string(),
            },
            thumb_size: self.thumb_size,
            font_size: self.font_size,
            show_hidden: self.show_hidden,
            show_system_files: self.show_system_files,
            checkbox_mode: self.checkbox_mode,
            row_stripes: self.row_stripes,
            grid_lines: self.grid_lines,
            dual_pane: self.dual_pane,
            split_horizontal: self.split_horizontal,
            split_ratio: self.split_ratio,
            sidebar_width: self.sidebar_width,
            preview_width: self.preview_width,
            tab_bar_bottom: self.tab_bar_bottom,
            search_scope: match self.search_scope {
                SearchScope::Global => "global".to_string(),
                SearchScope::Folder => "folder".to_string(),
            },
            start_in_this_pc: self.start_in_this_pc,
            remember_last_folders: self.remember_last_folders,
            last_left_path: left_path,
            last_right_path: right_path,
            favorites: self.favorites.clone(),
            show_favorites_bar: self.show_favorites_bar,
            show_preview_pane: self.show_preview_pane,
            auto_check_updates: self.auto_check_updates,
        }
    }

    pub(crate) fn save_config(&self) {
        self.build_config().save();
    }

    pub(crate) fn export_config_backup(&mut self, cx: &mut Context<Self>) {
        match self.build_config().export_backup() {
            Ok(path) => {
                self.status_notice = Some(format!("Backup saved: {path}"));
            }
            Err(err) => {
                self.status_notice = Some(format!("Export failed: {err}"));
            }
        }
        cx.notify();
    }

    pub(crate) fn import_config_backup(&mut self, cx: &mut Context<Self>) {
        match AppConfig::import_backup() {
            Ok(cfg) => {
                let (vm, dt) = match cfg.view_mode.to_ascii_lowercase().as_str() {
                    "grid" => (ViewMode::Grid, false),
                    "tiles" => (ViewMode::Tiles, false),
                    "details_thumbs" => (ViewMode::Details, true),
                    _ => (ViewMode::Details, false),
                };
                self.theme_selection = cfg.theme;
                self.custom_themes = cfg.custom_themes;
                self.view_mode = vm;
                self.details_thumbs = dt;
                self.thumb_size = cfg.thumb_size.clamp(48, 320);
                self.font_size = cfg.font_size.clamp(10, 20);
                self.show_hidden = cfg.show_hidden;
                self.show_system_files = cfg.show_system_files;
                self.checkbox_mode = cfg.checkbox_mode;
                self.row_stripes = cfg.row_stripes;
                self.grid_lines = cfg.grid_lines;
                self.dual_pane = cfg.dual_pane;
                self.split_horizontal = cfg.split_horizontal;
                self.split_ratio = cfg.split_ratio.clamp(0.18, 0.82);
                self.sidebar_width = cfg.sidebar_width.clamp(160.0, 420.0);
                self.preview_width = cfg.preview_width.clamp(220.0, 520.0);
                self.tab_bar_bottom = cfg.tab_bar_bottom;
                self.search_scope = if cfg.search_scope.eq_ignore_ascii_case("folder") {
                    SearchScope::Folder
                } else {
                    SearchScope::Global
                };
                self.start_in_this_pc = cfg.start_in_this_pc;
                self.remember_last_folders = cfg.remember_last_folders;
                self.favorites = cfg.favorites;
                self.show_favorites_bar = cfg.show_favorites_bar;
                self.show_preview_pane = cfg.show_preview_pane;
                self.auto_check_updates = cfg.auto_check_updates;
                self.reset_pending_thumbs();
                self.status_notice = Some("Restored settings from Desktop backup".to_string());
                if let Some(m) = &mut self.settings_modal {
                    m.editing_custom_id = match &self.theme_selection {
                        ThemeSelection::Custom(id) => Some(id.clone()),
                        _ => None,
                    };
                    m.focused_field = None;
                    m.input_error = None;
                }
                self.reload_pane_silently(0, cx);
                if self.dual_pane {
                    self.reload_pane_silently(1, cx);
                }
            }
            Err(err) => {
                self.status_notice = Some(err);
            }
        }
        cx.notify();
    }

    pub(crate) fn reset_config_defaults(&mut self, cx: &mut Context<Self>) {
        let def = AppConfig::default();
        self.theme_selection = def.theme;
        self.custom_themes = def.custom_themes;
        self.view_mode = ViewMode::Details;
        self.details_thumbs = false;
        self.thumb_size = def.thumb_size;
        self.font_size = def.font_size;
        self.show_hidden = def.show_hidden;
        self.show_system_files = def.show_system_files;
        self.checkbox_mode = def.checkbox_mode;
        self.row_stripes = def.row_stripes;
        self.grid_lines = def.grid_lines;
        self.dual_pane = def.dual_pane;
        self.split_horizontal = def.split_horizontal;
        self.split_ratio = def.split_ratio;
        self.sidebar_width = def.sidebar_width;
        self.preview_width = def.preview_width;
        self.tab_bar_bottom = def.tab_bar_bottom;
        self.active_drag = None;
        self.pending_item_drag = None;
        self.pending_perm_delete = None;
        self.type_ahead_buf.clear();
        self.type_ahead_until = None;
        self.marquee = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.show_favorites_bar = def.show_favorites_bar;
        self.show_preview_pane = def.show_preview_pane;
        self.auto_check_updates = def.auto_check_updates;
        self.preview_target_path = None;
        self.preview_data = None;
        self.preview_loading = false;
        self._preview_task = None;
        self.active_pane = 0;
        self.panes[1].watcher = None;
        self.panes[1]._watch_task = None;
        self.search_scope = SearchScope::Global;
        self.start_in_this_pc = def.start_in_this_pc;
        self.remember_last_folders = def.remember_last_folders;
        if let Some(m) = &mut self.settings_modal {
            m.editing_custom_id = None;
            m.focused_field = None;
            m.input_error = None;
        }
        self.save_config();
        self.reload_pane_silently(0, cx);
        cx.notify();
    }

    pub(crate) fn set_view_layout(
        &mut self,
        mode: ViewMode,
        details_thumbs: bool,
        cx: &mut Context<Self>,
    ) {
        if self.view_mode != mode || self.details_thumbs != details_thumbs {
            self.view_mode = mode;
            self.details_thumbs = details_thumbs;
            self.marquee = None;
            self.pending_item_drag = None;
            self.clear_hover_tip();
            self.reset_pending_thumbs();
            self.save_config();
            cx.notify();
        }
    }

    pub(crate) fn set_wallpaper_target(&mut self, path: String, cx: &mut Context<Self>) {
        let p_clone = path.clone();
        let name = Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());
        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(ops_win32::set_desktop_wallpaper(&p_clone));
        });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| {
                    fm.status_notice = Some(match res {
                        Ok(()) => format!("Desktop wallpaper set: {name}"),
                        Err(err) => format!("Wallpaper failed: {err}"),
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn begin_item_drag(&mut self, pane_idx: usize, item_idx: usize, event: &MouseDownEvent) {
        if self.dnd_active || self.active_drag.is_some() {
            return;
        }
        self.marquee = None;
        self.clear_hover_tip();
        self.pending_item_drag = Some(PendingItemDrag {
            pane_idx,
            item_idx,
            start_x: f32::from(event.position.x),
            start_y: f32::from(event.position.y),
        });
    }

    fn check_item_drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.pending_item_drag.clone() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.pending_item_drag = None;
            return;
        }
        let dx = f32::from(event.position.x) - drag.start_x;
        let dy = f32::from(event.position.y) - drag.start_y;
        if dx * dx + dy * dy < 36.0 {
            return;
        }

        self.pending_item_drag = None;
        if self.dnd_active {
            return;
        }

        self.switch_active_pane(drag.pane_idx, cx);
        {
            let tab = self.panes[drag.pane_idx].active_mut();
            if drag.item_idx >= tab.display_entries.len() {
                return;
            }
            if !tab.is_selected(drag.item_idx) {
                tab.select_single(drag.item_idx);
            }
        }

        let paths: Vec<String> = {
            let tab = self.panes[drag.pane_idx].active();
            tab.ordered_selected_indices()
                .into_iter()
                .filter_map(|i| {
                    let e = tab.display_entries.get(i)?;
                    Some(Self::entry_full_path(&tab.current_path, e))
                })
                .collect()
        };

        if paths.is_empty() {
            return;
        }

        let count = paths.len();
        self.dnd_active = true;
        self.marquee = None;
        self.clear_hover_tip();
        self.context_menu = None;
        self.tab_context_menu = None;
        self.status_notice = Some(if count == 1 {
            "Dragging 1 item…".to_string()
        } else {
            format!("Dragging {count} items…")
        });
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        dnd_win32::start_shell_drag_async(paths, tx);

        cx.spawn(async move |this, cx| {
            if let Ok(outcome) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| {
                    fm.dnd_active = false;
                    fm.pending_item_drag = None;
                    match outcome {
                        dnd_win32::DragOutcome::Moved => {
                            fm.status_notice = Some("Moved via Drag & Drop".to_string());
                            fm.refresh_current(cx);
                        }
                        dnd_win32::DragOutcome::Copied => {
                            fm.status_notice = Some("Copied via Drag & Drop".to_string());
                            cx.notify();
                        }
                        dnd_win32::DragOutcome::Linked => {
                            fm.status_notice = Some("Linked via Drag & Drop".to_string());
                            cx.notify();
                        }
                        dnd_win32::DragOutcome::Canceled => {
                            fm.status_notice = None;
                            cx.notify();
                        }
                    }
                });
            }
        })
        .detach();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_mouse_pos = (f32::from(event.position.x), f32::from(event.position.y));
        if self.active_drag.is_some() {
            self.clear_hover_tip();
            self.handle_divider_drag(event, window, cx);
        } else if self.pending_item_drag.is_some() {
            self.clear_hover_tip();
            self.check_item_drag_move(event, cx);
        } else if self.marquee.is_some() {
            self.clear_hover_tip();
            self.update_marquee(event, cx);
        }
    }

    fn handle_divider_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.active_drag else {
            return;
        };

        if event.pressed_button != Some(MouseButton::Left) {
            self.active_drag = None;
            self.save_config();
            cx.notify();
            return;
        }

        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width);
        let vp_h = f32::from(vp.height);
        let mx = f32::from(event.position.x);
        let my = f32::from(event.position.y);

        match drag {
            DragDivider::Sidebar => {
                let max_sb = (vp_w * 0.35).clamp(200.0, 420.0);
                self.sidebar_width = mx.clamp(160.0, max_sb);
            }
            DragDivider::Preview => {
                let max_prev = (vp_w * 0.45).clamp(260.0, 520.0);
                self.preview_width = (vp_w - mx).clamp(220.0, max_prev);
            }
            DragDivider::Split => {
                if !self.split_horizontal {
                    let left_edge = self.sidebar_width + SIDEBAR_DIVIDER_W;
                    let right_edge = vp_w
                        - if self.show_preview_pane {
                            self.preview_width + PREVIEW_DIVIDER_W
                        } else {
                            0.0
                        };
                    let span = (right_edge - left_edge - SPLIT_DIVIDER_SIZE).max(1.0);
                    let pos = mx - left_edge - SPLIT_DIVIDER_SIZE * 0.5;
                    self.split_ratio = (pos / span).clamp(0.18, 0.82);
                } else {
                    let top_edge = 42.0
                        + if self.show_favorites_bar { 32.0 } else { 0.0 }
                        + if self.prompt.is_some() { 38.0 } else { 0.0 }
                        + if self.pending_perm_delete.is_some() { 38.0 } else { 0.0 };
                    let bottom_edge = vp_h - 28.0;
                    let span = (bottom_edge - top_edge - SPLIT_DIVIDER_SIZE).max(1.0);
                    let pos = my - top_edge - SPLIT_DIVIDER_SIZE * 0.5;
                    self.split_ratio = (pos / span).clamp(0.18, 0.82);
                }
            }
            DragDivider::ThumbSlider {
                track_left,
                track_w,
            } => {
                let frac = ((mx - track_left) / track_w).clamp(0.0, 1.0);
                let next_sz = (48.0 + frac * (320.0 - 48.0)).round() as u32;
                if self.thumb_size != next_sz {
                    let old_b = thumb_bucket(self.thumb_size);
                    let new_b = thumb_bucket(next_sz);
                    self.thumb_size = next_sz;
                    if old_b != new_b {
                        self.reset_pending_thumbs();
                    }
                }
            }
        }
        cx.notify();
    }

    fn active_tab(&self) -> &TabState {
        self.panes[self.active_pane].active()
    }

    pub(crate) fn active_tab_path(&self) -> String {
        self.active_tab().current_path.clone()
    }

    fn is_global_search_active(&self) -> bool {
        self.search_scope == SearchScope::Global && !self.search_query.trim().is_empty()
    }

    fn is_pane_global_search(&self, pane_idx: usize) -> bool {
        pane_idx == self.active_pane && self.is_global_search_active()
    }

    fn compute_address_suggestions(raw: &str) -> Vec<String> {
        let expanded = expand_env_vars(raw);
        if expanded.is_empty() || is_this_pc(&expanded) || is_recycle_bin(&expanded) {
            return Vec::new();
        }
        let (dir_part, prefix) = if expanded.ends_with('\\') {
            (expanded.as_str(), "")
        } else if let Some((d, p)) = expanded.rsplit_once('\\') {
            if d.len() == 2 && d.ends_with(':') {
                (&expanded[..=2], p)
            } else {
                (d, p)
            }
        } else {
            return Vec::new();
        };

        let prefix_low = prefix.to_lowercase();
        let Ok(rd) = std::fs::read_dir(dir_part) else {
            return Vec::new();
        };
        let mut out: Vec<String> = rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if prefix_low.is_empty() || name.to_lowercase().starts_with(&prefix_low) {
                    Some(join_child(dir_part, &name))
                } else {
                    None
                }
            })
            .collect();
        out.sort_unstable_by_key(|s| s.to_lowercase());
        out.truncate(8);
        out
    }

    fn refresh_address_suggestions(&mut self) {
        if let Some(ed) = &mut self.address_edit {
            ed.suggestions = Self::compute_address_suggestions(&ed.value);
            ed.selected_suggestion = None;
        }
    }

    fn begin_address_edit(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        self.switch_active_pane(pane_idx, cx);
        self.context_menu = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.prompt = None;
        self.pending_perm_delete = None;
        self.batch_rename = None;
        self.search_focused = false;
        let path = self.panes[pane_idx].active().current_path.clone();
        let suggestions = Self::compute_address_suggestions(&path);
        self.address_edit = Some(AddressEditState {
            pane_idx,
            value: path,
            select_all: true,
            suggestions,
            selected_suggestion: None,
        });
        cx.notify();
    }

    fn submit_address_edit(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.address_edit.clone() else {
            return;
        };
        if is_this_pc(&ed.value) {
            self.address_edit = None;
            self.status_notice = None;
            self.navigate_pane(ed.pane_idx, THIS_PC_PATH.to_string(), true, cx);
            return;
        }
        if is_recycle_bin(&ed.value) {
            self.address_edit = None;
            self.status_notice = None;
            self.navigate_pane(ed.pane_idx, RECYCLE_BIN_PATH.to_string(), true, cx);
            return;
        }
        let resolved = expand_env_vars(&ed.value);
        if resolved.is_empty() {
            self.address_edit = None;
            cx.notify();
            return;
        }

        let p = Path::new(&resolved);
        if p.is_dir() {
            self.address_edit = None;
            self.status_notice = None;
            self.navigate_pane(ed.pane_idx, resolved, true, cx);
        } else if p.is_file() {
            self.address_edit = None;
            if let Some(parent) = p.parent() {
                let parent_str = parent.to_string_lossy().to_string();
                let file_name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                self.status_notice = Some(format!("Opened folder for: {file_name}"));
                self.navigate_pane(ed.pane_idx, parent_str, true, cx);
            } else {
                open_with_default_app(&resolved);
                cx.notify();
            }
        } else {
            self.status_notice = Some(format!("Path not found: {resolved}"));
            cx.notify();
        }
    }

    pub(crate) fn refresh_drives(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            let (drives, ev_online) = cx
                .background_executor()
                .spawn(async move { (list_drives(), everything_win32::is_everything_running()) })
                .await;
            let _ = this.update(cx, |fm, cx| {
                fm.drives = drives;
                fm.everything_online = ev_online;
                fm.rebuild_tree_rows();
                cx.notify();
            });
        });
        self._drives_task = Some(task);
    }

    pub(crate) fn reset_pending_thumbs(&mut self) {
        self.thumb_pool.bump_generation();
        self.thumb_inflight.clear();
    }

    pub(crate) fn get_or_request_thumb(
        &mut self,
        path: &str,
        size: u32,
        icon_only: bool,
    ) -> Option<Arc<Image>> {
        let key = ThumbKey {
            path: path.to_string(),
            size,
            icon_only,
        };

        if let Some(slot) = self.thumb_cache.get(&key) {
            return match slot {
                ThumbSlot::Ready(img) => Some(Arc::clone(img)),
                ThumbSlot::Missing => None,
            };
        }

        if self.thumb_inflight.insert(key.clone()) {
            self.thumb_pool.enqueue(key);
        }
        None
    }

    fn entry_full_path(tab_path: &str, entry: &FileEntry) -> String {
        match &entry.parent_override {
            Some(parent) => join_child(parent, &entry.name),
            None => join_child(tab_path, &entry.name),
        }
    }

    pub(crate) fn selected_entries(&self) -> Vec<(String, FileEntry)> {
        let tab = self.active_tab();
        tab.ordered_selected_indices()
            .into_iter()
            .filter_map(|idx| {
                let entry = tab.display_entries.get(idx)?.clone();
                let full = Self::entry_full_path(&tab.current_path, &entry);
                Some((full, entry))
            })
            .collect()
    }

    pub(crate) fn primary_selected_entry(&self) -> Option<(String, FileEntry)> {
        let tab = self.active_tab();
        if let Some(cur) = tab.cursor_index {
            if tab.is_selected(cur) {
                if let Some(entry) = tab.display_entries.get(cur) {
                    let full = Self::entry_full_path(&tab.current_path, entry);
                    return Some((full, entry.clone()));
                }
            }
        }
        self.selected_entries().into_iter().next()
    }

    pub(crate) fn start_pane_watcher(&mut self, pane_idx: usize, dir: String, cx: &mut Context<Self>) {
        self.panes[pane_idx].watcher = None;
        self.panes[pane_idx]._watch_task = None;

        if pane_idx == 1 && !self.dual_pane {
            return;
        }
        if dir.is_empty() || is_this_pc(&dir) || is_recycle_bin(&dir) {
            return;
        }

        let (tx, rx) = flume::bounded::<()>(2);
        let watched_dir = dir.clone();
        self.panes[pane_idx].watcher = DirWatcher::start(dir, tx);

        let task = cx.spawn(async move |this, cx| {
            while rx.recv_async().await.is_ok() {
                while rx.try_recv().is_ok() {}

                let ok = this
                    .update(cx, |fm, cx| {
                        if fm.is_pane_global_search(pane_idx) {
                            return;
                        }
                        if fm.panes[pane_idx]
                            .active()
                            .current_path
                            .eq_ignore_ascii_case(&watched_dir)
                        {
                            fm.reload_pane_silently(pane_idx, cx);
                        }
                    })
                    .is_ok();

                if !ok {
                    break;
                }
            }
        });

        self.panes[pane_idx]._watch_task = Some(task);
    }

    fn reload_pane_silently(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        let tab = self.panes[pane_idx].active();
        let tab_id = tab.id;
        let path = tab.current_path.clone();
        if is_this_pc(&path) {
            self.refresh_drives(cx);
            return;
        }
        if is_recycle_bin(&path) {
            self.reload_recycle_bin(cx);
            return;
        }

        let prev_selected_names: HashSet<String> = tab
            .ordered_selected_indices()
            .into_iter()
            .filter_map(|i| tab.display_entries.get(i))
            .map(|e| e.name.to_lowercase())
            .collect();

        let prefix = path.to_lowercase();
        self.folder_size_cache
            .retain(|k, _| !k.starts_with(&prefix));

        let show_hidden = self.show_hidden;
        let show_system = self.show_system_files;
        let dir_for_sizes = path.clone();

        let task = cx.spawn(async move |this, cx| {
            let snap = cx
                .background_executor()
                .spawn(async move { read_dir_fast(&path, show_hidden, show_system) })
                .await;

            let _ = this.update(cx, |fm, cx| {
                let is_folder_filter = fm.active_pane == pane_idx
                    && fm.search_scope == SearchScope::Folder
                    && !fm.search_query.trim().is_empty();
                let q_low = fm.search_query.trim().to_lowercase();

                if let Some(tab) = fm.panes[pane_idx]
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == tab_id)
                {
                    if !tab.current_path.eq_ignore_ascii_case(&dir_for_sizes) {
                        return;
                    }
                    tab.entries = snap.entries;
                    tab.folder_count = snap.folder_count;
                    tab.file_count = snap.file_count;
                    tab.hidden_count = snap.hidden_count;
                    tab.total_file_bytes = snap.total_file_bytes;

                    if is_folder_filter {
                        tab.display_entries = tab
                            .entries
                            .iter()
                            .filter(|e| {
                                e.name.to_lowercase().contains(&q_low)
                                    || e.display_label
                                        .as_deref()
                                        .is_some_and(|l| l.to_lowercase().contains(&q_low))
                            })
                            .cloned()
                            .collect();
                    } else {
                        tab.display_entries = tab.entries.clone();
                    }
                    tab.sort_entries();

                    tab.clear_selection();
                    if !prev_selected_names.is_empty() {
                        for (i, e) in tab.display_entries.iter().enumerate() {
                            if prev_selected_names.contains(&e.name.to_lowercase()) {
                                tab.selected_indices.insert(i);
                                if tab.anchor_index.is_none() {
                                    tab.anchor_index = Some(i);
                                }
                                tab.cursor_index = Some(i);
                            }
                        }
                    }
                }

                let key = normalize_path(&dir_for_sizes).to_lowercase();
                if fm.tree_expanded.contains(&key) {
                    fm.load_tree_children(dir_for_sizes.clone(), cx);
                }

                if pane_idx == fm.active_pane {
                    fm.preview_target_path = None;
                }

                if fm.panes[pane_idx].active().id == tab_id {
                    fm.start_folder_sizes(pane_idx, tab_id, dir_for_sizes, cx);
                }
                fm.refresh_drives(cx);
                cx.notify();
            });
        });

        self.panes[pane_idx].active_mut().load_task = Some(task);
    }

    pub(crate) fn toggle_dual_pane(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.address_edit = None;
        self.marquee = None;
        self.pending_item_drag = None;
        self.dual_pane = !self.dual_pane;
        if self.dual_pane {
            if self.panes[1].active().current_path.is_empty() {
                let start = self.panes[0].active().current_path.clone();
                self.navigate_pane_tab(1, 0, start, false, cx);
            } else {
                let p1 = self.panes[1].active().current_path.clone();
                self.start_pane_watcher(1, p1, cx);
            }
        } else {
            self.active_pane = 0;
            self.panes[1].watcher = None;
            self.panes[1]._watch_task = None;
        }
        self.save_config();
        cx.notify();
    }

    pub(crate) fn toggle_split_orientation(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.address_edit = None;
        self.marquee = None;
        self.pending_item_drag = None;
        if !self.dual_pane {
            self.dual_pane = true;
            self.split_horizontal = true;
            if self.panes[1].active().current_path.is_empty() {
                let start = self.panes[0].active().current_path.clone();
                self.navigate_pane_tab(1, 0, start, false, cx);
            } else {
                let p1 = self.panes[1].active().current_path.clone();
                self.start_pane_watcher(1, p1, cx);
            }
        } else {
            self.split_horizontal = !self.split_horizontal;
        }
        self.save_config();
        cx.notify();
    }

    pub(crate) fn switch_active_pane(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        if !self.dual_pane && pane_idx == 1 {
            return;
        }
        if self.active_pane != pane_idx {
            if !self.search_query.is_empty() {
                self.clear_search(cx);
            }
            self.type_ahead_buf.clear();
            self.type_ahead_until = None;
            self.active_pane = pane_idx;
            self.search_focused = false;
            cx.notify();
        }
    }

    fn swap_panes(&mut self, cx: &mut Context<Self>) {
        if !self.dual_pane {
            return;
        }
        self.context_menu = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.address_edit = None;
        self.marquee = None;
        self.pending_item_drag = None;
        let left_path = self.panes[0].active().current_path.clone();
        let right_path = self.panes[1].active().current_path.clone();
        self.navigate_pane_tab(0, self.panes[0].active_tab, right_path, true, cx);
        self.navigate_pane_tab(1, self.panes[1].active_tab, left_path, true, cx);
    }

    fn transfer_to_other_pane(&mut self, op: ClipboardOp, cx: &mut Context<Self>) {
        if !self.dual_pane {
            return;
        }
        let items = self.selected_entries();
        if items.is_empty() {
            return;
        }
        let other = 1 - self.active_pane;
        let dst_dir = self.panes[other].active().current_path.clone();
        if dst_dir.is_empty() || is_this_pc(&dst_dir) || is_recycle_bin(&dst_dir) {
            self.status_notice = Some("Open a real folder in the other pane first".to_string());
            cx.notify();
            return;
        }

        let paths: Vec<String> = items.iter().map(|(p, _)| p.clone()).collect();
        let label = if items.len() == 1 {
            items[0].1.name.clone()
        } else {
            format!("{} items", items.len())
        };
        let verb = if op == ClipboardOp::Copy {
            "Copying"
        } else {
            "Moving"
        };
        self.status_notice = Some(format!("{verb} {label} -> {dst_dir}"));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let res = match op {
                ClipboardOp::Copy => ops_win32::copy_items(&paths, &dst_dir),
                ClipboardOp::Cut => ops_win32::move_items(&paths, &dst_dir),
            };
            let _ = tx.send(res);
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(()) => {
                        fm.status_notice = Some(format!("Done: {label}"));
                        fm.reload_pane_silently(0, cx);
                        if fm.dual_pane {
                            fm.reload_pane_silently(1, cx);
                        }
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("Transfer canceled/failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn compress_selected_to_zip(&mut self, cx: &mut Context<Self>) {
        let dst_dir = self.active_tab().current_path.clone();
        if is_this_pc(&dst_dir) || is_recycle_bin(&dst_dir) {
            return;
        }
        let items = self.selected_entries();
        if items.is_empty() {
            return;
        }
        let paths: Vec<String> = items.iter().map(|(p, _)| p.clone()).collect();
        let label = if items.len() == 1 {
            items[0].1.name.clone()
        } else {
            format!("{} items", items.len())
        };

        self.status_notice = Some(format!("Compressing {label} to ZIP..."));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(archive_ops::compress_to_zip(&paths, &dst_dir));
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(archive_name) => {
                        fm.status_notice = Some(format!("Created archive: {archive_name}"));
                        fm.refresh_current(cx);
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("ZIP failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn extract_zip_target(&mut self, zip_path: String, to_subfolder: bool, cx: &mut Context<Self>) {
        let file_name = Path::new(&zip_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| zip_path.clone());

        self.status_notice = Some(format!("Extracting {file_name}..."));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(archive_ops::extract_zip(&zip_path, to_subfolder));
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok((dest_label, count)) => {
                        fm.status_notice =
                            Some(format!("Extracted {count} items -> {dest_label}"));
                        fm.refresh_current(cx);
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("Extract failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn rebuild_local_display(&mut self, pane_idx: usize) {
        let query = self.search_query.trim().to_lowercase();
        let is_folder_filter = pane_idx == self.active_pane
            && self.search_scope == SearchScope::Folder
            && !query.is_empty();

        let tab = self.panes[pane_idx].active_mut();
        if is_folder_filter {
            tab.display_entries = tab
                .entries
                .iter()
                .filter(|e| {
                    e.name.to_lowercase().contains(&query)
                        || e.display_label
                            .as_deref()
                            .is_some_and(|l| l.to_lowercase().contains(&query))
                })
                .cloned()
                .collect();
        } else {
            tab.display_entries = tab.entries.clone();
        }
        TabState::sort_vec(&mut tab.display_entries, tab.sort_field, tab.sort_asc);
        tab.clear_selection();
    }

    fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.search_focused = false;
        self.search_loading = false;
        self.search_task = None;
        self.clear_hover_tip();
        self.reset_pending_thumbs();
        self.rebuild_local_display(self.active_pane);
        cx.notify();
    }

    fn trigger_search(&mut self, cx: &mut Context<Self>) {
        let pane_idx = self.active_pane;
        let query = self.search_query.trim().to_string();
        if query.is_empty() {
            self.search_loading = false;
            self.search_task = None;
            self.rebuild_local_display(pane_idx);
            cx.notify();
            return;
        }

        if self.search_scope == SearchScope::Folder {
            self.search_loading = false;
            self.search_task = None;
            self.rebuild_local_display(pane_idx);
            cx.notify();
            return;
        }

        self.search_loading = true;
        cx.notify();

        let tab_id = self.panes[pane_idx].active().id;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(140))
                .await;

            let q_clone = query.clone();
            let result = cx
                .background_executor()
                .spawn(async move { everything_win32::query_everything(&q_clone, 200) })
                .await;

            let _ = this.update(cx, |fm, cx| {
                fm.search_loading = false;
                if fm.active_pane != pane_idx
                    || fm.panes[pane_idx].active().id != tab_id
                    || fm.search_query.trim() != query
                {
                    return;
                }

                match result {
                    Some(hits) => {
                        fm.everything_online = true;
                        let entries: Vec<FileEntry> = hits
                            .into_iter()
                            .map(|h| {
                                let ext = if h.is_dir {
                                    String::new()
                                } else {
                                    h.name
                                        .rsplit_once('.')
                                        .map(|(_, e)| e.to_ascii_uppercase())
                                        .unwrap_or_default()
                                };
                                FileEntry {
                                    name: h.name,
                                    display_label: None,
                                    parent_override: Some(normalize_path(&h.path)),
                                    ext,
                                    size: h.size.unwrap_or(0),
                                    size_known: h.size.is_some(),
                                    is_dir: h.is_dir,
                                    is_hidden: false,
                                    modified_ticks: 0,
                                    modified_label: "—".to_string(),
                                }
                            })
                            .collect();

                        fm.clear_hover_tip();
                        fm.reset_pending_thumbs();
                        let tab = fm.panes[pane_idx].active_mut();
                        tab.display_entries = entries;
                        tab.clear_selection();
                        fm.status_notice = Some(format!(
                            "Everything: {} matches for \"{query}\"",
                            tab.display_entries.len()
                        ));
                    }
                    None => {
                        fm.everything_online = false;
                        fm.status_notice =
                            Some("Everything not running — filtering current folder".to_string());
                        let q_low = query.to_lowercase();
                        let tab = fm.panes[pane_idx].active_mut();
                        tab.display_entries = tab
                            .entries
                            .iter()
                            .filter(|e| {
                                e.name.to_lowercase().contains(&q_low)
                                    || e.display_label
                                        .as_deref()
                                        .is_some_and(|l| l.to_lowercase().contains(&q_low))
                            })
                            .cloned()
                            .collect();
                        tab.clear_selection();
                    }
                }
                cx.notify();
            });
        });

        self.search_task = Some(task);
    }

    pub(crate) fn start_folder_sizes(
        &mut self,
        pane_idx: usize,
        tab_id: usize,
        dir: String,
        cx: &mut Context<Self>,
    ) {
        if is_this_pc(&dir) || is_recycle_bin(&dir) {
            return;
        }
        let generation = self.panes[pane_idx]
            .size_gen
            .fetch_add(1, Ordering::Relaxed)
            + 1;
        let gen_ref = Arc::clone(&self.panes[pane_idx].size_gen);

        let missing_folders: Vec<String> = self.panes[pane_idx]
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| {
                t.entries
                    .iter()
                    .filter(|e| e.is_dir && !e.size_known)
                    .map(|e| e.name.clone())
                    .collect()
            })
            .unwrap_or_default();

        if missing_folders.is_empty() {
            return;
        }

        let (tx, rx) = flume::unbounded::<(String, u64)>();
        let dir_bg = dir.clone();

        std::thread::Builder::new()
            .name(format!("folder-sizes-{pane_idx}"))
            .spawn(move || {
                let ev_map = everything_win32::query_folder_sizes_everything(&dir_bg);
                let mut remaining = Vec::new();

                for name in missing_folders {
                    if gen_ref.load(Ordering::Relaxed) != generation {
                        return;
                    }
                    if let Some(&sz) = ev_map.get(&name.to_lowercase()) {
                        let _ = tx.send((name, sz));
                    } else {
                        remaining.push(name);
                    }
                }

                for name in remaining {
                    if gen_ref.load(Ordering::Relaxed) != generation {
                        return;
                    }
                    let full = join_child(&dir_bg, &name);
                    if let Some(sz) =
                        everything_win32::calc_folder_size_fallback(&full, &gen_ref, generation)
                    {
                        if tx.send((name, sz)).is_err() {
                            return;
                        }
                    } else {
                        return;
                    }
                }
            })
            .ok();

        let dir_key = dir.clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv_async().await {
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                    if batch.len() >= 32 {
                        break;
                    }
                }

                let ok = this
                    .update(cx, |fm, cx| {
                        let mut changed = false;
                        let global_search = fm.is_pane_global_search(pane_idx);

                        for (name, sz) in batch {
                            let cache_key = join_child(&dir_key, &name).to_lowercase();
                            fm.folder_size_cache.insert(cache_key, sz);

                            if let Some(tab) = fm.panes[pane_idx]
                                .tabs
                                .iter_mut()
                                .find(|t| t.id == tab_id)
                            {
                                if tab.current_path.eq_ignore_ascii_case(&dir_key) {
                                    for e in &mut tab.entries {
                                        if e.is_dir && e.name.eq_ignore_ascii_case(&name) {
                                            e.size = sz;
                                            e.size_known = true;
                                            changed = true;
                                        }
                                    }
                                    if !global_search {
                                        for e in &mut tab.display_entries {
                                            if e.is_dir && e.name.eq_ignore_ascii_case(&name) {
                                                e.size = sz;
                                                e.size_known = true;
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        if changed {
                            if let Some(tab) = fm.panes[pane_idx]
                                .tabs
                                .iter_mut()
                                .find(|t| t.id == tab_id)
                            {
                                if tab.sort_field == SortField::Size {
                                    tab.sort_entries();
                                }
                            }
                            cx.notify();
                        }
                    })
                    .is_ok();

                if !ok {
                    break;
                }
            }
        });

        self.panes[pane_idx]._size_task = Some(task);
    }

    pub(crate) fn navigate_pane(
        &mut self,
        pane_idx: usize,
        path: String,
        push_history: bool,
        cx: &mut Context<Self>,
    ) {
        let normalized = normalize_path(&path);
        let tab = self.panes[pane_idx].active();
        if push_history
            && tab.locked
            && !tab.current_path.is_empty()
            && !tab.current_path.eq_ignore_ascii_case(&normalized)
        {
            self.open_new_tab(pane_idx, normalized, cx);
            return;
        }
        let tab_idx = self.panes[pane_idx].active_tab;
        self.navigate_pane_tab(pane_idx, tab_idx, path, push_history, cx);
    }

    pub(crate) fn navigate(&mut self, path: String, push_history: bool, cx: &mut Context<Self>) {
        self.navigate_pane(self.active_pane, path, push_history, cx);
    }

    pub(crate) fn refresh_current(&mut self, cx: &mut Context<Self>) {
        self.reload_pane_silently(self.active_pane, cx);
        if self.dual_pane {
            self.reload_pane_silently(1 - self.active_pane, cx);
        }
    }

    fn navigate_pane_tab(
        &mut self,
        pane_idx: usize,
        tab_idx: usize,
        path: String,
        push_history: bool,
        cx: &mut Context<Self>,
    ) {
        let normalized = normalize_path(&path);
        self.context_menu = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.address_edit = None;
        self.pending_perm_delete = None;
        self.type_ahead_buf.clear();
        self.type_ahead_until = None;
        self.batch_rename = None;
        self.this_pc_selected = None;
        self.marquee = None;
        self.pending_item_drag = None;
        if pane_idx == self.active_pane && tab_idx == self.panes[pane_idx].active_tab {
            self.reset_pending_thumbs();
            self.prompt = None;
            self.search_query.clear();
            self.search_focused = false;
            self.search_loading = false;
            self.search_task = None;
        }

        if is_this_pc(&normalized) {
            let tab = &mut self.panes[pane_idx].tabs[tab_idx];
            if push_history && !tab.current_path.is_empty() && tab.current_path != normalized {
                tab.back_stack.push(tab.current_path.clone());
                tab.forward_stack.clear();
            }
            tab.current_path = THIS_PC_PATH.to_string();
            tab.entries.clear();
            tab.display_entries.clear();
            tab.folder_count = 0;
            tab.file_count = 0;
            tab.hidden_count = 0;
            tab.total_file_bytes = 0;
            tab.clear_selection();
            tab.loading = false;
            tab.load_task = None;

            if tab_idx == self.panes[pane_idx].active_tab {
                self.panes[pane_idx].watcher = None;
                self.panes[pane_idx]._watch_task = None;
                if self.remember_last_folders {
                    self.save_config();
                }
            }
            self.refresh_drives(cx);
            cx.notify();
            return;
        }

        if is_recycle_bin(&normalized) {
            let tab = &mut self.panes[pane_idx].tabs[tab_idx];
            if push_history && !tab.current_path.is_empty() && tab.current_path != normalized {
                tab.back_stack.push(tab.current_path.clone());
                tab.forward_stack.clear();
            }
            tab.current_path = RECYCLE_BIN_PATH.to_string();
            tab.entries.clear();
            tab.display_entries.clear();
            tab.folder_count = 0;
            tab.file_count = 0;
            tab.hidden_count = 0;
            tab.total_file_bytes = 0;
            tab.clear_selection();
            tab.loading = false;
            tab.load_task = None;

            if tab_idx == self.panes[pane_idx].active_tab {
                self.panes[pane_idx].watcher = None;
                self.panes[pane_idx]._watch_task = None;
            }
            self.reload_recycle_bin(cx);
            cx.notify();
            return;
        }

        let tab = &mut self.panes[pane_idx].tabs[tab_idx];
        let tab_id = tab.id;

        if push_history && !tab.current_path.is_empty() && tab.current_path != normalized {
            tab.back_stack.push(tab.current_path.clone());
            tab.forward_stack.clear();
        }

        tab.current_path = normalized.clone();
        tab.clear_selection();
        tab.loading = true;

        if tab_idx == self.panes[pane_idx].active_tab {
            self.start_pane_watcher(pane_idx, normalized.clone(), cx);
            if self.remember_last_folders {
                self.save_config();
            }
        }
        cx.notify();

        let show_hidden = self.show_hidden;
        let show_system = self.show_system_files;
        let dir_for_sizes = normalized.clone();
        let task = cx.spawn(async move |this, cx| {
            let snap = cx
                .background_executor()
                .spawn(async move { read_dir_fast(&normalized, show_hidden, show_system) })
                .await;

            let _ = this.update(cx, |fm, cx| {
                let mut entries = snap.entries;
                for e in &mut entries {
                    if e.is_dir {
                        let key = join_child(&dir_for_sizes, &e.name).to_lowercase();
                        if let Some(&sz) = fm.folder_size_cache.get(&key) {
                            e.size = sz;
                            e.size_known = true;
                        }
                    }
                }

                if let Some(tab) = fm.panes[pane_idx]
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == tab_id)
                {
                    tab.entries = entries;
                    tab.display_entries = tab.entries.clone();
                    tab.folder_count = snap.folder_count;
                    tab.file_count = snap.file_count;
                    tab.hidden_count = snap.hidden_count;
                    tab.total_file_bytes = snap.total_file_bytes;
                    tab.sort_entries();
                    tab.loading = false;
                }

                if fm.panes[pane_idx].active().id == tab_id {
                    fm.start_folder_sizes(pane_idx, tab_id, dir_for_sizes, cx);
                }
                cx.notify();
            });
        });

        self.panes[pane_idx].tabs[tab_idx].load_task = Some(task);
    }

    pub(crate) fn open_selected(&mut self, cx: &mut Context<Self>) {
        self.clear_hover_tip();
        if is_this_pc(&self.active_tab().current_path) {
            if let Some(p) = self.this_pc_selected.clone() {
                self.navigate(p, true, cx);
            }
            return;
        }
        if is_recycle_bin(&self.active_tab().current_path) {
            return;
        }
        if let Some((full, entry)) = self.primary_selected_entry() {
            if entry.is_dir {
                self.navigate(full, true, cx);
            } else if !self.open_image_viewer(self.active_pane, &full, cx) {
                open_with_default_app(&full);
            }
        }
    }

    pub(crate) fn open_new_tab(&mut self, pane_idx: usize, path: String, cx: &mut Context<Self>) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.panes[pane_idx].tabs.push(TabState::new(id));
        let idx = self.panes[pane_idx].tabs.len() - 1;
        self.panes[pane_idx].active_tab = idx;
        self.active_pane = pane_idx;
        self.navigate_pane_tab(pane_idx, idx, path, false, cx);
    }

    pub(crate) fn close_tab(&mut self, pane_idx: usize, idx: usize, cx: &mut Context<Self>) {
        let pane = &mut self.panes[pane_idx];
        if pane.tabs.len() <= 1 || idx >= pane.tabs.len() || pane.tabs[idx].locked {
            return;
        }
        let removed = pane.tabs.remove(idx);
        self.closed_tabs.push(ClosedTabInfo {
            pane_idx,
            path: removed.current_path,
            custom_title: removed.custom_title,
            tab_color: removed.tab_color,
        });
        if self.closed_tabs.len() > 20 {
            self.closed_tabs.remove(0);
        }

        let pane = &mut self.panes[pane_idx];
        if pane.active_tab >= pane.tabs.len() {
            pane.active_tab = pane.tabs.len() - 1;
        } else if pane.active_tab > idx {
            pane.active_tab -= 1;
        }
        let new_path = pane.active().current_path.clone();
        let new_tid = pane.active().id;
        self.address_edit = None;
        self.marquee = None;
        self.pending_item_drag = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.reset_pending_thumbs();
        self.start_pane_watcher(pane_idx, new_path.clone(), cx);
        self.start_folder_sizes(pane_idx, new_tid, new_path, cx);
        cx.notify();
    }

    fn go_back(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        let tab = self.panes[pane_idx].active_mut();
        if let Some(prev) = tab.back_stack.pop() {
            tab.forward_stack.push(tab.current_path.clone());
            self.navigate_pane(pane_idx, prev, false, cx);
        }
    }

    fn go_forward(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        let tab = self.panes[pane_idx].active_mut();
        if let Some(next) = tab.forward_stack.pop() {
            tab.back_stack.push(tab.current_path.clone());
            self.navigate_pane(pane_idx, next, false, cx);
        }
    }

    fn go_up(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        if let Some(parent) = parent_path(&self.panes[pane_idx].active().current_path) {
            self.navigate_pane(pane_idx, parent, true, cx);
        }
    }

    fn set_sort(&mut self, pane_idx: usize, field: SortField, cx: &mut Context<Self>) {
        let tab = self.panes[pane_idx].active_mut();
        if tab.sort_field == field {
            tab.sort_asc = !tab.sort_asc;
        } else {
            tab.sort_field = field;
            tab.sort_asc = !matches!(field, SortField::Modified | SortField::Size);
        }
        tab.clear_selection();
        tab.sort_entries();
        cx.notify();
    }

    pub(crate) fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        self.save_config();
        self.reload_expanded_tree_nodes(cx);
        self.reload_pane_silently(0, cx);
        if self.dual_pane {
            self.reload_pane_silently(1, cx);
        }
    }

    fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        self.theme_selection = self.theme_selection.next(&self.custom_themes);
        self.save_config();
        cx.notify();
    }

    fn stage_clipboard(&mut self, op: ClipboardOp, cx: &mut Context<Self>) {
        let items = self.selected_entries();
        if items.is_empty() {
            return;
        }
        let paths: Vec<String> = items.iter().map(|(p, _)| p.clone()).collect();
        let names: Vec<String> = items.iter().map(|(_, e)| e.name.clone()).collect();

        let os_res = clipboard_win32::write_files_to_clipboard(&paths, op == ClipboardOp::Cut);
        let clip = FileClipboard { paths, names, op };

        self.status_notice = Some(match os_res {
            Ok(()) => format!("{} (Windows Clipboard)", clip.summary()),
            Err(err) => format!("{} (local only: {err})", clip.summary()),
        });
        self.clipboard = Some(clip);
        cx.notify();
    }

    pub(crate) fn copy_selected_paths_to_clipboard(&mut self, cx: &mut Context<Self>) {
        if is_this_pc(&self.active_tab().current_path) {
            if let Some(p) = self.this_pc_selected.clone() {
                cx.write_to_clipboard(ClipboardItem::new_string(p));
                self.status_notice = Some("Copied path to clipboard".to_string());
                cx.notify();
            }
            return;
        }
        let items = self.selected_entries();
        let text = if items.is_empty() {
            self.active_tab().current_path.clone()
        } else {
            items
                .iter()
                .map(|(p, _)| p.as_str())
                .collect::<Vec<_>>()
                .join("\r\n")
        };
        let count = items.len().max(1);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status_notice = Some(if count == 1 {
            "Copied path to clipboard".to_string()
        } else {
            format!("Copied {count} paths to clipboard")
        });
        cx.notify();
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let dst_dir = self.active_tab().current_path.clone();
        if is_this_pc(&dst_dir) || is_recycle_bin(&dst_dir) {
            self.status_notice = Some("Open a drive or folder to paste files".to_string());
            cx.notify();
            return;
        }

        let (paths, op, label) = if let Some(os_clip) = clipboard_win32::read_files_from_clipboard()
        {
            let op = if os_clip.is_cut {
                ClipboardOp::Cut
            } else {
                ClipboardOp::Copy
            };
            let label = if os_clip.paths.len() == 1 {
                Path::new(&os_clip.paths[0])
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| os_clip.paths[0].clone())
            } else {
                format!("{} items", os_clip.paths.len())
            };
            (os_clip.paths, op, label)
        } else if let Some(clip) = self.clipboard.clone() {
            let label = if clip.names.len() == 1 {
                clip.names[0].clone()
            } else {
                format!("{} items", clip.names.len())
            };
            (clip.paths, clip.op, label)
        } else {
            self.status_notice = Some("Clipboard has no files to paste".to_string());
            cx.notify();
            return;
        };

        self.status_notice = Some(format!(
            "{} {label}...",
            if op == ClipboardOp::Copy {
                "Copying"
            } else {
                "Moving"
            }
        ));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let res = match op {
                ClipboardOp::Copy => ops_win32::copy_items(&paths, &dst_dir),
                ClipboardOp::Cut => ops_win32::move_items(&paths, &dst_dir),
            };
            let _ = tx.send(res);
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(()) => {
                        if op == ClipboardOp::Cut {
                            fm.clipboard = None;
                            clipboard_win32::clear_clipboard();
                        }
                        fm.status_notice = Some(format!("Done: {label}"));
                        fm.refresh_current(cx);
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("Operation canceled/failed: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if is_recycle_bin(&self.active_tab().current_path) {
            self.delete_recycle_items_permanently(cx);
            return;
        }
        let items = self.selected_entries();
        if items.is_empty() {
            return;
        }
        let paths: Vec<String> = items.iter().map(|(p, _)| p.clone()).collect();
        let label = if items.len() == 1 {
            items[0].1.name.clone()
        } else {
            format!("{} items", items.len())
        };
        self.status_notice = Some(format!("Moving {label} to Recycle Bin..."));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let res = ops_win32::delete_items_to_recycle_bin(&paths);
            let _ = tx.send(res);
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(()) => {
                        fm.status_notice = Some(format!("Moved to Recycle Bin: {label}"));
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

    fn request_permanent_delete(&mut self, cx: &mut Context<Self>) {
        if is_recycle_bin(&self.active_tab().current_path) {
            self.delete_recycle_items_permanently(cx);
            return;
        }
        let items = self.selected_entries();
        if items.is_empty() {
            return;
        }
        let paths: Vec<String> = items.iter().map(|(p, _)| p.clone()).collect();
        let label = if items.len() == 1 {
            items[0].1.name.clone()
        } else {
            format!("{} items", items.len())
        };
        self.prompt = None;
        self.context_menu = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.pending_perm_delete = Some((paths, label));
        cx.notify();
    }

    fn confirm_permanent_delete(&mut self, cx: &mut Context<Self>) {
        let Some((paths, label)) = self.pending_perm_delete.take() else {
            return;
        };
        self.status_notice = Some(format!("Permanently deleting {label}..."));
        cx.notify();

        let (tx, rx) = flume::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(ops_win32::delete_items_permanently(&paths));
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(()) => {
                        fm.status_notice = Some(format!("Permanently deleted: {label}"));
                        fm.refresh_current(cx);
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

    fn open_rename_prompt(&mut self, cx: &mut Context<Self>) {
        if self.active_tab().selected_count() > 1 {
            self.open_batch_rename(cx);
            return;
        }
        if let Some((path, entry)) = self.primary_selected_entry() {
            self.context_menu = None;
            self.tab_context_menu = None;
            self.clear_hover_tip();
            self.address_edit = None;
            self.pending_perm_delete = None;
            self.batch_rename = None;
            self.search_focused = false;
            self.prompt = Some(InlinePrompt {
                kind: PromptKind::Rename { target_path: path },
                value: entry.name,
            });
            cx.notify();
        }
    }

    fn open_new_folder_prompt(&mut self, cx: &mut Context<Self>) {
        let parent_dir = self.active_tab().current_path.clone();
        if is_this_pc(&parent_dir) || is_recycle_bin(&parent_dir) {
            self.status_notice = Some("Open a drive or folder to create a new folder".to_string());
            cx.notify();
            return;
        }
        self.context_menu = None;
        self.tab_context_menu = None;
        self.clear_hover_tip();
        self.address_edit = None;
        self.pending_perm_delete = None;
        self.batch_rename = None;
        self.search_focused = false;
        self.prompt = Some(InlinePrompt {
            kind: PromptKind::NewFolder { parent_dir },
            value: "New Folder".to_string(),
        });
        cx.notify();
    }

    fn submit_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        let value = prompt.value.trim().to_string();

        if let PromptKind::RenameTab { pane_idx, tab_idx } = prompt.kind {
            if let Some(tab) = self.panes[pane_idx].tabs.get_mut(tab_idx) {
                tab.custom_title = if value.is_empty() { None } else { Some(value) };
            }
            cx.notify();
            return;
        }

        if value.is_empty() {
            cx.notify();
            return;
        }

        let (tx, rx) = flume::bounded(1);
        let label = value.clone();
        std::thread::spawn(move || {
            let res = match prompt.kind {
                PromptKind::Rename { target_path } => ops_win32::rename_item(&target_path, &value),
                PromptKind::NewFolder { parent_dir } => {
                    ops_win32::create_folder(&parent_dir, &value)
                }
                PromptKind::RenameTab { .. } => Ok(()),
            };
            let _ = tx.send(res);
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv_async().await {
                let _ = this.update(cx, |fm, cx| match res {
                    Ok(()) => {
                        fm.status_notice = Some(format!("Updated: {label}"));
                        fm.refresh_current(cx);
                    }
                    Err(err) => {
                        fm.status_notice = Some(format!("Error: {err}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn open_properties(&self, force_folder: bool) {
        let path = if force_folder {
            self.active_tab().current_path.clone()
        } else if is_this_pc(&self.active_tab().current_path) {
            match &self.this_pc_selected {
                Some(p) => p.clone(),
                None => return,
            }
        } else {
            self.primary_selected_entry()
                .map(|(p, _)| p)
                .unwrap_or_else(|| self.active_tab().current_path.clone())
        };
        if is_this_pc(&path) || is_recycle_bin(&path) {
            return;
        }
        std::thread::spawn(move || {
            ops_win32::show_properties(&path);
        });
    }

    fn open_terminal_for_selection(&self, force_folder: bool) {
        let dir = if force_folder {
            self.active_tab().current_path.clone()
        } else if is_this_pc(&self.active_tab().current_path) {
            self.this_pc_selected
                .clone()
                .unwrap_or_else(|| self.active_tab().current_path.clone())
        } else if let Some((full, entry)) = self.primary_selected_entry() {
            if entry.is_dir {
                full
            } else {
                entry
                    .parent_override
                    .unwrap_or_else(|| self.active_tab().current_path.clone())
            }
        } else {
            self.active_tab().current_path.clone()
        };
        let target = if is_this_pc(&dir) || is_recycle_bin(&dir) {
            std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\".to_string())
        } else {
            dir
        };
        std::thread::spawn(move || {
            ops_win32::open_in_terminal(&target);
        });
    }

    fn move_selection(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let view_mode = self.view_mode;
        let pane_idx = self.active_pane;
        let cols = self.panes[pane_idx].last_grid_cols.max(1);
        let tab = self.panes[pane_idx].active_mut();
        let len = tab.display_entries.len();
        if len == 0 {
            return;
        }

        let next = match tab.cursor_index {
            None => {
                if delta >= 0 {
                    0
                } else {
                    len - 1
                }
            }
            Some(cur) => (cur as isize + delta).clamp(0, (len - 1) as isize) as usize,
        };

        if extend {
            tab.select_range(next);
        } else {
            tab.select_single(next);
        }

        let scroll_row = if matches!(view_mode, ViewMode::Grid | ViewMode::Tiles) {
            next / cols
        } else {
            next
        };
        tab.scroll_handle
            .scroll_to_item(scroll_row, ScrollStrategy::Center);
        cx.notify();
    }

    fn handle_type_ahead(&mut self, text: &str, cx: &mut Context<Self>) {
        let now = Instant::now();
        let expired = self.type_ahead_until.is_none_or(|t| now > t);
        if expired {
            self.type_ahead_buf.clear();
        }
        self.type_ahead_buf.push_str(&text.to_lowercase());
        let deadline = now + Duration::from_millis(1200);
        self.type_ahead_until = Some(deadline);

        let pane_idx = self.active_pane;
        let view_mode = self.view_mode;
        let cols = self.panes[pane_idx].last_grid_cols.max(1);
        let query = self.type_ahead_buf.clone();

        let match_idx = {
            let tab = self.panes[pane_idx].active();
            let len = tab.display_entries.len();
            if len == 0 {
                None
            } else {
                let start = if query.chars().count() == 1 {
                    tab.cursor_index.map(|c| (c + 1) % len).unwrap_or(0)
                } else {
                    tab.cursor_index.unwrap_or(0) % len
                };
                (0..len).find_map(|offset| {
                    let idx = (start + offset) % len;
                    let entry = &tab.display_entries[idx];
                    entry_display_name(entry)
                        .to_lowercase()
                        .starts_with(&query)
                        .then_some(idx)
                })
            }
        };

        if let Some(idx) = match_idx {
            let tab = self.panes[pane_idx].active_mut();
            tab.select_single(idx);
            let scroll_row = if matches!(view_mode, ViewMode::Grid | ViewMode::Tiles) {
                idx / cols
            } else {
                idx
            };
            tab.scroll_handle
                .scroll_to_item(scroll_row, ScrollStrategy::Center);
        }

        self._type_ahead_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1250))
                .await;
            let _ = this.update(cx, |fm, cx| {
                if fm.type_ahead_until == Some(deadline) {
                    fm.type_ahead_buf.clear();
                    fm.type_ahead_until = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if self.image_viewer.is_some() {
            self.clear_hover_tip();
            self.handle_image_viewer_key_down(event, cx);
            return;
        }

        if mods.control && !mods.alt && key == "," {
            self.address_edit = None;
            self.batch_rename = None;
            self.clear_hover_tip();
            if self.settings_modal.is_some() {
                self.save_config();
                self.settings_modal = None;
                cx.notify();
            } else {
                self.open_settings(cx);
            }
            return;
        }

        if self.settings_modal.is_some() {
            self.handle_settings_key_down(event, cx);
            return;
        }

        if self.batch_rename.is_some() {
            self.handle_batch_rename_key_down(event, cx);
            return;
        }

        if self.pending_perm_delete.is_some() {
            match key {
                "enter" => self.confirm_permanent_delete(cx),
                "escape" => {
                    self.pending_perm_delete = None;
                    cx.notify();
                }
                _ => {}
            }
            return;
        }

        if (mods.control && !mods.alt && key.eq_ignore_ascii_case("l"))
            || (mods.alt && !mods.control && key.eq_ignore_ascii_case("d"))
        {
            self.begin_address_edit(self.active_pane, cx);
            return;
        }

        if self.address_edit.is_some() {
            if mods.control && !mods.alt {
                match key.to_ascii_lowercase().as_str() {
                    "a" => {
                        if let Some(ed) = &mut self.address_edit {
                            ed.select_all = true;
                            cx.notify();
                        }
                        return;
                    }
                    "c" => {
                        if let Some(ed) = &self.address_edit {
                            cx.write_to_clipboard(ClipboardItem::new_string(ed.value.clone()));
                        }
                        return;
                    }
                    "v" => {
                        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                            let clean: String = text
                                .lines()
                                .next()
                                .unwrap_or("")
                                .chars()
                                .filter(|c| !c.is_control())
                                .collect();
                            if !clean.is_empty() {
                                if let Some(ed) = &mut self.address_edit {
                                    if ed.select_all {
                                        ed.value.clear();
                                        ed.select_all = false;
                                    }
                                    ed.value.push_str(&clean);
                                }
                                self.refresh_address_suggestions();
                                cx.notify();
                            }
                        }
                        return;
                    }
                    _ => {}
                }
            }

            match key {
                "escape" => {
                    self.address_edit = None;
                    cx.notify();
                }
                "enter" => {
                    if let Some(ed) = &mut self.address_edit {
                        if let Some(sel) = ed.selected_suggestion {
                            if let Some(picked) = ed.suggestions.get(sel).cloned() {
                                ed.value = picked;
                            }
                        }
                    }
                    self.submit_address_edit(cx);
                }
                "down" => {
                    if let Some(ed) = &mut self.address_edit {
                        if !ed.suggestions.is_empty() {
                            ed.selected_suggestion = Some(match ed.selected_suggestion {
                                None => 0,
                                Some(i) => (i + 1) % ed.suggestions.len(),
                            });
                            cx.notify();
                        }
                    }
                }
                "up" => {
                    if let Some(ed) = &mut self.address_edit {
                        if !ed.suggestions.is_empty() {
                            ed.selected_suggestion = Some(match ed.selected_suggestion {
                                None => ed.suggestions.len() - 1,
                                Some(i) => (i + ed.suggestions.len() - 1) % ed.suggestions.len(),
                            });
                            cx.notify();
                        }
                    }
                }
                "tab" => {
                    if let Some(ed) = &mut self.address_edit {
                        let pick_idx = ed.selected_suggestion.unwrap_or(0);
                        if let Some(picked) = ed.suggestions.get(pick_idx).cloned() {
                            ed.value = format!("{picked}\\");
                            ed.select_all = false;
                            ed.suggestions = Self::compute_address_suggestions(&ed.value);
                            ed.selected_suggestion = None;
                            cx.notify();
                        }
                    }
                }
                "left" | "right" => {
                    if let Some(ed) = &mut self.address_edit {
                        ed.select_all = false;
                        cx.notify();
                    }
                }
                "backspace" => {
                    if let Some(ed) = &mut self.address_edit {
                        if ed.select_all {
                            ed.value.clear();
                            ed.select_all = false;
                        } else {
                            ed.value.pop();
                        }
                    }
                    self.refresh_address_suggestions();
                    cx.notify();
                }
                _ => {
                    if !mods.control && !mods.alt && !mods.platform {
                        if let Some(ch) = &event.keystroke.key_char {
                            let clean: String = ch.chars().filter(|c| !c.is_control()).collect();
                            if !clean.is_empty() {
                                if let Some(ed) = &mut self.address_edit {
                                    if ed.select_all {
                                        ed.value.clear();
                                        ed.select_all = false;
                                    }
                                    ed.value.push_str(&clean);
                                }
                                self.refresh_address_suggestions();
                                cx.notify();
                            }
                        }
                    }
                }
            }
            return;
        }

        if self.context_menu.is_some() && key == "escape" {
            self.context_menu = None;
            cx.notify();
            return;
        }

        if self.tab_context_menu.is_some() && key == "escape" {
            self.tab_context_menu = None;
            cx.notify();
            return;
        }

        if mods.control && !mods.alt && key.eq_ignore_ascii_case("f") {
            self.context_menu = None;
            self.tab_context_menu = None;
            self.clear_hover_tip();
            self.address_edit = None;
            self.prompt = None;
            self.search_focused = true;
            cx.notify();
            return;
        }

        if mods.control && mods.shift && !mods.alt && (key == "\\" || key == "|") {
            self.toggle_split_orientation(cx);
            return;
        }

        if mods.control && !mods.alt && key == "\\" {
            self.toggle_dual_pane(cx);
            return;
        }

        if mods.control && !mods.alt && key.eq_ignore_ascii_case("p") {
            self.toggle_preview_pane(cx);
            return;
        }

        if self.prompt.is_some() {
            if mods.control && !mods.alt && key.eq_ignore_ascii_case("v") {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    if let Some(p) = &mut self.prompt {
                        p.value.push_str(&clean);
                        cx.notify();
                    }
                }
                return;
            }
            match key {
                "escape" => {
                    self.prompt = None;
                    cx.notify();
                }
                "enter" => self.submit_prompt(cx),
                "backspace" => {
                    if let Some(p) = &mut self.prompt {
                        p.value.pop();
                        cx.notify();
                    }
                }
                _ => {
                    if !mods.control && !mods.alt && !mods.platform {
                        if let Some(ch) = &event.keystroke.key_char {
                            let clean: String = ch.chars().filter(|c| !c.is_control()).collect();
                            if !clean.is_empty() {
                                if let Some(p) = &mut self.prompt {
                                    p.value.push_str(&clean);
                                    cx.notify();
                                }
                            }
                        }
                    }
                }
            }
            return;
        }

        if self.search_focused {
            if mods.control && !mods.alt && key.eq_ignore_ascii_case("v") {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty() {
                        self.search_query.push_str(&clean);
                        self.trigger_search(cx);
                    }
                }
                return;
            }
            match key {
                "escape" => {
                    if !self.search_query.is_empty() {
                        self.clear_search(cx);
                    } else {
                        self.search_focused = false;
                        cx.notify();
                    }
                }
                "enter" => {
                    self.search_focused = false;
                    let pane_idx = self.active_pane;
                    let tab = self.panes[pane_idx].active_mut();
                    if !tab.display_entries.is_empty() && tab.selected_count() == 0 {
                        tab.select_single(0);
                    }
                    cx.notify();
                }
                "down" => {
                    self.search_focused = false;
                    self.move_selection(1, false, cx);
                }
                "backspace" => {
                    self.search_query.pop();
                    self.trigger_search(cx);
                }
                _ => {
                    if !mods.control && !mods.alt && !mods.platform {
                        if let Some(ch) = &event.keystroke.key_char {
                            let clean: String = ch.chars().filter(|c| !c.is_control()).collect();
                            if !clean.is_empty() {
                                self.search_query.push_str(&clean);
                                self.trigger_search(cx);
                            }
                        }
                    }
                }
            }
            return;
        }

        if key == "escape" {
            if !self.type_ahead_buf.is_empty() {
                self.type_ahead_buf.clear();
                self.type_ahead_until = None;
                cx.notify();
                return;
            }
            if self.marquee.is_some() {
                self.marquee = None;
                cx.notify();
                return;
            }
            if !self.search_query.is_empty() {
                self.clear_search(cx);
                return;
            }
            if self.this_pc_selected.is_some() {
                self.this_pc_selected = None;
                cx.notify();
                return;
            }
            if !self.recycle_selected.is_empty() {
                self.recycle_selected.clear();
                self.recycle_anchor = None;
                cx.notify();
                return;
            }
            if self.active_tab().selected_count() > 0 {
                let p = self.active_pane;
                self.panes[p].active_mut().clear_selection();
                cx.notify();
                return;
            }
        }

        if key == "tab" && self.dual_pane && !mods.control && !mods.alt {
            self.switch_active_pane(1 - self.active_pane, cx);
            return;
        }

        if mods.control && mods.shift && key.eq_ignore_ascii_case("n") {
            self.open_new_folder_prompt(cx);
            return;
        }
        if mods.control && mods.shift && key.eq_ignore_ascii_case("t") {
            self.undo_close_tab(cx);
            return;
        }
        if mods.control && !mods.alt {
            match key.to_ascii_lowercase().as_str() {
                "1" => {
                    self.set_view_layout(ViewMode::Details, false, cx);
                    return;
                }
                "2" => {
                    self.set_view_layout(ViewMode::Details, true, cx);
                    return;
                }
                "3" => {
                    self.set_view_layout(ViewMode::Grid, false, cx);
                    return;
                }
                "4" => {
                    self.set_view_layout(ViewMode::Tiles, false, cx);
                    return;
                }
                "a" => {
                    if is_recycle_bin(&self.active_tab().current_path) {
                        self.recycle_selected = (0..self.recycle_items.len()).collect();
                    } else {
                        let p = self.active_pane;
                        self.panes[p].active_mut().select_all();
                    }
                    cx.notify();
                    return;
                }
                "c" => {
                    self.stage_clipboard(ClipboardOp::Copy, cx);
                    return;
                }
                "x" => {
                    self.stage_clipboard(ClipboardOp::Cut, cx);
                    return;
                }
                "v" => {
                    self.paste_clipboard(cx);
                    return;
                }
                "t" => {
                    let p = self.active_pane;
                    let path = self.panes[p].active().current_path.clone();
                    self.open_new_tab(p, path, cx);
                    return;
                }
                "w" => {
                    let p = self.active_pane;
                    let t = self.panes[p].active_tab;
                    self.close_tab(p, t, cx);
                    return;
                }
                "d" => {
                    let path = self.active_tab().current_path.clone();
                    self.toggle_favorite(path, cx);
                    return;
                }
                _ => {}
            }
        }

        if mods.alt && !mods.control {
            let p = self.active_pane;
            match key {
                "left" => {
                    self.go_back(p, cx);
                    return;
                }
                "right" => {
                    self.go_forward(p, cx);
                    return;
                }
                "up" => {
                    self.go_up(p, cx);
                    return;
                }
                "enter" => {
                    self.open_properties(false);
                    return;
                }
                _ => {}
            }
        }

        let p = self.active_pane;
        let grid_step = if matches!(self.view_mode, ViewMode::Grid | ViewMode::Tiles) {
            self.panes[p].last_grid_cols.max(1) as isize
        } else {
            1
        };

        match key {
            "down" => self.move_selection(grid_step, mods.shift, cx),
            "up" => self.move_selection(-grid_step, mods.shift, cx),
            "right" if matches!(self.view_mode, ViewMode::Grid | ViewMode::Tiles) => {
                self.move_selection(1, mods.shift, cx)
            }
            "left" if matches!(self.view_mode, ViewMode::Grid | ViewMode::Tiles) => {
                self.move_selection(-1, mods.shift, cx)
            }
            "enter" => self.open_selected(cx),
            "backspace" => {
                self.type_ahead_buf.clear();
                self.type_ahead_until = None;
                self.go_up(p, cx);
            }
            "f2" => self.open_rename_prompt(cx),
            "f5" => self.refresh_current(cx),
            "delete" if mods.shift => self.request_permanent_delete(cx),
            "delete" => self.delete_selected(cx),
            "space" if self.checkbox_mode => {
                if let Some(cur) = self.panes[p].active().cursor_index {
                    self.panes[p].active_mut().toggle_select(cur);
                    cx.notify();
                }
            }
            _ => {
                if !mods.control && !mods.alt && !mods.platform {
                    if let Some(ch) = &event.keystroke.key_char {
                        if !is_this_pc(&self.active_tab().current_path)
                            && !is_recycle_bin(&self.active_tab().current_path)
                        {
                            let clean: String = ch.chars().filter(|c| !c.is_control()).collect();
                            if !clean.is_empty() && !(self.checkbox_mode && clean == " ") {
                                self.handle_type_ahead(&clean, cx);
                            }
                        }
                    }
                }
            }
        }
    }
    fn render_context_menu(
        &self,
        menu: &ContextMenuState,
        th: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_dark = th.bg.r < 0.5;
        let ic_copy = if is_dark { rgb(0x38BDF8) } else { rgb(0x0284C7) };
        let ic_cut = if is_dark { rgb(0xF59E0B) } else { rgb(0xD97706) };
        let ic_paste = if is_dark { rgb(0x34D399) } else { rgb(0x059669) };
        let ic_rename = if is_dark { rgb(0xA78BFA) } else { rgb(0x7C3AED) };
        let ic_folder = if is_dark { rgb(0xF5B942) } else { rgb(0xD97706) };
        let ic_delete = if is_dark { rgb(0xF87171) } else { rgb(0xDC2626) };
        let ic_props = if is_dark { rgb(0x60A5FA) } else { rgb(0x2563EB) };
        let ic_term = if is_dark { rgb(0x4ADE80) } else { rgb(0x16A34A) };

        let pane_idx = menu.pane_idx;
        let dual_pane = self.dual_pane;
        let has_clipboard =
            self.clipboard.is_some() || clipboard_win32::has_files_on_clipboard();
        let tab = self.panes[pane_idx].active();
        let folder_path = tab.current_path.clone();

        let target_info = if let Some(ref p) = menu.target_path_override {
            Some((p.clone(), menu.target_is_dir_override, true))
        } else {
            menu.target_idx.and_then(|idx| {
                let entry = tab.display_entries.get(idx)?;
                let full = Self::entry_full_path(&tab.current_path, entry);
                Some((full, entry.is_dir, false))
            })
        };

        let sel_count = if menu.target_path_override.is_some() {
            1
        } else {
            tab.selected_count().max(1)
        };

        let vp = window.viewport_size();
        let menu_w = 258.0f32;
        let est_h = if let Some((ref p, _, is_ov)) = target_info {
            if is_drive_root(p) || is_ov {
                260.0
            } else {
                550.0
            }
        } else {
            285.0
        };
        let left = menu
            .x
            .clamp(8.0, (f32::from(vp.width) - menu_w - 8.0).max(8.0));
        let top = menu
            .y
            .clamp(8.0, (f32::from(vp.height) - est_h - 8.0).max(8.0));

        let sep = || div().my(px(4.0)).h(px(1.0)).w_full().bg(th.border);

        let mut card = div()
            .id("ctx-menu-card")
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
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        if let Some((target_path, target_is_dir, is_override)) = target_info {
            let is_drive = is_drive_root(&target_path);

            if is_drive || is_override {
                let open_p = target_path.clone();
                let tab_p = target_path.clone();
                let fav_p = target_path.clone();
                let term_p = target_path.clone();
                let copy_p = target_path.clone();
                let shell_p = target_path.clone();
                let props_p = target_path.clone();
                let already_fav = self.is_favorite(&target_path);

                card = card
                    .child(
                        div()
                            .id("ctx-ov-open")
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
                                this.context_menu = None;
                                this.navigate_pane(pane_idx, open_p.clone(), true, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(
                                        if is_drive {
                                            icons::DRIVE
                                        } else {
                                            icons::FOLDER_OPEN
                                        },
                                        12.0,
                                        if is_drive { ic_props } else { ic_folder },
                                    ))
                                    .child(if is_drive { "Open Drive" } else { "Open Folder" }),
                            )
                            .child(div().text_color(th.text_muted).child("Enter")),
                    )
                    .child(
                        div()
                            .id("ctx-ov-tab")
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
                                this.context_menu = None;
                                this.open_new_tab(pane_idx, tab_p.clone(), cx);
                            }))
                            .child(icons::glyph(icons::FOLDER, 12.0, ic_folder))
                            .child("Open in New Tab"),
                    )
                    .child(
                        div()
                            .id("ctx-ov-fav")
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
                                this.context_menu = None;
                                this.toggle_favorite(fav_p.clone(), cx);
                            }))
                            .child(icons::glyph(
                                if already_fav {
                                    icons::STAR_SOLID
                                } else {
                                    icons::STAR_OUTLINE
                                },
                                12.0,
                                ic_folder,
                            ))
                            .child(if already_fav {
                                "Unpin from Favorites"
                            } else {
                                "Pin to Favorites"
                            }),
                    )
                    .child(sep())
                    .child(
                        div()
                            .id("ctx-ov-term")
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
                                this.context_menu = None;
                                let dir = term_p.clone();
                                std::thread::spawn(move || {
                                    ops_win32::open_in_terminal(&dir);
                                });
                                cx.notify();
                            }))
                            .child(icons::glyph(icons::TERMINAL, 12.0, ic_term))
                            .child("Open in Terminal"),
                    )
                    .child(
                        div()
                            .id("ctx-ov-copy-path")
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
                                this.context_menu = None;
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_p.clone()));
                                this.status_notice = Some("Copied path to clipboard".to_string());
                                cx.notify();
                            }))
                            .child(icons::glyph(icons::COPY, 12.0, ic_copy))
                            .child("Copy Path"),
                    )
                    .child(sep())
                    .child(
                        div()
                            .id("ctx-ov-winmenu")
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
                                this.context_menu = None;
                                shell_menu_win32::show_windows_context_menu(&shell_p, is_dark);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::MORE_MENU, 12.0, th.accent_bg))
                                    .child("Windows Shell Menu…"),
                            )
                            .child(div().text_color(th.text_muted).child("Shift+RClick")),
                    )
                    .child(
                        div()
                            .id("ctx-ov-props")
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
                                this.context_menu = None;
                                let p = props_p.clone();
                                std::thread::spawn(move || {
                                    ops_win32::show_properties(&p);
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::PROPS, 12.0, ic_props))
                                    .child("Properties"),
                            )
                            .child(div().text_color(th.text_muted).child("Alt+Enter")),
                    );
            } else {
                let open_label = if target_is_dir { "Open Folder" } else { "Open" };
                let is_single_archive = sel_count == 1
                    && !target_is_dir
                    && archive_ops::is_supported_archive(&target_path);
                let is_single_wallpaper = sel_count == 1
                    && !target_is_dir
                    && ops_win32::is_wallpaper_image(&target_path);

                card = card.child(
                    div()
                        .id("ctx-open")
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
                            this.context_menu = None;
                            this.open_selected(cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(icons::glyph(
                                    if target_is_dir {
                                        icons::FOLDER_OPEN
                                    } else {
                                        icons::ARROW_RIGHT
                                    },
                                    12.0,
                                    if target_is_dir { ic_folder } else { ic_props },
                                ))
                                .child(open_label),
                        )
                        .child(div().text_color(th.text_muted).child("Enter")),
                );

                if !target_is_dir && sel_count == 1 {
                    let open_with_p = target_path.clone();
                    card = card.child(
                        div()
                            .id("ctx-open-with")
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
                                this.context_menu = None;
                                shell_menu_win32::show_open_with_dialog(&open_with_p);
                                cx.notify();
                            }))
                            .child(icons::glyph(icons::OPEN_WITH, 12.0, ic_copy))
                            .child("Open With…"),
                    );
                }

                if is_single_wallpaper {
                    let wp_p = target_path.clone();
                    card = card.child(
                        div()
                            .id("ctx-wallpaper")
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
                                this.context_menu = None;
                                this.set_wallpaper_target(wp_p.clone(), cx);
                            }))
                            .child(icons::glyph(icons::WALLPAPER, 12.0, ic_props))
                            .child("Set as Desktop Wallpaper"),
                    );
                }

                if target_is_dir {
                    let new_tab_path = target_path.clone();
                    let fav_path = target_path.clone();
                    let already_fav = self.is_favorite(&target_path);

                    card = card
                        .child(
                            div()
                                .id("ctx-open-tab")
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
                                    this.context_menu = None;
                                    this.open_new_tab(pane_idx, new_tab_path.clone(), cx);
                                }))
                                .child(icons::glyph(icons::FOLDER, 12.0, ic_folder))
                                .child("Open in New Tab"),
                        )
                        .child(
                            div()
                                .id("ctx-fav-toggle")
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
                                    this.context_menu = None;
                                    this.toggle_favorite(fav_path.clone(), cx);
                                }))
                                .child(icons::glyph(
                                    if already_fav {
                                        icons::STAR_SOLID
                                    } else {
                                        icons::STAR_OUTLINE
                                    },
                                    12.0,
                                    ic_folder,
                                ))
                                .child(if already_fav {
                                    "Unpin from Favorites"
                                } else {
                                    "Pin to Favorites"
                                }),
                        );
                }

                card = card
                    .child(sep())
                    .child(
                        div()
                            .id("ctx-copy")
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
                                this.context_menu = None;
                                this.stage_clipboard(ClipboardOp::Copy, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::COPY, 12.0, ic_copy))
                                    .child(if sel_count > 1 {
                                        format!("Copy ({sel_count} items)")
                                    } else {
                                        "Copy".to_string()
                                    }),
                            )
                            .child(div().text_color(th.text_muted).child("Ctrl+C")),
                    )
                    .child(
                        div()
                            .id("ctx-cut")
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
                                this.context_menu = None;
                                this.stage_clipboard(ClipboardOp::Cut, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::CUT, 12.0, ic_cut))
                                    .child(if sel_count > 1 {
                                        format!("Cut ({sel_count} items)")
                                    } else {
                                        "Cut".to_string()
                                    }),
                            )
                            .child(div().text_color(th.text_muted).child("Ctrl+X")),
                    );

                if has_clipboard {
                    card = card.child(
                        div()
                            .id("ctx-paste")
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
                                this.context_menu = None;
                                this.paste_clipboard(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::PASTE, 12.0, ic_paste))
                                    .child("Paste Here"),
                            )
                            .child(div().text_color(th.text_muted).child("Ctrl+V")),
                    );
                }

                if dual_pane {
                    card = card
                        .child(
                            div()
                                .id("ctx-copy-other")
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
                                    this.context_menu = None;
                                    this.transfer_to_other_pane(ClipboardOp::Copy, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(icons::glyph(icons::COPY, 12.0, ic_copy))
                                        .child("Copy to Other Pane"),
                                )
                                .child(icons::glyph(icons::ARROW_RIGHT, 11.0, th.text_muted)),
                        )
                        .child(
                            div()
                                .id("ctx-move-other")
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
                                    this.context_menu = None;
                                    this.transfer_to_other_pane(ClipboardOp::Cut, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(icons::glyph(icons::CUT, 12.0, ic_cut))
                                        .child("Move to Other Pane"),
                                )
                                .child(icons::glyph(icons::ARROW_RIGHT, 11.0, th.text_muted)),
                        );
                }

                card = card.child(sep());
                if is_single_archive {
                    let zip_here = target_path.clone();
                    let zip_sub = target_path.clone();
                    let sub_label = Path::new(&target_path)
                        .file_stem()
                        .map(|s| format!("Extract to {}\\", s.to_string_lossy()))
                        .unwrap_or_else(|| "Extract to Subfolder".to_string());

                    card = card
                        .child(
                            div()
                                .id("ctx-extract-here")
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
                                    this.context_menu = None;
                                    this.extract_zip_target(zip_here.clone(), false, cx);
                                }))
                                .child(icons::glyph(icons::ARCHIVE, 12.0, ic_folder))
                                .child("Extract Here"),
                        )
                        .child(
                            div()
                                .id("ctx-extract-sub")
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
                                    this.context_menu = None;
                                    this.extract_zip_target(zip_sub.clone(), true, cx);
                                }))
                                .child(icons::glyph(icons::ARCHIVE, 12.0, ic_folder))
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(sub_label),
                                ),
                        );
                }

                let shell_p = target_path.clone();

                card = card
                    .child(
                        div()
                            .id("ctx-zip")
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                this.compress_selected_to_zip(cx);
                            }))
                            .child(icons::glyph(icons::ARCHIVE, 12.0, ic_folder))
                            .child(if sel_count > 1 {
                                format!("Compress {sel_count} Items to ZIP")
                            } else {
                                "Compress to ZIP".to_string()
                            }),
                    )
                    .child(sep())
                    .child(
                        div()
                            .id("ctx-copy-path")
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                this.copy_selected_paths_to_clipboard(cx);
                            }))
                            .child(icons::glyph(icons::COPY, 12.0, ic_copy))
                            .child(if sel_count > 1 {
                                format!("Copy {sel_count} Paths")
                            } else {
                                "Copy Path".to_string()
                            }),
                    )
                    .child(
                        div()
                            .id("ctx-terminal")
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                this.open_terminal_for_selection(false);
                                cx.notify();
                            }))
                            .child(icons::glyph(icons::TERMINAL, 12.0, ic_term))
                            .child("Open in Terminal"),
                    )
                    .child(
                        div()
                            .id("ctx-rename")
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
                                this.context_menu = None;
                                this.open_rename_prompt(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::RENAME, 12.0, ic_rename))
                                    .child(if sel_count > 1 {
                                        format!("Batch Rename ({sel_count} items)")
                                    } else {
                                        "Rename".to_string()
                                    }),
                            )
                            .child(div().text_color(th.text_muted).child("F2")),
                    )
                    .child(
                        div()
                            .id("ctx-delete")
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
                                this.context_menu = None;
                                this.delete_selected(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::DELETE, 12.0, ic_delete))
                                    .child(if sel_count > 1 {
                                        format!("Delete {sel_count} Items")
                                    } else {
                                        "Delete to Recycle Bin".to_string()
                                    }),
                            )
                            .child(div().text_color(th.text_muted).child("Del")),
                    )
                    .child(
                        div()
                            .id("ctx-perm-delete")
                            .mx(px(4.0))
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_color(ic_delete)
                            .hover(move |s| s.bg(th.row_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_permanent_delete(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::DELETE, 12.0, ic_delete))
                                    .child("Delete Permanently"),
                            )
                            .child(div().text_color(th.text_muted).child("Shift+Del")),
                    )
                    .child(sep())
                    .child(
                        div()
                            .id("ctx-win-shell")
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
                                this.context_menu = None;
                                shell_menu_win32::show_windows_context_menu(&shell_p, is_dark);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::MORE_MENU, 12.0, th.accent_bg))
                                    .child("Windows Shell Menu…"),
                            )
                            .child(div().text_color(th.text_muted).child("Shift+RClick")),
                    )
                    .child(
                        div()
                            .id("ctx-props")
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
                                this.context_menu = None;
                                this.open_properties(false);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icons::glyph(icons::PROPS, 12.0, ic_props))
                                    .child("Properties"),
                            )
                            .child(div().text_color(th.text_muted).child("Alt+Enter")),
                    );
            }
        } else {
            let bg_already_fav = self.is_favorite(&folder_path);
            let bg_fav_path = folder_path.clone();
            let bg_shell_path = folder_path.clone();

            card = card
                .child(
                    div()
                        .id("ctx-bg-paste")
                        .mx(px(4.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_color(if has_clipboard {
                            th.text
                        } else {
                            th.text_disabled
                        })
                        .hover(move |s| s.bg(th.row_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.context_menu = None;
                            this.paste_clipboard(cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(icons::glyph(
                                    icons::PASTE,
                                    12.0,
                                    if has_clipboard {
                                        ic_paste
                                    } else {
                                        th.text_disabled
                                    },
                                ))
                                .child("Paste"),
                        )
                        .child(div().text_color(th.text_muted).child("Ctrl+V")),
                )
                .child(
                    div()
                        .id("ctx-bg-new-folder")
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
                            this.context_menu = None;
                            this.open_new_folder_prompt(cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(icons::glyph(icons::NEW_FOLDER, 12.0, ic_folder))
                                .child("New Folder"),
                        )
                        .child(div().text_color(th.text_muted).child("Ctrl+Shift+N")),
                )
                .child(
                    div()
                        .id("ctx-bg-fav-toggle")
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
                            this.context_menu = None;
                            this.toggle_favorite(bg_fav_path.clone(), cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(icons::glyph(
                                    if bg_already_fav {
                                        icons::STAR_SOLID
                                    } else {
                                        icons::STAR_OUTLINE
                                    },
                                    12.0,
                                    ic_folder,
                                ))
                                .child(if bg_already_fav {
                                    "Unpin This Folder"
                                } else {
                                    "Pin This Folder"
                                }),
                        )
                        .child(div().text_color(th.text_muted).child("Ctrl+D")),
                )
                .child(
                    div()
                        .id("ctx-bg-terminal")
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.context_menu = None;
                            this.open_terminal_for_selection(true);
                            cx.notify();
                        }))
                        .child(icons::glyph(icons::TERMINAL, 12.0, ic_term))
                        .child("Open in Terminal"),
                )
                .child(sep())
                .child(
                    div()
                        .id("ctx-bg-select-all")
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
                            this.context_menu = None;
                            this.panes[pane_idx].active_mut().select_all();
                            cx.notify();
                        }))
                        .child("Select All")
                        .child(div().text_color(th.text_muted).child("Ctrl+A")),
                )
                .child(
                    div()
                        .id("ctx-bg-refresh")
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
                            this.context_menu = None;
                            this.refresh_current(cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(icons::glyph(icons::REFRESH, 12.0, ic_copy))
                                .child("Refresh"),
                        )
                        .child(div().text_color(th.text_muted).child("F5")),
                )
                .child(sep())
                .child(
                    div()
                        .id("ctx-bg-win-shell")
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
                            this.context_menu = None;
                            shell_menu_win32::show_windows_context_menu(&bg_shell_path, is_dark);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(icons::glyph(icons::MORE_MENU, 12.0, th.accent_bg))
                                .child("Windows Shell Menu…"),
                        )
                        .child(div().text_color(th.text_muted).child("Shift+RClick")),
                )
                .child(
                    div()
                        .id("ctx-bg-props")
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.context_menu = None;
                            this.open_properties(true);
                            cx.notify();
                        }))
                        .child(icons::glyph(icons::PROPS, 12.0, ic_props))
                        .child("Folder Properties"),
                );
        }

        div()
            .id("ctx-backdrop")
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                }),
            )
            .child(card)
    }

    fn render_pane(
        &mut self,
        pane_idx: usize,
        th: Theme,
        pane_left: f32,
        pane_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_dark = th.bg.r < 0.5;
        let is_active_pane = self.active_pane == pane_idx;
        let dual_pane = self.dual_pane;
        let split_horizontal = self.split_horizontal;
        let tab_bar_bottom = self.tab_bar_bottom;
        let checkbox_mode = self.checkbox_mode;
        let row_stripes = self.row_stripes;
        let grid_lines = self.grid_lines;
        let fs_val = self.font_size as f32;
        let fs_sm = (fs_val - 1.0).max(10.0);
        let global_search_active = self.is_pane_global_search(pane_idx);
        let editing_addr = self
            .address_edit
            .as_ref()
            .filter(|e| e.pane_idx == pane_idx)
            .cloned();

        let active_tab_idx = self.panes[pane_idx].active_tab;
        let tab_count = self.panes[pane_idx].tabs.len();
        let raw_tabs: Vec<(usize, String, String, Option<u32>, bool)> = self.panes[pane_idx]
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| (i, t.title(), t.current_path.clone(), t.tab_color, t.locked))
            .collect();
        let tab_headers: Vec<(usize, String, String, Option<Arc<Image>>, Option<u32>, bool)> =
            raw_tabs
                .into_iter()
                .map(|(i, title, path, color, locked)| {
                    let icon = if path.is_empty() {
                        None
                    } else {
                        self.get_or_request_thumb(&path, 32, true)
                    };
                    (i, title, path, icon, color, locked)
                })
                .collect();

        let pc_crumb_icon = self.get_or_request_thumb(THIS_PC_PATH, 32, true);
        let rb_crumb_icon = self.get_or_request_thumb(RECYCLE_BIN_PATH, 32, true);

        let tab = self.panes[pane_idx].active();
        let active_tab_id = tab.id;
        let scroll_handle = tab.scroll_handle.clone();
        let count = tab.display_entries.len();
        let all_selected = count > 0 && tab.selected_count() == count;
        let can_back = !tab.back_stack.is_empty();
        let can_forward = !tab.forward_stack.is_empty();
        let can_up = parent_path(&tab.current_path).is_some();
        let current_path = tab.current_path.clone();
        let on_this_pc = is_this_pc(&current_path) && !global_search_active;
        let on_recycle_bin = is_recycle_bin(&current_path) && !global_search_active;
        let breadcrumbs = breadcrumb_segments(&current_path);
        let name_hdr = tab.sort_label(SortField::Name, "NAME");
        let type_hdr = if global_search_active {
            "LOCATION".to_string()
        } else {
            tab.sort_label(SortField::Type, "TYPE")
        };
        let mod_hdr = tab.sort_label(SortField::Modified, "MODIFIED");
        let size_hdr = tab.sort_label(SortField::Size, "SIZE");

        let view_mode = self.view_mode;
        let details_thumbs = self.details_thumbs;
        let thumb_size = self.thumb_size;
        let (grid_cols, tile_w, box_h, _) = grid_row_layout(thumb_size, pane_width);
        let label_line_h = (fs_val + 3.0).round().max(15.0);
        let label_h = (label_line_h * 2.0 + 2.0).round().max(32.0);
        let grid_row_h = box_h + label_h + 42.0;
        let box_w = (tile_w - 14.0).max(48.0);
        let thumb_req = thumb_bucket(thumb_size);
        let grid_rows = count.div_ceil(grid_cols);

        let (tiles_cols, tiles_w, _) = tiles_row_layout(pane_width);
        let tiles_card_h = (fs_val * 3.0 + 28.0).round().max(64.0);
        let tiles_row_h = tiles_card_h + 10.0;
        let tiles_rows = count.div_ceil(tiles_cols);

        match view_mode {
            ViewMode::Grid => self.panes[pane_idx].last_grid_cols = grid_cols,
            ViewMode::Tiles => self.panes[pane_idx].last_grid_cols = tiles_cols,
            ViewMode::Details => {}
        }

        let type_col_w = if global_search_active {
            210.0
        } else if dual_pane && !split_horizontal {
            86.0
        } else {
            110.0
        };

        let id_base = pane_idx * 100_000;

        let address_bar_el = if let Some(ed) = editing_addr {
            let display_val = if ed.select_all {
                ed.value.clone()
            } else {
                format!("{}|", ed.value)
            };
            div()
                .ml(px(4.0))
                .flex_grow(1.0)
                .min_w(px(0.0))
                .px(px(6.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .bg(th.bg)
                .border_1()
                .border_color(th.accent_bg)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .overflow_hidden()
                .child(
                    div()
                        .flex_grow(1.0)
                        .min_w(px(0.0))
                        .px(px(4.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .bg(if ed.select_all { th.accent_bg } else { th.bg })
                        .text_color(if ed.select_all { th.accent_fg } else { th.text })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_xs()
                        .child(display_val),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .id(("addr-go", pane_idx))
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(th.accent_bg)
                                .text_color(th.accent_fg)
                                .text_xs()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.submit_address_edit(cx);
                                }))
                                .child("Go"),
                        )
                        .child(
                            div()
                                .id(("addr-cancel", pane_idx))
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(th.text_muted)
                                .hover(move |s| s.bg(th.row_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.address_edit = None;
                                    cx.notify();
                                }))
                                .child("×"),
                        ),
                )
        } else {
            div()
                .ml(px(4.0))
                .flex_grow(1.0)
                .min_w(px(0.0))
                .px(px(8.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .bg(th.input_bg)
                .border_1()
                .border_color(if dual_pane && is_active_pane {
                    th.accent_bg
                } else {
                    th.border
                })
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .overflow_hidden()
                .children(breadcrumbs.into_iter().enumerate().map(|(i, (label, full))| {
                    let target = full.clone();
                    let is_root_pc = i == 0 && is_this_pc(&target);
                    let is_rb_crumb = is_recycle_bin(&target);
                    let mut crumb = div()
                        .id(("crumb", id_base + i))
                        .flex_shrink_0()
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .text_xs()
                        .hover(move |s| s.bg(th.row_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.switch_active_pane(pane_idx, cx);
                            this.navigate_pane(pane_idx, target.clone(), true, cx);
                        }));

                    if is_root_pc {
                        crumb = crumb.child(small_shell_icon(
                            pc_crumb_icon.clone(),
                            14.0,
                            icons::THIS_PC,
                            th.file_badge_fg,
                        ));
                    } else if is_rb_crumb {
                        crumb = crumb.child(small_shell_icon(
                            rb_crumb_icon.clone(),
                            14.0,
                            icons::DELETE,
                            th.text_muted,
                        ));
                    }
                    crumb.child(if i == 0 {
                        label
                    } else {
                        format!("› {label}")
                    })
                }))
                .child(
                    div()
                        .id(("addr-click-edit", pane_idx))
                        .flex_grow(1.0)
                        .min_w(px(24.0))
                        .h_full()
                        .cursor_text()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.begin_address_edit(pane_idx, cx);
                        })),
                )
        };

        let sub_header = if on_this_pc || on_recycle_bin {
            div().h(px(0.0)).into_any_element()
        } else if view_mode == ViewMode::Details {
            div()
                .h(px(28.0))
                .flex_shrink_0()
                .w_full()
                .px(px(12.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .bg(th.header_bg)
                .border_b_1()
                .border_color(th.border)
                .text_xs()
                .text_color(th.text_muted)
                .when(checkbox_mode, |el| {
                    el.child(
                        div()
                            .id(("hdr-chk-all", pane_idx))
                            .w(px(18.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let tab = this.panes[pane_idx].active_mut();
                                let n = tab.display_entries.len();
                                if n > 0 && tab.selected_count() == n {
                                    tab.clear_selection();
                                } else {
                                    tab.select_all();
                                }
                                cx.notify();
                            }))
                            .child(icons::glyph(
                                if all_selected {
                                    icons::CHECKBOX_ON
                                } else {
                                    icons::CHECKBOX_OFF
                                },
                                13.0,
                                if all_selected {
                                    th.accent_bg
                                } else {
                                    th.text_muted
                                },
                            )),
                    )
                })
                .child(
                    div()
                        .id(("hdr-name", pane_idx))
                        .flex_grow(1.0)
                        .min_w(px(0.0))
                        .cursor_pointer()
                        .hover(move |s| s.text_color(th.text))
                        .when(grid_lines, |el| el.border_r_1().border_color(th.border))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_sort(pane_idx, SortField::Name, cx);
                        }))
                        .child(name_hdr.clone()),
                )
                .child(
                    div()
                        .id(("hdr-type", pane_idx))
                        .w(px(type_col_w))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| s.text_color(th.text))
                        .when(grid_lines, |el| el.border_r_1().border_color(th.border))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_sort(pane_idx, SortField::Type, cx);
                        }))
                        .child(type_hdr),
                )
                .child(
                    div()
                        .id(("hdr-mod", pane_idx))
                        .w(px(124.0))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| s.text_color(th.text))
                        .when(grid_lines, |el| el.border_r_1().border_color(th.border))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_sort(pane_idx, SortField::Modified, cx);
                        }))
                        .child(mod_hdr.clone()),
                )
                .child(
                    div()
                        .id(("hdr-size", pane_idx))
                        .w(px(82.0))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
                        .cursor_pointer()
                        .hover(move |s| s.text_color(th.text))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_sort(pane_idx, SortField::Size, cx);
                        }))
                        .child(size_hdr.clone()),
                )
                .into_any_element()
        } else if view_mode == ViewMode::Tiles {
            div()
                .h(px(28.0))
                .flex_shrink_0()
                .w_full()
                .px(px(12.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .bg(th.header_bg)
                .border_b_1()
                .border_color(th.border)
                .text_xs()
                .text_color(th.text_muted)
                .child("TILES")
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .id(("tiles-sort-name", pane_idx))
                                .cursor_pointer()
                                .hover(move |s| s.text_color(th.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(pane_idx, SortField::Name, cx);
                                }))
                                .child(name_hdr),
                        )
                        .child(
                            div()
                                .id(("tiles-sort-type", pane_idx))
                                .cursor_pointer()
                                .hover(move |s| s.text_color(th.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(pane_idx, SortField::Type, cx);
                                }))
                                .child(type_hdr),
                        )
                        .child(
                            div()
                                .id(("tiles-sort-mod", pane_idx))
                                .cursor_pointer()
                                .hover(move |s| s.text_color(th.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(pane_idx, SortField::Modified, cx);
                                }))
                                .child(mod_hdr),
                        )
                        .child(
                            div()
                                .id(("tiles-sort-size", pane_idx))
                                .cursor_pointer()
                                .hover(move |s| s.text_color(th.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(pane_idx, SortField::Size, cx);
                                }))
                                .child(size_hdr),
                        ),
                )
                .into_any_element()
        } else {
            let show_presets = pane_width >= 680.0;
            let fill_pct =
                ((thumb_size.saturating_sub(48)) as f32 / (320.0 - 48.0)).clamp(0.0, 1.0);
            let slider_w = if pane_width < 480.0 { 104.0f32 } else { 140.0f32 };
            let track_left = pane_left + 12.0 + 84.0 + 8.0;
            let knob_x = (fill_pct * (slider_w - 12.0)).clamp(0.0, slider_w - 12.0);

            div()
                .h(px(34.0))
                .flex_shrink_0()
                .w_full()
                .px(px(12.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .bg(th.header_bg)
                .border_b_1()
                .border_color(th.border)
                .text_xs()
                .text_color(th.text_muted)
                .overflow_hidden()
                .child(
                    div()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(84.0))
                                .flex_shrink_0()
                                .text_color(th.text_muted)
                                .child("Thumbnail size"),
                        )
                        .child(
                            div()
                                .id(("thumb-slider", pane_idx))
                                .relative()
                                .w(px(slider_w))
                                .h(px(20.0))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        window.focus(&this.focus_handle, cx);
                                        if event.click_count == 2 {
                                            this.thumb_size = 128;
                                            this.active_drag = None;
                                            this.reset_pending_thumbs();
                                            this.save_config();
                                        } else {
                                            let mx = f32::from(event.position.x);
                                            let frac =
                                                ((mx - track_left) / slider_w).clamp(0.0, 1.0);
                                            let next_sz =
                                                (48.0 + frac * (320.0 - 48.0)).round() as u32;
                                            let old_b = thumb_bucket(this.thumb_size);
                                            let new_b = thumb_bucket(next_sz);
                                            this.thumb_size = next_sz;
                                            if old_b != new_b {
                                                this.reset_pending_thumbs();
                                            }
                                            this.active_drag = Some(DragDivider::ThumbSlider {
                                                track_left,
                                                track_w: slider_w,
                                            });
                                        }
                                        cx.notify();
                                    }),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(0.0))
                                        .top(px(8.0))
                                        .w(px(slider_w))
                                        .h(px(4.0))
                                        .rounded(px(2.0))
                                        .bg(th.border),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(0.0))
                                        .top(px(8.0))
                                        .w(px(knob_x + 6.0))
                                        .h(px(4.0))
                                        .rounded(px(2.0))
                                        .bg(th.accent_bg),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(knob_x))
                                        .top(px(3.0))
                                        .w(px(12.0))
                                        .h(px(14.0))
                                        .rounded(px(4.0))
                                        .bg(th.accent_bg)
                                        .border_1()
                                        .border_color(th.text),
                                ),
                        )
                        .child(
                            div()
                                .w(px(36.0))
                                .flex_shrink_0()
                                .text_color(th.text)
                                .child(format!("{thumb_size}px")),
                        )
                        .when(show_presets, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .children([64u32, 128, 192, 256, 320].into_iter().map(
                                        |sz| {
                                            let active = thumb_size == sz;
                                            div()
                                                .id(("thumb-sz", id_base + sz as usize))
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded(px(4.0))
                                                .cursor_pointer()
                                                .bg(if active {
                                                    th.accent_bg
                                                } else {
                                                    th.header_bg
                                                })
                                                .text_color(if active {
                                                    th.accent_fg
                                                } else {
                                                    th.text_muted
                                                })
                                                .hover(move |s| {
                                                    if active {
                                                        s
                                                    } else {
                                                        s.bg(th.row_hover).text_color(th.text)
                                                    }
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if this.thumb_size != sz {
                                                        this.thumb_size = sz;
                                                        this.reset_pending_thumbs();
                                                        this.save_config();
                                                        cx.notify();
                                                    }
                                                }))
                                                .child(format!("{sz}px"))
                                        },
                                    )),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id(("grid-sort-name", pane_idx))
                                .cursor_pointer()
                                .hover(move |s| s.text_color(th.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(pane_idx, SortField::Name, cx);
                                }))
                                .child(name_hdr),
                        )
                        .when(pane_width >= 520.0, |el| {
                            el.child(
                                div()
                                    .id(("grid-sort-mod", pane_idx))
                                    .cursor_pointer()
                                    .hover(move |s| s.text_color(th.text))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_sort(pane_idx, SortField::Modified, cx);
                                    }))
                                    .child(mod_hdr),
                            )
                        })
                        .child(
                            div()
                                .id(("grid-sort-size", pane_idx))
                                .cursor_pointer()
                                .hover(move |s| s.text_color(th.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(pane_idx, SortField::Size, cx);
                                }))
                                .child(size_hdr),
                        ),
                )
                .into_any_element()
        };

        let viewport_body = if on_this_pc {
            self.render_this_pc_view(pane_idx, th, cx).into_any_element()
        } else if on_recycle_bin {
            self.render_recycle_bin_view(pane_idx, th, pane_width, cx)
                .into_any_element()
        } else if view_mode == ViewMode::Details {
            let row_h = if details_thumbs {
                62.0
            } else {
                (fs_val + 18.0).round().max(30.0)
            };
            let row_thumb_req = if details_thumbs { 128 } else { 32 };
            let icon_only = !details_thumbs;
            let stripe_bg =
                blend_rgba(th.bg, th.row_hover, if is_dark { 0.36 } else { 0.56 });

            uniform_list(
                SharedString::from(format!(
                    "details-{pane_idx}-{active_tab_id}-{details_thumbs}-{checkbox_mode}-{row_stripes}-{grid_lines}-{fs_val}"
                )),
                count,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    let base_path = this.panes[pane_idx].active().current_path.clone();
                    let mut items = Vec::with_capacity(range.len());

                    for ix in range {
                        let (
                            name,
                            shown_name,
                            parent_override,
                            ext,
                            size,
                            size_known,
                            is_dir,
                            is_hidden,
                            modified_label,
                            is_selected,
                        ) = {
                            let tab = this.panes[pane_idx].active();
                            let item = &tab.display_entries[ix];
                            (
                                item.name.clone(),
                                entry_display_name(item),
                                item.parent_override.clone(),
                                item.ext.clone(),
                                item.size,
                                item.size_known,
                                item.is_dir,
                                item.is_hidden,
                                item.modified_label.clone(),
                                tab.is_selected(ix),
                            )
                        };

                        let full_path = match &parent_override {
                            Some(p) => join_child(p, &name),
                            None => join_child(&base_path, &name),
                        };
                        let icon_img =
                            this.get_or_request_thumb(&full_path, row_thumb_req, icon_only);

                        let badge_bg = if is_dir {
                            th.folder_badge_bg
                        } else {
                            th.file_badge_bg
                        };
                        let badge_fg = if is_dir {
                            th.folder_badge_fg
                        } else {
                            th.file_badge_fg
                        };
                        let badge_text = if is_dir {
                            if details_thumbs {
                                "FOLDER".to_string()
                            } else {
                                "D".to_string()
                            }
                        } else if ext.is_empty() {
                            if details_thumbs {
                                "FILE".to_string()
                            } else {
                                "F".to_string()
                            }
                        } else if details_thumbs {
                            ext.chars().take(6).collect()
                        } else {
                            ext.chars().take(1).collect()
                        };

                        let mid_text = if let Some(p) = &parent_override {
                            p.clone()
                        } else if is_dir {
                            "Folder".to_string()
                        } else if ext.is_empty() {
                            "File".to_string()
                        } else {
                            format!("{ext} File")
                        };

                        let size_text = if size_known {
                            format_size(size)
                        } else {
                            "—".to_string()
                        };

                        let row_bg = if is_selected {
                            th.row_selected
                        } else if row_stripes && ix % 2 == 1 {
                            stripe_bg
                        } else {
                            th.bg
                        };
                        let hover_bg = if is_selected {
                            th.row_selected_hover
                        } else {
                            th.row_hover
                        };
                        let text_fg = if is_hidden { th.text_muted } else { th.text };

                        let icon_el = if details_thumbs {
                            if let Some(icon) = icon_img {
                                if is_dir {
                                    div()
                                        .w(px(72.0))
                                        .h(px(50.0))
                                        .flex_shrink_0()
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
                                }
                            } else {
                                div()
                                    .w(px(72.0))
                                    .h(px(50.0))
                                    .flex_shrink_0()
                                    .rounded(px(5.0))
                                    .bg(badge_bg)
                                    .text_color(badge_fg)
                                    .text_xs()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(badge_text)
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
                                .rounded(px(4.0))
                                .bg(badge_bg)
                                .text_color(badge_fg)
                                .text_xs()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(badge_text)
                        };

                        let open_path = full_path.clone();
                        let shell_path_r = full_path.clone();
                        let hover_id = format!("det-{pane_idx}-{ix}");
                        let hover_target = HoverTarget::Entry {
                            path: full_path,
                            display_title: shown_name.clone(),
                            is_dir,
                            ext,
                            size,
                            size_known,
                            modified_label: modified_label.clone(),
                            parent_override,
                        };
                        items.push(
                            div()
                                .id(("row", pane_idx * 1_000_000 + ix))
                                .w_full()
                                .h(px(row_h))
                                .px(px(12.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(12.0))
                                .cursor_pointer()
                                .bg(row_bg)
                                .when(is_hidden, |el| el.opacity(0.48))
                                .when(grid_lines, |el| el.border_b_1().border_color(th.border))
                                .hover(move |s| s.bg(hover_bg))
                                .on_hover(cx.listener(
                                    move |this, hovered: &bool, _window, cx| {
                                        if *hovered {
                                            this.begin_hover_tip(
                                                hover_id.clone(),
                                                hover_target.clone(),
                                                cx,
                                            );
                                        } else {
                                            this.end_hover_tip(&hover_id, cx);
                                        }
                                    },
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(
                                        move |this, event: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            window.focus(&this.focus_handle, cx);
                                            if event.click_count < 2 {
                                                this.begin_item_drag(pane_idx, ix, event);
                                            }
                                        },
                                    ),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(
                                        move |this, event: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            window.focus(&this.focus_handle, cx);
                                            this.switch_active_pane(pane_idx, cx);
                                            this.clear_hover_tip();
                                            this.tab_context_menu = None;
                                            this.address_edit = None;
                                            this.search_focused = false;
                                            this.prompt = None;
                                            if !this.panes[pane_idx].active().is_selected(ix) {
                                                this.panes[pane_idx].active_mut().select_single(ix);
                                            }
                                            if event.modifiers.shift {
                                                this.context_menu = None;
                                                shell_menu_win32::show_windows_context_menu(
                                                    &shell_path_r,
                                                    is_dark,
                                                );
                                            } else {
                                                this.context_menu = Some(ContextMenuState {
                                                    pane_idx,
                                                    x: f32::from(event.position.x),
                                                    y: f32::from(event.position.y),
                                                    target_idx: Some(ix),
                                                    target_path_override: None,
                                                    target_is_dir_override: false,
                                                });
                                            }
                                            cx.notify();
                                        },
                                    ),
                                )
                                .on_click(cx.listener(
                                    move |this, event: &ClickEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.pending_item_drag = None;
                                        if this.is_marquee_active() {
                                            this.finish_marquee(cx);
                                            return;
                                        }
                                        this.marquee = None;
                                        this.clear_hover_tip();
                                        window.focus(&this.focus_handle, cx);
                                        this.context_menu = None;
                                        this.tab_context_menu = None;
                                        this.address_edit = None;
                                        this.switch_active_pane(pane_idx, cx);
                                        this.search_focused = false;
                                        this.status_notice = None;
                                        let mods = event.modifiers();

                                        if event.click_count() == 2 && !mods.control && !mods.shift
                                        {
                                            this.panes[pane_idx].active_mut().select_single(ix);
                                            if is_dir {
                                                this.navigate_pane(
                                                    pane_idx,
                                                    open_path.clone(),
                                                    true,
                                                    cx,
                                                );
                                            } else if !this.open_image_viewer(
                                                pane_idx,
                                                &open_path,
                                                cx,
                                            ) {
                                                open_with_default_app(&open_path);
                                            }
                                        } else if mods.shift {
                                            this.panes[pane_idx].active_mut().select_range(ix);
                                        } else if mods.control || checkbox_mode {
                                            this.panes[pane_idx].active_mut().toggle_select(ix);
                                        } else {
                                            this.panes[pane_idx].active_mut().select_single(ix);
                                        }
                                        cx.notify();
                                    },
                                ))
                                .when(checkbox_mode, |el| {
                                    el.child(
                                        div()
                                            .id(("chk", pane_idx * 1_000_000 + ix))
                                            .w(px(18.0))
                                            .h(px(18.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                window.focus(&this.focus_handle, cx);
                                                this.switch_active_pane(pane_idx, cx);
                                                this.panes[pane_idx].active_mut().toggle_select(ix);
                                                cx.notify();
                                            }))
                                            .child(icons::glyph(
                                                if is_selected {
                                                    icons::CHECKBOX_ON
                                                } else {
                                                    icons::CHECKBOX_OFF
                                                },
                                                13.0,
                                                if is_selected {
                                                    th.accent_bg
                                                } else {
                                                    th.text_muted
                                                },
                                            )),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_grow(1.0)
                                        .min_w(px(0.0))
                                        .h_full()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(if details_thumbs { 10.0 } else { 8.0 }))
                                        .overflow_hidden()
                                        .when(grid_lines, |el| {
                                            el.border_r_1().border_color(th.border)
                                        })
                                        .child(icon_el)
                                        .child(
                                            div()
                                                .flex_grow(1.0)
                                                .min_w(px(0.0))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(px(fs_val))
                                                .text_color(text_fg)
                                                .child(shown_name),
                                        ),
                                )
                                .child(
                                    div()
                                        .w(px(type_col_w))
                                        .flex_shrink_0()
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(fs_sm))
                                        .text_color(th.text_muted)
                                        .when(grid_lines, |el| {
                                            el.border_r_1().border_color(th.border)
                                        })
                                        .child(mid_text),
                                )
                                .child(
                                    div()
                                        .w(px(124.0))
                                        .flex_shrink_0()
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(fs_sm))
                                        .text_color(th.text_muted)
                                        .when(grid_lines, |el| {
                                            el.border_r_1().border_color(th.border)
                                        })
                                        .child(modified_label),
                                )
                                .child(
                                    div()
                                        .w(px(82.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_end()
                                        .whitespace_nowrap()
                                        .text_size(px(fs_sm))
                                        .text_color(th.text_muted)
                                        .child(size_text),
                                ),
                        );
                    }
                    items
                }),
            )
            .track_scroll(&scroll_handle)
            .size_full()
            .into_any_element()
        } else if view_mode == ViewMode::Tiles {
            uniform_list(
                SharedString::from(format!(
                    "tiles-{pane_idx}-{active_tab_id}-{tiles_cols}-{checkbox_mode}-{fs_val}"
                )),
                tiles_rows,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    let base_path = this.panes[pane_idx].active().current_path.clone();
                    let entry_len = this.panes[pane_idx].active().display_entries.len();
                    let mut rows = Vec::with_capacity(range.len());

                    for row_ix in range {
                        let start = row_ix * tiles_cols;
                        let end = (start + tiles_cols).min(entry_len);
                        let mut row_el = div()
                            .w_full()
                            .h(px(tiles_row_h))
                            .px(px(12.0))
                            .py(px(5.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0));

                        for ix in start..end {
                            let (
                                name,
                                shown_name,
                                parent_override,
                                ext,
                                size,
                                size_known,
                                is_dir,
                                is_hidden,
                                modified_label,
                                is_selected,
                            ) = {
                                let tab = this.panes[pane_idx].active();
                                let item = &tab.display_entries[ix];
                                (
                                    item.name.clone(),
                                    entry_display_name(item),
                                    item.parent_override.clone(),
                                    item.ext.clone(),
                                    item.size,
                                    item.size_known,
                                    item.is_dir,
                                    item.is_hidden,
                                    item.modified_label.clone(),
                                    tab.is_selected(ix),
                                )
                            };

                            let full_path = match &parent_override {
                                Some(p) => join_child(p, &name),
                                None => join_child(&base_path, &name),
                            };
                            let thumb_img = this.get_or_request_thumb(&full_path, 128, false);

                            let type_line = if let Some(p) = &parent_override {
                                p.clone()
                            } else if is_dir {
                                "Folder".to_string()
                            } else if ext.is_empty() {
                                "File".to_string()
                            } else {
                                format!("{ext} File")
                            };

                            let size_str = if size_known {
                                format_size(size)
                            } else {
                                "—".to_string()
                            };
                            let meta_line = format!("{size_str}  •  {modified_label}");

                            let card_bg = if is_selected {
                                blend_rgba(th.bg, th.accent_bg, if is_dark { 0.34 } else { 0.20 })
                            } else {
                                th.card_bg
                            };
                            let hover_bg = if is_selected {
                                blend_rgba(th.bg, th.accent_bg, if is_dark { 0.42 } else { 0.28 })
                            } else {
                                th.row_hover
                            };

                            let icon_box = if let Some(timg) = thumb_img {
                                if is_dir {
                                    div()
                                        .w(px(54.0))
                                        .h(px(48.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .overflow_hidden()
                                        .child(
                                            img(timg)
                                                .w(px(52.0))
                                                .h(px(46.0))
                                                .object_fit(ObjectFit::Contain),
                                        )
                                } else {
                                    div()
                                        .w(px(54.0))
                                        .h(px(48.0))
                                        .flex_shrink_0()
                                        .rounded(px(5.0))
                                        .bg(th.bg)
                                        .border_1()
                                        .border_color(if is_selected {
                                            th.accent_bg
                                        } else {
                                            th.border
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .overflow_hidden()
                                        .child(
                                            img(timg)
                                                .w(px(52.0))
                                                .h(px(46.0))
                                                .object_fit(ObjectFit::Contain),
                                        )
                                }
                            } else {
                                div()
                                    .w(px(54.0))
                                    .h(px(48.0))
                                    .flex_shrink_0()
                                    .rounded(px(5.0))
                                    .bg(if is_dir {
                                        th.folder_badge_bg
                                    } else {
                                        th.file_badge_bg
                                    })
                                    .text_color(if is_dir {
                                        th.folder_badge_fg
                                    } else {
                                        th.file_badge_fg
                                    })
                                    .text_xs()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(if is_dir {
                                        "DIR".to_string()
                                    } else if ext.is_empty() {
                                        "FILE".to_string()
                                    } else {
                                        ext.chars().take(5).collect()
                                    })
                            };

                            let open_path = full_path.clone();
                            let shell_path_r = full_path.clone();
                            let hover_id = format!("tcard-{pane_idx}-{ix}");
                            let hover_target = HoverTarget::Entry {
                                path: full_path,
                                display_title: shown_name.clone(),
                                is_dir,
                                ext,
                                size,
                                size_known,
                                modified_label,
                                parent_override,
                            };
                            row_el = row_el.child(
                                div()
                                    .id(("tilecard", pane_idx * 1_000_000 + ix))
                                    .w(px(tiles_w))
                                    .h(px(tiles_card_h))
                                    .flex_shrink_0()
                                    .px(px(9.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(if is_selected {
                                        th.accent_bg
                                    } else {
                                        th.border
                                    })
                                    .bg(card_bg)
                                    .when(is_hidden, |el| el.opacity(0.48))
                                    .hover(move |s| s.bg(hover_bg))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(9.0))
                                    .overflow_hidden()
                                    .on_hover(cx.listener(
                                        move |this, hovered: &bool, _window, cx| {
                                            if *hovered {
                                                this.begin_hover_tip(
                                                    hover_id.clone(),
                                                    hover_target.clone(),
                                                    cx,
                                                );
                                            } else {
                                                this.end_hover_tip(&hover_id, cx);
                                            }
                                        },
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                window.focus(&this.focus_handle, cx);
                                                if event.click_count < 2 {
                                                    this.begin_item_drag(pane_idx, ix, event);
                                                }
                                            },
                                        ),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                window.focus(&this.focus_handle, cx);
                                                this.switch_active_pane(pane_idx, cx);
                                                this.clear_hover_tip();
                                                this.tab_context_menu = None;
                                                this.address_edit = None;
                                                this.search_focused = false;
                                                this.prompt = None;
                                                if !this.panes[pane_idx].active().is_selected(ix) {
                                                    this.panes[pane_idx]
                                                        .active_mut()
                                                        .select_single(ix);
                                                }
                                                if event.modifiers.shift {
                                                    this.context_menu = None;
                                                    shell_menu_win32::show_windows_context_menu(
                                                        &shell_path_r,
                                                        is_dark,
                                                    );
                                                } else {
                                                    this.context_menu = Some(ContextMenuState {
                                                        pane_idx,
                                                        x: f32::from(event.position.x),
                                                        y: f32::from(event.position.y),
                                                        target_idx: Some(ix),
                                                        target_path_override: None,
                                                        target_is_dir_override: false,
                                                    });
                                                }
                                                cx.notify();
                                            },
                                        ),
                                    )
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            this.pending_item_drag = None;
                                            if this.is_marquee_active() {
                                                this.finish_marquee(cx);
                                                return;
                                            }
                                            this.marquee = None;
                                            this.clear_hover_tip();
                                            window.focus(&this.focus_handle, cx);
                                            this.context_menu = None;
                                            this.tab_context_menu = None;
                                            this.address_edit = None;
                                            this.switch_active_pane(pane_idx, cx);
                                            this.search_focused = false;
                                            this.status_notice = None;
                                            let mods = event.modifiers();

                                            if event.click_count() == 2
                                                && !mods.control
                                                && !mods.shift
                                            {
                                                this.panes[pane_idx]
                                                    .active_mut()
                                                    .select_single(ix);
                                                if is_dir {
                                                    this.navigate_pane(
                                                        pane_idx,
                                                        open_path.clone(),
                                                        true,
                                                        cx,
                                                    );
                                                } else if !this.open_image_viewer(
                                                    pane_idx,
                                                    &open_path,
                                                    cx,
                                                ) {
                                                    open_with_default_app(&open_path);
                                                }
                                            } else if mods.shift {
                                                this.panes[pane_idx].active_mut().select_range(ix);
                                            } else if mods.control || checkbox_mode {
                                                this.panes[pane_idx].active_mut().toggle_select(ix);
                                            } else {
                                                this.panes[pane_idx]
                                                    .active_mut()
                                                    .select_single(ix);
                                            }
                                            cx.notify();
                                        },
                                    ))
                                    .when(checkbox_mode, |el| {
                                        el.child(
                                            div()
                                                .id(("tchk", pane_idx * 1_000_000 + ix))
                                                .w(px(16.0))
                                                .h(px(16.0))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        window.focus(&this.focus_handle, cx);
                                                        this.switch_active_pane(pane_idx, cx);
                                                        this.panes[pane_idx]
                                                            .active_mut()
                                                            .toggle_select(ix);
                                                        cx.notify();
                                                    },
                                                ))
                                                .child(icons::glyph(
                                                    if is_selected {
                                                        icons::CHECKBOX_ON
                                                    } else {
                                                        icons::CHECKBOX_OFF
                                                    },
                                                    13.0,
                                                    if is_selected {
                                                        th.accent_bg
                                                    } else {
                                                        th.text_muted
                                                    },
                                                )),
                                        )
                                    })
                                    .child(icon_box)
                                    .child(
                                        div()
                                            .flex_grow(1.0)
                                            .min_w(px(0.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(px(fs_val))
                                                    .text_color(if is_hidden {
                                                        th.text_muted
                                                    } else {
                                                        th.text
                                                    })
                                                    .child(shown_name),
                                            )
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(px(fs_sm))
                                                    .text_color(th.text_muted)
                                                    .child(type_line),
                                            )
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(px(fs_sm))
                                                    .text_color(if is_dir && size_known {
                                                        th.file_badge_fg
                                                    } else {
                                                        th.text_muted
                                                    })
                                                    .child(meta_line),
                                            ),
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
        } else {
            uniform_list(
                SharedString::from(format!(
                    "grid-{pane_idx}-{active_tab_id}-{grid_cols}-{thumb_size}-{checkbox_mode}-{fs_val}"
                )),
                grid_rows,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    let base_path = this.panes[pane_idx].active().current_path.clone();
                    let entry_len = this.panes[pane_idx].active().display_entries.len();
                    let mut rows = Vec::with_capacity(range.len());

                    for row_ix in range {
                        let start = row_ix * grid_cols;
                        let end = (start + grid_cols).min(entry_len);
                        let mut row_el = div()
                            .w_full()
                            .h(px(grid_row_h))
                            .px(px(12.0))
                            .py(px(6.0))
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(10.0));

                        for ix in start..end {
                            let (
                                name,
                                shown_name,
                                parent_override,
                                ext,
                                size,
                                size_known,
                                is_dir,
                                is_hidden,
                                modified_label,
                                is_selected,
                            ) = {
                                let tab = this.panes[pane_idx].active();
                                let item = &tab.display_entries[ix];
                                (
                                    item.name.clone(),
                                    entry_display_name(item),
                                    item.parent_override.clone(),
                                    item.ext.clone(),
                                    item.size,
                                    item.size_known,
                                    item.is_dir,
                                    item.is_hidden,
                                    item.modified_label.clone(),
                                    tab.is_selected(ix),
                                )
                            };

                            let full_path = match &parent_override {
                                Some(p) => join_child(p, &name),
                                None => join_child(&base_path, &name),
                            };
                            let thumb_img =
                                this.get_or_request_thumb(&full_path, thumb_req, false);

                            let preview_bg = if is_dir {
                                th.folder_badge_bg
                            } else {
                                th.file_badge_bg
                            };
                            let preview_fg = if is_dir {
                                th.folder_badge_fg
                            } else {
                                th.file_badge_fg
                            };
                            let preview_tag = if is_dir {
                                "FOLDER".to_string()
                            } else if ext.is_empty() {
                                "FILE".to_string()
                            } else {
                                ext.chars().take(6).collect()
                            };

                            let sub_text = if size_known {
                                format_size(size)
                            } else {
                                "Folder".to_string()
                            };

                            let card_bg = if is_selected {
                                blend_rgba(th.bg, th.accent_bg, if is_dark { 0.34 } else { 0.22 })
                            } else {
                                th.bg
                            };
                            let hover_bg = if is_selected {
                                blend_rgba(th.bg, th.accent_bg, if is_dark { 0.42 } else { 0.28 })
                            } else {
                                th.row_hover
                            };

                            let preview_el = if let Some(timg) = thumb_img {
                                if is_dir {
                                    div()
                                        .w(px(box_w))
                                        .h(px(box_h))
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
                                        .rounded(px(5.0))
                                        .bg(th.card_bg)
                                        .border_1()
                                        .border_color(if is_selected {
                                            th.accent_bg
                                        } else {
                                            th.border
                                        })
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
                                }
                            } else {
                                div()
                                    .w(px(box_w))
                                    .h(px(box_h))
                                    .rounded(px(5.0))
                                    .bg(preview_bg)
                                    .border_1()
                                    .border_color(th.border)
                                    .text_color(preview_fg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(preview_tag)
                            };

                            let open_path = full_path.clone();
                            let shell_path_r = full_path.clone();
                            let wrapped_label = wrap_filename(&shown_name);
                            let hover_id = format!("grid-{pane_idx}-{ix}");
                            let hover_target = HoverTarget::Entry {
                                path: full_path,
                                display_title: shown_name,
                                is_dir,
                                ext,
                                size,
                                size_known,
                                modified_label,
                                parent_override,
                            };
                            row_el = row_el.child(
                                div()
                                    .id(("tile", pane_idx * 1_000_000 + ix))
                                    .relative()
                                    .w(px(tile_w))
                                    .flex_shrink_0()
                                    .p(px(7.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(if is_selected { th.accent_bg } else { th.bg })
                                    .bg(card_bg)
                                    .when(is_hidden, |el| el.opacity(0.45))
                                    .hover(move |s| s.bg(hover_bg))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(5.0))
                                    .on_hover(cx.listener(
                                        move |this, hovered: &bool, _window, cx| {
                                            if *hovered {
                                                this.begin_hover_tip(
                                                    hover_id.clone(),
                                                    hover_target.clone(),
                                                    cx,
                                                );
                                            } else {
                                                this.end_hover_tip(&hover_id, cx);
                                            }
                                        },
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                window.focus(&this.focus_handle, cx);
                                                if event.click_count < 2 {
                                                    this.begin_item_drag(pane_idx, ix, event);
                                                }
                                            },
                                        ),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                window.focus(&this.focus_handle, cx);
                                                this.switch_active_pane(pane_idx, cx);
                                                this.clear_hover_tip();
                                                this.tab_context_menu = None;
                                                this.address_edit = None;
                                                this.search_focused = false;
                                                this.prompt = None;
                                                if !this.panes[pane_idx].active().is_selected(ix) {
                                                    this.panes[pane_idx]
                                                        .active_mut()
                                                        .select_single(ix);
                                                }
                                                if event.modifiers.shift {
                                                    this.context_menu = None;
                                                    shell_menu_win32::show_windows_context_menu(
                                                        &shell_path_r,
                                                        is_dark,
                                                    );
                                                } else {
                                                    this.context_menu = Some(ContextMenuState {
                                                        pane_idx,
                                                        x: f32::from(event.position.x),
                                                        y: f32::from(event.position.y),
                                                        target_idx: Some(ix),
                                                        target_path_override: None,
                                                        target_is_dir_override: false,
                                                    });
                                                }
                                                cx.notify();
                                            },
                                        ),
                                    )
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            this.pending_item_drag = None;
                                            if this.is_marquee_active() {
                                                this.finish_marquee(cx);
                                                return;
                                            }
                                            this.marquee = None;
                                            this.clear_hover_tip();
                                            window.focus(&this.focus_handle, cx);
                                            this.context_menu = None;
                                            this.tab_context_menu = None;
                                            this.address_edit = None;
                                            this.switch_active_pane(pane_idx, cx);
                                            this.search_focused = false;
                                            this.status_notice = None;
                                            let mods = event.modifiers();

                                            if event.click_count() == 2
                                                && !mods.control
                                                && !mods.shift
                                            {
                                                this.panes[pane_idx]
                                                    .active_mut()
                                                    .select_single(ix);
                                                if is_dir {
                                                    this.navigate_pane(
                                                        pane_idx,
                                                        open_path.clone(),
                                                        true,
                                                        cx,
                                                    );
                                                } else if !this.open_image_viewer(
                                                    pane_idx,
                                                    &open_path,
                                                    cx,
                                                ) {
                                                    open_with_default_app(&open_path);
                                                }
                                            } else if mods.shift {
                                                this.panes[pane_idx].active_mut().select_range(ix);
                                            } else if mods.control || checkbox_mode {
                                                this.panes[pane_idx].active_mut().toggle_select(ix);
                                            } else {
                                                this.panes[pane_idx]
                                                    .active_mut()
                                                    .select_single(ix);
                                            }
                                            cx.notify();
                                        },
                                    ))
                                    .child(preview_el)
                                    .when(checkbox_mode, |el| {
                                        el.child(
                                            div()
                                                .id(("gchk", pane_idx * 1_000_000 + ix))
                                                .absolute()
                                                .left(px(9.0))
                                                .top(px(9.0))
                                                .w(px(20.0))
                                                .h(px(20.0))
                                                .rounded(px(4.0))
                                                .bg(th.toolbar_bg)
                                                .border_1()
                                                .border_color(if is_selected {
                                                    th.accent_bg
                                                } else {
                                                    th.border
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        window.focus(&this.focus_handle, cx);
                                                        this.switch_active_pane(pane_idx, cx);
                                                        this.panes[pane_idx]
                                                            .active_mut()
                                                            .toggle_select(ix);
                                                        cx.notify();
                                                    },
                                                ))
                                                .child(icons::glyph(
                                                    if is_selected {
                                                        icons::CHECKBOX_ON
                                                    } else {
                                                        icons::CHECKBOX_OFF
                                                    },
                                                    13.0,
                                                    if is_selected {
                                                        th.accent_bg
                                                    } else {
                                                        th.text_muted
                                                    },
                                                )),
                                        )
                                    })
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(label_h))
                                            .overflow_hidden()
                                            .text_center()
                                            .line_height(px(label_line_h))
                                            .text_size(px(fs_val))
                                            .text_color(th.text)
                                            .child(wrapped_label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(fs_sm))
                                            .text_color(if is_dir && size_known {
                                                th.file_badge_fg
                                            } else {
                                                th.text_muted
                                            })
                                            .child(sub_text),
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

        let mut tab_bar_el = div()
            .h(px(32.0))
            .flex_shrink_0()
            .w_full()
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .bg(th.sidebar_bg);
        tab_bar_el = if tab_bar_bottom {
            tab_bar_el.border_t_1().border_color(th.border)
        } else {
            tab_bar_el.border_b_1().border_color(th.border)
        };

        let tab_bar_el = tab_bar_el
            .children(tab_headers.into_iter().map(
                |(i, title, tpath, tab_shell_icon, tab_color, is_locked)| {
                    let is_active = i == active_tab_idx;
                    let is_pc_tab = is_this_pc(&tpath);
                    let is_rb_tab = is_recycle_bin(&tpath);
                    let (tab_icon, tab_icon_color) = if is_pc_tab {
                        (icons::THIS_PC, th.file_badge_fg)
                    } else if is_rb_tab {
                        (icons::DELETE, th.text_muted)
                    } else {
                        (icons::FOLDER, th.folder_badge_fg)
                    };

                    let tab_bg = match (tab_color, is_active) {
                        (Some(hex), true) => blend_rgba(th.tab_active_bg, rgb(hex), 0.36),
                        (Some(hex), false) => blend_rgba(th.tab_inactive_bg, rgb(hex), 0.18),
                        (None, true) => th.tab_active_bg,
                        (None, false) => th.tab_inactive_bg,
                    };
                    let tab_border = match (tab_color, is_active) {
                        (Some(hex), true) => rgb(hex),
                        (None, true) => th.accent_bg,
                        _ => th.sidebar_bg,
                    };

                    let mut label_btn = div()
                        .id(("tab-sel", id_base + i))
                        .h_full()
                        .px(px(8.0))
                        .max_w(px(164.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .overflow_hidden()
                        .text_xs()
                        .text_color(if is_active { th.text } else { th.text_muted })
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                this.switch_active_pane(pane_idx, cx);
                                this.clear_hover_tip();
                                this.context_menu = None;
                                this.tab_context_menu = Some(TabContextMenuState {
                                    pane_idx,
                                    tab_idx: i,
                                    x: f32::from(event.position.x),
                                    y: f32::from(event.position.y),
                                });
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus_handle, cx);
                                this.close_tab(pane_idx, i, cx);
                            }),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.context_menu = None;
                            this.tab_context_menu = None;
                            this.clear_hover_tip();
                            this.address_edit = None;
                            this.switch_active_pane(pane_idx, cx);
                            if this.panes[pane_idx].active_tab != i {
                                this.panes[pane_idx].active_tab = i;
                                this.search_focused = false;
                                this.reset_pending_thumbs();
                                let tid = this.panes[pane_idx].active().id;
                                let path = this.panes[pane_idx].active().current_path.clone();
                                this.start_pane_watcher(pane_idx, path.clone(), cx);
                                this.start_folder_sizes(pane_idx, tid, path, cx);
                                cx.notify();
                            }
                        }))
                        .child(small_shell_icon(
                            tab_shell_icon,
                            14.0,
                            tab_icon,
                            tab_icon_color,
                        ))
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(title),
                        );

                    if is_locked {
                        label_btn = label_btn.child(icons::glyph(icons::LOCK, 10.0, th.accent_bg));
                    }

                    let mut wrapper = div()
                        .h(px(25.0))
                        .rounded(px(5.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .border_1()
                        .border_color(tab_border)
                        .bg(tab_bg)
                        .child(label_btn);

                    if tab_count > 1 && !is_locked {
                        wrapper = wrapper.child(
                            div()
                                .id(("tab-close", id_base + i))
                                .w(px(19.0))
                                .h(px(19.0))
                                .mr(px(3.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(th.text_muted)
                                .hover(move |s| s.bg(th.row_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close_tab(pane_idx, i, cx);
                                }))
                                .child("×"),
                        );
                    }
                    wrapper
                },
            ))
            .child(
                div()
                    .id(("btn-new-tab", pane_idx))
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(th.text_muted)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_new_tab(pane_idx, THIS_PC_PATH.to_string(), cx);
                    }))
                    .child("+"),
            );

        let nav_bar_bg = if is_active_pane {
            blend_rgba(th.toolbar_bg, th.accent_bg, if is_dark { 0.16 } else { 0.10 })
        } else {
            th.toolbar_bg
        };

        let nav_bar_el = div()
            .h(px(38.0))
            .flex_shrink_0()
            .w_full()
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .bg(nav_bar_bg)
            .border_b_1()
            .border_color(th.border)
            .overflow_hidden()
            .child(
                div()
                    .id(("btn-back", pane_idx))
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .rounded(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.switch_active_pane(pane_idx, cx);
                        this.go_back(pane_idx, cx);
                    }))
                    .child(icons::glyph(
                        icons::BACK,
                        12.0,
                        if can_back { th.text } else { th.text_disabled },
                    )),
            )
            .child(
                div()
                    .id(("btn-fwd", pane_idx))
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .rounded(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.switch_active_pane(pane_idx, cx);
                        this.go_forward(pane_idx, cx);
                    }))
                    .child(icons::glyph(
                        icons::FORWARD,
                        12.0,
                        if can_forward { th.text } else { th.text_disabled },
                    )),
            )
            .child(
                div()
                    .id(("btn-up", pane_idx))
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .rounded(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.switch_active_pane(pane_idx, cx);
                        this.go_up(pane_idx, cx);
                    }))
                    .child(icons::glyph(
                        icons::UP,
                        12.0,
                        if can_up { th.text } else { th.text_disabled },
                    )),
            )
            .child(
                div()
                    .id(("btn-refresh", pane_idx))
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .rounded(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.switch_active_pane(pane_idx, cx);
                        this.reload_pane_silently(pane_idx, cx);
                    }))
                    .child(icons::glyph(icons::REFRESH, 12.0, th.text_muted)),
            )
            .child(address_bar_el);

        let viewport_wrap = div()
            .id(("pane-viewport", pane_idx))
            .flex_grow(1.0)
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.pending_item_drag = None;
                    this.clear_hover_tip();
                    this.begin_marquee(pane_idx, event);
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.pending_item_drag = None;
                if this.is_marquee_active() {
                    this.finish_marquee(cx);
                    return;
                }
                this.marquee = None;
                this.clear_hover_tip();
                window.focus(&this.focus_handle, cx);
                this.context_menu = None;
                this.tab_context_menu = None;
                this.address_edit = None;
                this.search_focused = false;
                this.switch_active_pane(pane_idx, cx);
                this.this_pc_selected = None;
                this.recycle_selected.clear();
                this.recycle_anchor = None;
                this.panes[pane_idx].active_mut().clear_selection();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.switch_active_pane(pane_idx, cx);
                    this.clear_hover_tip();
                    this.tab_context_menu = None;
                    this.address_edit = None;
                    this.search_focused = false;
                    this.prompt = None;
                    let dir_now = this.panes[pane_idx].active().current_path.clone();
                    if is_this_pc(&dir_now) || is_recycle_bin(&dir_now) {
                        return;
                    }
                    if event.modifiers.shift {
                        this.context_menu = None;
                        shell_menu_win32::show_windows_context_menu(&dir_now, is_dark);
                    } else {
                        this.context_menu = Some(ContextMenuState {
                            pane_idx,
                            x: f32::from(event.position.x),
                            y: f32::from(event.position.y),
                            target_idx: None,
                            target_path_override: None,
                            target_is_dir_override: false,
                        });
                    }
                    cx.notify();
                }),
            )
            .child(viewport_body);

        let pane_root = div()
            .id(("pane", pane_idx))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .border_t_2()
            .border_color(if dual_pane && is_active_pane {
                th.accent_bg
            } else {
                th.sidebar_bg
            })
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.switch_active_pane(pane_idx, cx);
                    this.go_back(pane_idx, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.switch_active_pane(pane_idx, cx);
                    this.go_forward(pane_idx, cx);
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.tab_context_menu = None;
                this.switch_active_pane(pane_idx, cx);
            }));

        if tab_bar_bottom {
            pane_root
                .child(nav_bar_el)
                .child(sub_header)
                .child(viewport_wrap)
                .child(tab_bar_el)
        } else {
            pane_root
                .child(tab_bar_el)
                .child(nav_bar_el)
                .child(sub_header)
                .child(viewport_wrap)
        }
    }
}

fn is_drive_root(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || (b.len() == 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/'))
}

pub(crate) fn wrap_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    for ch in name.chars() {
        out.push(ch);
        if matches!(ch, '.' | '_' | '-') {
            out.push('\u{200B}');
        }
    }
    out
}

fn expand_env_vars(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    let expanded_tilde = if trimmed == "~" {
        std::env::var("USERPROFILE").unwrap_or_else(|_| trimmed.to_string())
    } else if let Some(rest) = trimmed
        .strip_prefix("~\\")
        .or_else(|| trimmed.strip_prefix("~/"))
    {
        match std::env::var("USERPROFILE") {
            Ok(home) => format!("{home}\\{rest}"),
            Err(_) => trimmed.to_string(),
        }
    } else {
        trimmed.to_string()
    };

    let mut out = String::with_capacity(expanded_tilde.len());
    let mut rest = expanded_tilde.as_str();
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var_name = &after[..end];
            if !var_name.is_empty() {
                if let Ok(val) = std::env::var(var_name) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(var_name);
                    out.push('%');
                }
            } else {
                out.push('%');
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);

    let mut clean = out.replace('/', "\\");
    if clean.len() == 2 && clean.as_bytes()[0].is_ascii_alphabetic() && clean.as_bytes()[1] == b':'
    {
        clean.push('\\');
    }
    clean
}

pub(crate) fn normalize_path(path: &str) -> String {
    if is_this_pc(path) {
        return THIS_PC_PATH.to_string();
    }
    if is_recycle_bin(path) {
        return RECYCLE_BIN_PATH.to_string();
    }
    let trimmed = path.trim_end_matches(['\\', '/']);
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn parent_path(path: &str) -> Option<String> {
    if is_this_pc(path) {
        return None;
    }
    if is_recycle_bin(path) {
        return Some(THIS_PC_PATH.to_string());
    }
    match Path::new(path).parent() {
        Some(parent) => {
            let s = parent.to_string_lossy().to_string();
            if s.is_empty() || s.eq_ignore_ascii_case(path) {
                Some(THIS_PC_PATH.to_string())
            } else {
                Some(normalize_path(&s))
            }
        }
        None => Some(THIS_PC_PATH.to_string()),
    }
}

fn join_child(base: &str, name: &str) -> String {
    let trimmed = base.trim_end_matches('\\');
    format!("{trimmed}\\{name}")
}

pub(crate) fn breadcrumb_segments(path: &str) -> Vec<(String, String)> {
    let mut parts = vec![(THIS_PC_PATH.to_string(), THIS_PC_PATH.to_string())];
    if is_this_pc(path) {
        return parts;
    }
    if is_recycle_bin(path) {
        parts.push((RECYCLE_BIN_PATH.to_string(), RECYCLE_BIN_PATH.to_string()));
        return parts;
    }

    let trimmed = path.trim_end_matches('\\');
    if let Some(unc_rest) = trimmed.strip_prefix(r"\\") {
        let mut acc = r"\\".to_string();
        for (i, seg) in unc_rest.split('\\').filter(|s| !s.is_empty()).enumerate() {
            if i == 0 {
                acc.push_str(seg);
                parts.push((format!(r"\\{seg}"), acc.clone()));
            } else {
                acc.push('\\');
                acc.push_str(seg);
                parts.push((seg.to_string(), acc.clone()));
            }
        }
        return parts;
    }

    let mut acc = String::new();
    for (idx, seg) in trimmed.split('\\').enumerate() {
        if seg.is_empty() {
            continue;
        }
        if idx == 0 {
            acc = format!("{seg}\\");
        } else if acc.ends_with('\\') {
            acc = format!("{acc}{seg}");
        } else {
            acc = format!("{acc}\\{seg}");
        }
        parts.push((seg.to_string(), acc.clone()));
    }
    parts
}

impl Render for FileManager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_preview_if_needed(cx);

        let th = Theme::resolve(&self.theme_selection, &self.custom_themes, window.appearance());
        let is_dark = th.bg.r < 0.5;
        let dual_pane = self.dual_pane;
        let split_horizontal = self.split_horizontal;
        let split_ratio = self.split_ratio;
        let active_drag = self.active_drag;
        let show_favs = self.show_favorites_bar;
        let show_preview = self.show_preview_pane;
        let checkbox_mode = self.checkbox_mode;
        let global_search_active = self.is_global_search_active();

        let tab = self.active_tab();
        let count = tab.display_entries.len();
        let folder_count = tab.folder_count;
        let file_count = tab.file_count;
        let hidden_count = tab.hidden_count;
        let total_known_bytes = tab.total_known_bytes();
        let sel_count = tab.selected_count();
        let has_selection = sel_count > 0;
        let loading = tab.loading;
        let current_path = tab.current_path.clone();
        let active_on_this_pc = is_this_pc(&current_path) && !global_search_active;
        let active_on_recycle = is_recycle_bin(&current_path) && !global_search_active;
        let active_on_virtual = active_on_this_pc || active_on_recycle;
        let pc_has_sel = active_on_this_pc && self.this_pc_selected.is_some();
        let rb_has_sel = active_on_recycle && !self.recycle_selected.is_empty();
        let drive_count = self.drives.len();
        let recycle_count = self.recycle_items.len();

        let mut sel_dirs = 0usize;
        let mut sel_files = 0usize;
        let mut sel_bytes = 0u64;
        for idx in tab.ordered_selected_indices() {
            if let Some(e) = tab.display_entries.get(idx) {
                if e.is_dir {
                    sel_dirs += 1;
                } else {
                    sel_files += 1;
                }
                if e.size_known {
                    sel_bytes = sel_bytes.saturating_add(e.size);
                }
            }
        }

        let status_selection = if let Some(notice) = &self.status_notice {
            notice.clone()
        } else if active_on_this_pc {
            if let Some(sel_p) = &self.this_pc_selected {
                if let Some(d) = self.drives.iter().find(|d| d.path.eq_ignore_ascii_case(sel_p)) {
                    format!(
                        "{}  •  {}  •  {} free",
                        d.label,
                        d.file_system,
                        format_size(d.free_bytes)
                    )
                } else {
                    sel_p.clone()
                }
            } else {
                String::new()
            }
        } else if active_on_recycle {
            let rb_sel = self.recycle_selected.len();
            if rb_sel > 0 {
                let bytes: u64 = self
                    .selected_recycle_items()
                    .iter()
                    .map(|i| i.size_bytes)
                    .fold(0u64, u64::saturating_add);
                format!("{rb_sel} item(s) selected ({})", format_size(bytes))
            } else {
                String::new()
            }
        } else if sel_count > 1 {
            if sel_bytes > 0 {
                format!("{sel_count} items selected ({})", format_size(sel_bytes))
            } else {
                format!("{sel_count} items selected")
            }
        } else if let Some((_, e)) = self.primary_selected_entry() {
            let sz = if e.size_known {
                format_size(e.size)
            } else {
                "Folder".to_string()
            };
            let shown = entry_display_name(&e);
            if let Some(p) = &e.parent_override {
                format!("{p}\\{shown} ({sz})")
            } else {
                format!("{shown} ({sz})")
            }
        } else {
            String::new()
        };

        let active_drive = if active_on_virtual {
            None
        } else {
            self.drives
                .iter()
                .find(|d| {
                    current_path
                        .to_ascii_uppercase()
                        .starts_with(&d.path.to_ascii_uppercase())
                })
                .cloned()
        };

        let show_hidden = self.show_hidden;
        let view_mode = self.view_mode;
        let details_thumbs = self.details_thumbs;
        let theme_label = self.theme_selection.label(&self.custom_themes);
        let clipboard_badge = self.clipboard.as_ref().map(|c| c.summary());
        let has_clipboard = !active_on_virtual
            && (self.clipboard.is_some() || clipboard_win32::has_files_on_clipboard());
        let prompt_state = self.prompt.clone();
        let perm_del_state = self.pending_perm_delete.clone();
        let type_ahead_text = self.type_ahead_buf.clone();
        let context_menu = self.context_menu.clone();
        let tab_context_menu = self.tab_context_menu.clone();
        let settings_modal = self.settings_modal.clone();
        let batch_rename = self.batch_rename.clone();
        let image_viewer = self.image_viewer.clone();
        let hover_tip = self.hover_tip.clone();
        let addr_dropdown = self
            .address_edit
            .as_ref()
            .filter(|e| !e.suggestions.is_empty())
            .cloned();
        let show_hover_tip = context_menu.is_none()
            && tab_context_menu.is_none()
            && settings_modal.is_none()
            && batch_rename.is_none()
            && image_viewer.is_none()
            && self.address_edit.is_none();

        let search_query = self.search_query.clone();
        let search_focused = self.search_focused;
        let search_scope = self.search_scope;
        let search_loading = self.search_loading;
        let everything_online = self.everything_online;

        let search_display = if search_query.is_empty() {
            if search_focused {
                "|".to_string()
            } else if dual_pane {
                "Search (Ctrl+F)...".to_string()
            } else if search_scope == SearchScope::Global {
                if everything_online {
                    "Search Everything (Ctrl+F)...".to_string()
                } else {
                    "Search (Ctrl+F)...".to_string()
                }
            } else {
                "Filter folder (Ctrl+F)...".to_string()
            }
        } else if search_focused {
            format!("{search_query}|")
        } else {
            search_query.clone()
        };

        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width);
        let vp_h = f32::from(vp.height);
        let sb_w = self.sidebar_width;
        let prev_w = if show_preview {
            self.preview_width + PREVIEW_DIVIDER_W
        } else {
            0.0
        };
        let split_area_w = (vp_w - sb_w - SIDEBAR_DIVIDER_W - prev_w).max(260.0);
        let top_chrome_h = 42.0
            + if show_favs { 32.0 } else { 0.0 }
            + if prompt_state.is_some() { 38.0 } else { 0.0 }
            + if perm_del_state.is_some() { 38.0 } else { 0.0 };
        let split_area_h = (vp_h - top_chrome_h - 28.0).max(160.0);

        let (pane0_w, pane1_w) = if dual_pane && !split_horizontal {
            let avail_w = (split_area_w - SPLIT_DIVIDER_SIZE).max(240.0);
            let min_p = 140.0f32.min(avail_w * 0.45);
            let p0 = (avail_w * split_ratio).clamp(min_p, (avail_w - min_p).max(min_p));
            let p1 = (avail_w - p0).max(min_p);
            (p0, p1)
        } else {
            (split_area_w, split_area_w)
        };

        let pane0_left = sb_w + SIDEBAR_DIVIDER_W;
        let pane1_left = if dual_pane && !split_horizontal {
            pane0_left + pane0_w + SPLIT_DIVIDER_SIZE
        } else {
            pane0_left
        };

        let pane0_h = if dual_pane && split_horizontal {
            let avail_h = (split_area_h - SPLIT_DIVIDER_SIZE).max(200.0);
            let min_h = 110.0f32.min(avail_h * 0.45);
            (avail_h * split_ratio).clamp(min_h, (avail_h - min_h).max(min_h))
        } else {
            split_area_h
        };

        let search_w = if dual_pane { 114.0 } else { 168.0 };
        let op_px = if dual_pane { 4.0 } else { 6.0 };
        let op_gap = if dual_pane { 2.0 } else { 3.0 };

        let ic_copy = if has_selection {
            if is_dark { rgb(0x38BDF8) } else { rgb(0x0284C7) }
        } else {
            th.text_disabled
        };
        let ic_cut = if has_selection {
            if is_dark { rgb(0xF59E0B) } else { rgb(0xD97706) }
        } else {
            th.text_disabled
        };
        let ic_rename = if has_selection {
            if is_dark { rgb(0xA78BFA) } else { rgb(0x7C3AED) }
        } else {
            th.text_disabled
        };
        let ic_new_folder = if !active_on_virtual {
            if is_dark { rgb(0xF5B942) } else { rgb(0xD97706) }
        } else {
            th.text_disabled
        };
        let ic_delete = if has_selection || rb_has_sel {
            if is_dark { rgb(0xF87171) } else { rgb(0xDC2626) }
        } else {
            th.text_disabled
        };
        let ic_props = if !active_on_virtual || pc_has_sel {
            if is_dark { rgb(0x60A5FA) } else { rgb(0x2563EB) }
        } else {
            th.text_disabled
        };

        let mut search_box = div()
            .id("search-box")
            .w(px(search_w))
            .h(px(28.0))
            .flex_shrink_0()
            .px(px(7.0))
            .rounded(px(6.0))
            .bg(th.input_bg)
            .border_1()
            .border_color(if search_focused { th.accent_bg } else { th.border })
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(5.0))
            .cursor_text()
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.context_menu = None;
                this.tab_context_menu = None;
                this.clear_hover_tip();
                this.address_edit = None;
                this.prompt = None;
                this.search_focused = true;
                cx.notify();
            }))
            .child(icons::glyph(icons::SEARCH, 11.0, th.text_muted))
            .child(
                div()
                    .flex_grow(1.0)
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_xs()
                    .text_color(if search_query.is_empty() && !search_focused {
                        th.text_muted
                    } else {
                        th.text
                    })
                    .child(search_display),
            );

        if !search_query.is_empty() {
            search_box = search_box.child(
                div()
                    .id("search-clear")
                    .w(px(18.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(th.text_muted)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clear_search(cx);
                    }))
                    .child("×"),
            );
        }

        let sel_fg = if has_selection {
            th.text
        } else {
            th.text_disabled
        };
        let del_fg = if has_selection || rb_has_sel {
            th.text
        } else {
            th.text_disabled
        };
        let folder_fg = if active_on_virtual {
            th.text_disabled
        } else {
            th.text
        };
        let props_fg = if !active_on_virtual || pc_has_sel {
            th.text
        } else {
            th.text_disabled
        };

        let mut ops_left = div()
            .min_w(px(0.0))
            .overflow_hidden()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(op_gap))
            .child(
                div()
                    .id("op-copy")
                    .flex_shrink_0()
                    .px(px(op_px))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(sel_fg)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.stage_clipboard(ClipboardOp::Copy, cx);
                    }))
                    .child(icons::glyph(icons::COPY, 12.0, ic_copy))
                    .child("Copy"),
            )
            .child(
                div()
                    .id("op-cut")
                    .flex_shrink_0()
                    .px(px(op_px))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(sel_fg)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.stage_clipboard(ClipboardOp::Cut, cx);
                    }))
                    .child(icons::glyph(icons::CUT, 12.0, ic_cut))
                    .child("Cut"),
            )
            .child(
                div()
                    .id("op-paste")
                    .flex_shrink_0()
                    .px(px(op_px))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .bg(if has_clipboard {
                        th.accent_bg
                    } else {
                        th.toolbar_bg
                    })
                    .text_color(if has_clipboard {
                        th.accent_fg
                    } else {
                        th.text_disabled
                    })
                    .hover(move |s| {
                        s.bg(if has_clipboard {
                            th.accent_bg
                        } else {
                            th.row_hover
                        })
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.paste_clipboard(cx);
                    }))
                    .child(icons::glyph(
                        icons::PASTE,
                        12.0,
                        if has_clipboard {
                            th.accent_fg
                        } else {
                            th.text_disabled
                        },
                    ))
                    .child("Paste"),
            );

        if dual_pane {
            ops_left = ops_left
                .child(
                    div()
                        .id("op-copy-other")
                        .flex_shrink_0()
                        .px(px(5.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(th.input_bg)
                        .border_1()
                        .border_color(th.border)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(3.0))
                        .text_color(sel_fg)
                        .hover(move |s| s.bg(th.row_hover))
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.transfer_to_other_pane(ClipboardOp::Copy, cx);
                        }))
                        .child("Copy")
                        .child(icons::glyph(icons::ARROW_RIGHT, 10.0, ic_copy)),
                )
                .child(
                    div()
                        .id("op-move-other")
                        .flex_shrink_0()
                        .px(px(5.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(th.input_bg)
                        .border_1()
                        .border_color(th.border)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(3.0))
                        .text_color(sel_fg)
                        .hover(move |s| s.bg(th.row_hover))
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.transfer_to_other_pane(ClipboardOp::Cut, cx);
                        }))
                        .child("Move")
                        .child(icons::glyph(icons::ARROW_RIGHT, 10.0, ic_cut)),
                )
                .child(
                    div()
                        .id("op-swap")
                        .flex_shrink_0()
                        .w(px(24.0))
                        .h(px(24.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(move |s| s.bg(th.row_hover))
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.swap_panes(cx);
                        }))
                        .child(icons::glyph(icons::SWAP, 12.0, th.text_muted)),
                );
        }

        ops_left = ops_left
            .child(
                div()
                    .id("op-rename")
                    .flex_shrink_0()
                    .px(px(op_px))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(sel_fg)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.open_rename_prompt(cx);
                    }))
                    .child(icons::glyph(icons::RENAME, 12.0, ic_rename))
                    .child(if sel_count > 1 { "Batch" } else { "Rename" }),
            )
            .child(
                div()
                    .id("op-new-folder")
                    .flex_shrink_0()
                    .px(px(op_px))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(folder_fg)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.open_new_folder_prompt(cx);
                    }))
                    .child(icons::glyph(icons::NEW_FOLDER, 12.0, ic_new_folder))
                    .child("New"),
            )
            .child(
                div()
                    .id("op-delete")
                    .flex_shrink_0()
                    .px(px(op_px))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(del_fg)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.delete_selected(cx);
                    }))
                    .child(icons::glyph(icons::DELETE, 12.0, ic_delete))
                    .child(if dual_pane { "Del" } else { "Delete" }),
            )
            .child(
                div()
                    .id("op-props")
                    .flex_shrink_0()
                    .px(px(op_px))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(props_fg)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.open_properties(false);
                    }))
                    .child(icons::glyph(icons::PROPS, 12.0, ic_props))
                    .child("Props"),
            );

        let is_plain_list = view_mode == ViewMode::Details && !details_thumbs;
        let is_details_thumbs = view_mode == ViewMode::Details && details_thumbs;
        let is_grid = view_mode == ViewMode::Grid;
        let is_tiles = view_mode == ViewMode::Tiles;

        let mut toolbar_right = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.0))
            .child(search_box)
            .child(
                div()
                    .id("btn-search-scope")
                    .px(px(6.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(th.input_bg)
                    .border_1()
                    .border_color(th.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(th.text_muted)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.search_scope = match this.search_scope {
                            SearchScope::Global => SearchScope::Folder,
                            SearchScope::Folder => SearchScope::Global,
                        };
                        this.save_config();
                        this.trigger_search(cx);
                    }))
                    .child(icons::glyph(
                        if search_scope == SearchScope::Global {
                            icons::GLOBE
                        } else {
                            icons::FOLDER
                        },
                        11.0,
                        if search_scope == SearchScope::Global {
                            th.file_badge_fg
                        } else {
                            th.folder_badge_fg
                        },
                    ))
                    .child(if search_scope == SearchScope::Global {
                        "All"
                    } else {
                        "Folder"
                    }),
            )
            .child(
                div()
                    .id("btn-favs")
                    .w(px(26.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if show_favs { th.accent_bg } else { th.input_bg })
                    .border_1()
                    .border_color(if show_favs { th.accent_bg } else { th.border })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_favorites_bar = !this.show_favorites_bar;
                        this.save_config();
                        cx.notify();
                    }))
                    .child(icons::glyph(
                        if show_favs {
                            icons::STAR_SOLID
                        } else {
                            icons::STAR_OUTLINE
                        },
                        12.0,
                        if show_favs {
                            th.accent_fg
                        } else {
                            th.folder_badge_fg
                        },
                    )),
            )
            .child(
                div()
                    .id("btn-preview")
                    .px(px(6.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .bg(if show_preview {
                        th.accent_bg
                    } else {
                        th.input_bg
                    })
                    .border_1()
                    .border_color(if show_preview {
                        th.accent_bg
                    } else {
                        th.border
                    })
                    .text_color(if show_preview {
                        th.accent_fg
                    } else {
                        th.text_muted
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.toggle_preview_pane(cx);
                    }))
                    .child(icons::glyph(
                        icons::PREVIEW,
                        12.0,
                        if show_preview {
                            th.accent_fg
                        } else {
                            th.text_muted
                        },
                    ))
                    .child("Inspector"),
            )
            .child(
                div()
                    .id("btn-split")
                    .px(px(6.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .bg(if dual_pane { th.accent_bg } else { th.input_bg })
                    .border_1()
                    .border_color(if dual_pane { th.accent_bg } else { th.border })
                    .text_color(if dual_pane {
                        th.accent_fg
                    } else {
                        th.text_muted
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_dual_pane(cx);
                    }))
                    .child(icons::glyph(
                        if dual_pane && split_horizontal {
                            icons::SPLIT_HORIZONTAL
                        } else {
                            icons::SPLIT
                        },
                        12.0,
                        if dual_pane {
                            th.accent_fg
                        } else {
                            th.text_muted
                        },
                    ))
                    .child("Split"),
            );

        if dual_pane {
            toolbar_right = toolbar_right.child(
                div()
                    .id("btn-split-orient")
                    .px(px(5.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(th.input_bg)
                    .border_1()
                    .border_color(th.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(3.0))
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.toggle_split_orientation(cx);
                    }))
                    .child(icons::glyph(
                        if split_horizontal {
                            icons::SPLIT_HORIZONTAL
                        } else {
                            icons::SPLIT
                        },
                        11.0,
                        th.accent_bg,
                    ))
                    .child(if split_horizontal { "T/B" } else { "L|R" }),
            );
        }

        toolbar_right = toolbar_right
            .child(
                div()
                    .id("btn-view-details")
                    .w(px(26.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if is_plain_list {
                        th.accent_bg
                    } else {
                        th.input_bg
                    })
                    .border_1()
                    .border_color(if is_plain_list {
                        th.accent_bg
                    } else {
                        th.border
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_view_layout(ViewMode::Details, false, cx);
                    }))
                    .child(icons::glyph(
                        icons::LIST_VIEW,
                        13.0,
                        if is_plain_list {
                            th.accent_fg
                        } else {
                            th.text_muted
                        },
                    )),
            )
            .child(
                div()
                    .id("btn-view-details-thumbs")
                    .w(px(26.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if is_details_thumbs {
                        th.accent_bg
                    } else {
                        th.input_bg
                    })
                    .border_1()
                    .border_color(if is_details_thumbs {
                        th.accent_bg
                    } else {
                        th.border
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_view_layout(ViewMode::Details, true, cx);
                    }))
                    .child(icons::glyph(
                        icons::DETAILS_THUMBS,
                        12.0,
                        if is_details_thumbs {
                            th.accent_fg
                        } else {
                            th.text_muted
                        },
                    )),
            )
            .child(
                div()
                    .id("btn-view-grid")
                    .w(px(26.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if is_grid { th.accent_bg } else { th.input_bg })
                    .border_1()
                    .border_color(if is_grid { th.accent_bg } else { th.border })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_view_layout(ViewMode::Grid, false, cx);
                    }))
                    .child(icons::glyph(
                        icons::GRID_VIEW,
                        12.0,
                        if is_grid { th.accent_fg } else { th.text_muted },
                    )),
            )
            .child(
                div()
                    .id("btn-view-tiles")
                    .w(px(26.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if is_tiles { th.accent_bg } else { th.input_bg })
                    .border_1()
                    .border_color(if is_tiles { th.accent_bg } else { th.border })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_view_layout(ViewMode::Tiles, false, cx);
                    }))
                    .child(icons::glyph(
                        icons::TILES_VIEW,
                        12.0,
                        if is_tiles { th.accent_fg } else { th.text_muted },
                    )),
            )
            .child(
                div()
                    .id("btn-checkbox")
                    .w(px(26.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if checkbox_mode {
                        th.accent_bg
                    } else {
                        th.input_bg
                    })
                    .border_1()
                    .border_color(if checkbox_mode {
                        th.accent_bg
                    } else {
                        th.border
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.checkbox_mode = !this.checkbox_mode;
                        this.save_config();
                        cx.notify();
                    }))
                    .child(icons::glyph(
                        if checkbox_mode {
                            icons::CHECKBOX_ON
                        } else {
                            icons::CHECKBOX_OFF
                        },
                        12.0,
                        if checkbox_mode {
                            th.accent_fg
                        } else {
                            th.text_muted
                        },
                    )),
            )
            .child(
                div()
                    .id("btn-hidden")
                    .w(px(26.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if show_hidden {
                        th.accent_bg
                    } else {
                        th.input_bg
                    })
                    .border_1()
                    .border_color(if show_hidden { th.accent_bg } else { th.border })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_hidden(cx);
                    }))
                    .child(icons::glyph(
                        icons::EYE,
                        13.0,
                        if show_hidden {
                            th.accent_fg
                        } else {
                            th.text_muted
                        },
                    )),
            )
            .child(
                div()
                    .id("btn-theme")
                    .px(px(6.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(th.input_bg)
                    .border_1()
                    .border_color(th.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(th.text)
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cycle_theme(cx);
                    }))
                    .child(icons::glyph(icons::PALETTE, 12.0, th.accent_bg))
                    .child(theme_label),
            )
            .child(
                div()
                    .id("btn-settings")
                    .w(px(26.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(th.input_bg)
                    .border_1()
                    .border_color(th.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(move |s| s.bg(th.row_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.clear_hover_tip();
                        this.address_edit = None;
                        this.batch_rename = None;
                        this.tab_context_menu = None;
                        this.open_settings(cx);
                    }))
                    .child(icons::glyph(icons::SETTINGS, 13.0, th.text)),
            );

        let mut right_panel = div()
            .flex_grow(1.0)
            .min_w(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .h(px(42.0))
                    .flex_shrink_0()
                    .w_full()
                    .px(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .bg(th.toolbar_bg)
                    .border_b_1()
                    .border_color(th.border)
                    .text_xs()
                    .child(ops_left)
                    .child(toolbar_right),
            );

        if show_favs {
            right_panel = right_panel.child(self.render_favorites_bar(&current_path, th, cx));
        }

        if let Some(prompt) = prompt_state {
            let prompt_title = match prompt.kind {
                PromptKind::Rename { .. } => "Rename to:",
                PromptKind::NewFolder { .. } => "New folder name:",
                PromptKind::RenameTab { .. } => "Rename tab (blank to reset):",
            };
            right_panel = right_panel.child(
                div()
                    .h(px(38.0))
                    .flex_shrink_0()
                    .w_full()
                    .px(px(14.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .bg(th.row_selected)
                    .border_b_1()
                    .border_color(th.accent_bg)
                    .text_xs()
                    .child(div().text_color(th.text).child(prompt_title))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .max_w(px(360.0))
                            .h(px(26.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .bg(th.bg)
                            .border_1()
                            .border_color(th.accent_bg)
                            .flex()
                            .items_center()
                            .text_color(th.text)
                            .child(format!("{}|", prompt.value)),
                    )
                    .child(
                        div()
                            .id("prompt-ok")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(th.accent_bg)
                            .text_color(th.accent_fg)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.submit_prompt(cx);
                            }))
                            .child("Apply (Enter)"),
                    )
                    .child(
                        div()
                            .id("prompt-cancel")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .text_color(th.text)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prompt = None;
                                cx.notify();
                            }))
                            .child("Cancel (Esc)"),
                    ),
            );
        }

        if let Some((_, label)) = perm_del_state {
            right_panel = right_panel.child(
                div()
                    .h(px(38.0))
                    .flex_shrink_0()
                    .w_full()
                    .px(px(14.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .bg(if is_dark {
                        rgb(0x451212)
                    } else {
                        rgb(0xFEE2E2)
                    })
                    .border_b_1()
                    .border_color(rgb(0xEF4444))
                    .text_xs()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .text_color(if is_dark {
                                rgb(0xFCA5A5)
                            } else {
                                rgb(0x991B1B)
                            })
                            .child(icons::glyph(
                                icons::DELETE,
                                13.0,
                                if is_dark {
                                    rgb(0xF87171)
                                } else {
                                    rgb(0xDC2626)
                                },
                            ))
                            .child(format!(
                                "Permanently delete {label}? This bypasses the Recycle Bin."
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("perm-del-ok")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(rgb(0xDC2626))
                                    .text_color(rgb(0xFFFFFF))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_permanent_delete(cx);
                                    }))
                                    .child("Delete Permanently (Enter)"),
                            )
                            .child(
                                div()
                                    .id("perm-del-cancel")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(th.input_bg)
                                    .text_color(th.text)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pending_perm_delete = None;
                                        cx.notify();
                                    }))
                                    .child("Cancel (Esc)"),
                            ),
                    ),
            );
        }

        let split_area = if !dual_pane {
            div()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .size_full()
                .overflow_hidden()
                .child(self.render_pane(0, th, pane0_left, pane0_w, cx))
        } else if split_horizontal {
            let dragging_split = active_drag == Some(DragDivider::Split);
            let split_handle = div()
                .id("split-divider-h")
                .h(px(SPLIT_DIVIDER_SIZE))
                .flex_shrink_0()
                .w_full()
                .cursor_row_resize()
                .bg(if dragging_split {
                    th.accent_bg
                } else {
                    th.border
                })
                .hover(move |s| s.bg(th.accent_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        if event.click_count == 2 {
                            this.split_ratio = 0.5;
                            this.active_drag = None;
                            this.save_config();
                        } else {
                            this.active_drag = Some(DragDivider::Split);
                        }
                        cx.notify();
                    }),
                );

            div()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .size_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(
                    div()
                        .h(px(pane0_h))
                        .flex_shrink_0()
                        .w_full()
                        .overflow_hidden()
                        .child(self.render_pane(0, th, pane0_left, pane0_w, cx)),
                )
                .child(split_handle)
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .overflow_hidden()
                        .child(self.render_pane(1, th, pane1_left, pane1_w, cx)),
                )
        } else {
            let dragging_split = active_drag == Some(DragDivider::Split);
            let split_handle = div()
                .id("split-divider-v")
                .w(px(SPLIT_DIVIDER_SIZE))
                .flex_shrink_0()
                .h_full()
                .cursor_col_resize()
                .bg(if dragging_split {
                    th.accent_bg
                } else {
                    th.border
                })
                .hover(move |s| s.bg(th.accent_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        if event.click_count == 2 {
                            this.split_ratio = 0.5;
                            this.active_drag = None;
                            this.save_config();
                        } else {
                            this.active_drag = Some(DragDivider::Split);
                        }
                        cx.notify();
                    }),
                );

            div()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .size_full()
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(pane0_w))
                        .flex_shrink_0()
                        .h_full()
                        .overflow_hidden()
                        .child(self.render_pane(0, th, pane0_left, pane0_w, cx)),
                )
                .child(split_handle)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .overflow_hidden()
                        .child(self.render_pane(1, th, pane1_left, pane1_w, cx)),
                )
        };

        let mut main_body = div()
            .flex_grow(1.0)
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(split_area);

        if show_preview {
            let dragging_prev = active_drag == Some(DragDivider::Preview);
            let prev_handle = div()
                .id("preview-divider")
                .w(px(PREVIEW_DIVIDER_W))
                .flex_shrink_0()
                .h_full()
                .cursor_col_resize()
                .bg(if dragging_prev {
                    th.accent_bg
                } else {
                    th.border
                })
                .hover(move |s| s.bg(th.accent_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        if event.click_count == 2 {
                            this.preview_width = 292.0;
                            this.active_drag = None;
                            this.save_config();
                        } else {
                            this.active_drag = Some(DragDivider::Preview);
                        }
                        cx.notify();
                    }),
                );
            main_body = main_body
                .child(prev_handle)
                .child(self.render_preview_pane(th, cx));
        }

        let mut status_left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0));

        if loading {
            status_left = status_left.child("Loading...");
        } else if search_loading {
            status_left = status_left.child("Searching...");
        } else if global_search_active {
            status_left = status_left.child(format!("{count} search results"));
        } else if active_on_this_pc {
            status_left = status_left.child(format!("This PC  •  {drive_count} drives connected"));
        } else if active_on_recycle {
            status_left = status_left.child(format!("Recycle Bin  •  {recycle_count} items"));
        } else {
            let counts_str = if sel_count > 0 {
                format!("{sel_dirs}/{folder_count} folders  •  {sel_files}/{file_count} files")
            } else {
                format!("{folder_count} folders  •  {file_count} files")
            };
            let size_str = if sel_count > 0 {
                format!("{} / {}", format_size(sel_bytes), format_size(total_known_bytes))
            } else {
                format_size(total_known_bytes)
            };
            status_left = status_left.child(counts_str);
            if hidden_count > 0 {
                status_left = status_left.child(
                    div()
                        .id("status-hidden-pill")
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgb(0x7F1D1D))
                        .text_color(rgb(0xFCA5A5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_hidden(cx);
                        }))
                        .child(format!("{hidden_count} hidden")),
                );
            }
            status_left = status_left.child(size_str);
        }

        let mut status_right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .child(clipboard_badge.unwrap_or(status_selection))
            .child(if active_on_virtual {
                "Watch: IDLE"
            } else {
                "Watch: LIVE"
            })
            .child(if everything_online {
                "Everything: ON"
            } else {
                "Everything: OFF"
            });

        if let Some(drv) = active_drive {
            let used = drv.total_bytes.saturating_sub(drv.free_bytes);
            let pct = if drv.total_bytes > 0 {
                (used as f32 / drv.total_bytes as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let fill_color = if pct >= 0.90 {
                rgb(0xEF4444)
            } else {
                th.bar_fill
            };
            status_right = status_right.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(format!("{} free", format_size(drv.free_bytes)))
                    .child(
                        div()
                            .w(px(68.0))
                            .h(px(8.0))
                            .rounded(px(3.0))
                            .bg(th.bar_track)
                            .border_1()
                            .border_color(th.border)
                            .overflow_hidden()
                            .child(div().w(px(66.0 * pct)).h_full().bg(fill_color)),
                    ),
            );
        }

        right_panel = right_panel.child(main_body).child(
            div()
                .h(px(28.0))
                .flex_shrink_0()
                .w_full()
                .px(px(12.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .bg(th.header_bg)
                .border_t_1()
                .border_color(th.border)
                .text_xs()
                .text_color(th.text_muted)
                .child(status_left)
                .child(status_right),
        );

        let dragging_sb = active_drag == Some(DragDivider::Sidebar);
        let sidebar_handle = div()
            .id("sidebar-divider")
            .w(px(SIDEBAR_DIVIDER_W))
            .flex_shrink_0()
            .h_full()
            .cursor_col_resize()
            .bg(if dragging_sb {
                th.accent_bg
            } else {
                th.border
            })
            .hover(move |s| s.bg(th.accent_bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    if event.click_count == 2 {
                        this.sidebar_width = 230.0;
                        this.active_drag = None;
                        this.save_config();
                    } else {
                        this.active_drag = Some(DragDivider::Sidebar);
                    }
                    cx.notify();
                }),
            );

        let mut root = div()
            .id("root-fm")
            .relative()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.pending_item_drag = None;
                    if this.active_drag.is_some() {
                        this.active_drag = None;
                        this.save_config();
                        cx.notify();
                    }
                    if this.marquee.is_some() {
                        this.finish_marquee(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    let p = this.active_pane;
                    this.go_back(p, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    let p = this.active_pane;
                    this.go_forward(p, cx);
                }),
            )
            .flex()
            .flex_row()
            .size_full()
            .bg(th.bg)
            .text_color(th.text)
            .text_sm()
            .child(self.render_sidebar(current_path, th, cx))
            .child(sidebar_handle)
            .child(right_panel);

        if let Some(marquee_el) = self.render_marquee_overlay(th) {
            root = root.child(marquee_el);
        }

        if !type_ahead_text.is_empty() {
            root = root.child(
                div()
                    .absolute()
                    .left(px(sb_w + SIDEBAR_DIVIDER_W + 14.0))
                    .bottom(px(38.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(th.toolbar_bg)
                    .border_1()
                    .border_color(th.accent_bg)
                    .shadow_lg()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_xs()
                    .text_color(th.text)
                    .child(icons::glyph(icons::SEARCH, 11.0, th.accent_bg))
                    .child(format!("Jump: {type_ahead_text}")),
            );
        }

        if let Some(ed) = addr_dropdown {
            let drop_left = if ed.pane_idx == 1 && dual_pane && !split_horizontal {
                pane1_left + 122.0
            } else {
                pane0_left + 122.0
            };
            let drop_w = (if ed.pane_idx == 1 { pane1_w } else { pane0_w } - 140.0)
                .clamp(220.0, 560.0);
            let drop_top = top_chrome_h + if self.tab_bar_bottom { 38.0 } else { 70.0 };
            let sel_sugg = ed.selected_suggestion;
            let p_idx = ed.pane_idx;

            root = root.child(
                div()
                    .id("addr-autocomplete")
                    .absolute()
                    .left(px(drop_left))
                    .top(px(drop_top))
                    .w(px(drop_w))
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .bg(th.toolbar_bg)
                    .border_1()
                    .border_color(th.accent_bg)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(ed.suggestions.into_iter().enumerate().map(|(i, path)| {
                        let is_sel = sel_sugg == Some(i);
                        let target = path.clone();
                        div()
                            .id(("addr-sugg", i))
                            .mx(px(4.0))
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .bg(if is_sel { th.row_selected } else { th.toolbar_bg })
                            .hover(move |s| s.bg(th.row_hover))
                            .text_xs()
                            .text_color(th.text)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.address_edit = None;
                                this.navigate_pane(p_idx, target.clone(), true, cx);
                            }))
                            .child(icons::glyph(icons::FOLDER, 11.0, th.folder_badge_fg))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(path),
                            )
                    })),
            );
        }

        if show_hover_tip {
            if let Some(tip) = hover_tip {
                root = root.child(self.render_hover_tip(&tip, th, window));
            }
        }

        if !self.update_dismissed && settings_modal.is_none() {
            let popup = match self.update_status.clone() {
                updater::UpdateStatus::Available(rel) => {
                    let asset_opt = rel.asset.clone();
                    let ver = rel.version.clone();
                    let box_el = div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .text_color(th.text)
                                .child(format!("Modern FM v{} available", rel.version)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.text_muted)
                                .child(if rel.notes.is_empty() {
                                    "New release published on GitHub.".to_string()
                                } else {
                                    rel.notes
                                }),
                        );
                    let mut btns = div().flex().flex_row().gap(px(8.0));
                    if let Some(asset) = asset_opt {
                        btns = btns.child(
                            div()
                                .id("upd-pop-install")
                                .px(px(12.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .bg(th.accent_bg)
                                .text_color(th.accent_fg)
                                .text_xs()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_update_download(asset.clone(), ver.clone(), cx);
                                }))
                                .child("Download & Install"),
                        );
                    }
                    btns = btns.child(
                        div()
                            .id("upd-pop-later")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(th.input_bg)
                            .border_1()
                            .border_color(th.border)
                            .text_xs()
                            .text_color(th.text_muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.update_dismissed = true;
                                cx.notify();
                            }))
                            .child("Later"),
                    );
                    Some(box_el.child(btns))
                }
                updater::UpdateStatus::Downloading {
                    version,
                    downloaded,
                    total,
                } => {
                    let pct = if total > 0 {
                        ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(div().text_xs().text_color(th.text).child(format!(
                                "Downloading v{version}… {pct:.0}%"
                            )))
                            .child(
                                div()
                                    .w_full()
                                    .h(px(6.0))
                                    .rounded(px(3.0))
                                    .bg(th.bar_track)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .w(px(314.0 * (pct as f32 / 100.0)))
                                            .h_full()
                                            .bg(th.accent_bg),
                                    ),
                            ),
                    )
                }
                updater::UpdateStatus::ReadyToInstall {
                    version,
                    installer_path,
                    is_msi,
                } => Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(th.file_badge_fg)
                                .child(format!("v{version} ready to install.")),
                        )
                        .child(
                            div()
                                .id("upd-pop-restart")
                                .px(px(12.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .bg(th.accent_bg)
                                .text_color(th.accent_fg)
                                .text_xs()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Err(err) = crate::updater::launch_installer_and_exit(
                                        &installer_path,
                                        is_msi,
                                    ) {
                                        this.update_status = updater::UpdateStatus::Error(err);
                                        cx.notify();
                                    }
                                }))
                                .child("Restart & Install"),
                        ),
                ),
                _ => None,
            };

            if let Some(card) = popup {
                root = root.child(
                    div()
                        .id("update-popup")
                        .absolute()
                        .right(px(16.0))
                        .bottom(px(38.0))
                        .w(px(340.0))
                        .p(px(12.0))
                        .rounded(px(8.0))
                        .bg(th.toolbar_bg)
                        .border_1()
                        .border_color(th.accent_bg)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(card),
                );
            }
        }

        if let Some(menu) = context_menu {
            root = root.child(self.render_context_menu(&menu, th, window, cx));
        }

        if let Some(tmenu) = tab_context_menu {
            root = root.child(self.render_tab_context_menu(&tmenu, th, window, cx));
        }

        if let Some(modal) = settings_modal {
            root = root.child(self.render_settings_modal(&modal, th, window, cx));
        }

        if let Some(br) = batch_rename {
            root = root.child(self.render_batch_rename_modal(&br, th, cx));
        }

        if let Some(viewer) = image_viewer {
            root = root.child(self.render_image_viewer(&viewer, th, window, cx));
        }

        root
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1360.0), px(760.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Modern FM".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| FileManager::new(window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
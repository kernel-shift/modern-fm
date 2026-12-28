use gpui::{div, prelude::*, px, Div, Rgba};

pub const THIS_PC: &str = "\u{E7F4}";
pub const DESKTOP: &str = "\u{E7F4}";
pub const DOWNLOADS: &str = "\u{E896}";
pub const DOCUMENTS: &str = "\u{E8A5}";
pub const PICTURES: &str = "\u{EB9F}";
pub const MUSIC: &str = "\u{E8D6}";
pub const VIDEOS: &str = "\u{E714}";
pub const DRIVE: &str = "\u{EDA2}";
pub const FOLDER: &str = "\u{E8B7}";
pub const FOLDER_OPEN: &str = "\u{E838}";

pub const COPY: &str = "\u{E8C8}";
pub const CUT: &str = "\u{E8C6}";
pub const PASTE: &str = "\u{E77F}";
pub const RENAME: &str = "\u{E8AC}";
pub const NEW_FOLDER: &str = "\u{E8F4}";
pub const DELETE: &str = "\u{E74D}";
pub const PROPS: &str = "\u{E946}";
pub const SWAP: &str = "\u{E8AB}";
pub const ARROW_RIGHT: &str = "\u{E72A}";

pub const BACK: &str = "\u{E72B}";
pub const FORWARD: &str = "\u{E72A}";
pub const UP: &str = "\u{E74A}";
pub const REFRESH: &str = "\u{E72C}";
pub const SEARCH: &str = "\u{E721}";
pub const GLOBE: &str = "\u{E774}";
pub const STAR_OUTLINE: &str = "\u{E734}";
pub const STAR_SOLID: &str = "\u{E735}";
pub const PREVIEW: &str = "\u{E8A0}";
pub const SPLIT: &str = "\u{E737}";
pub const LIST_VIEW: &str = "\u{E8FD}";
pub const GRID_VIEW: &str = "\u{F0E2}";
pub const TILES_VIEW: &str = "\u{E80A}";
pub const EYE: &str = "\u{E7B3}";
pub const PALETTE: &str = "\u{E790}";
pub const SETTINGS: &str = "\u{E713}";
pub const SYNC: &str = "\u{E895}";
pub const TERMINAL: &str = "\u{E756}";
pub const ARCHIVE: &str = "\u{F012}";
pub const OPEN_WITH: &str = "\u{E7AC}";
pub const MORE_MENU: &str = "\u{E712}";
pub const SPLIT_HORIZONTAL: &str = "\u{E90E}";
pub const DETAILS_THUMBS: &str = "\u{ECA5}";
pub const LOCK: &str = "\u{E72E}";
pub const CHECKBOX_ON: &str = "\u{E73A}";
pub const CHECKBOX_OFF: &str = "\u{E739}";
pub const WALLPAPER: &str = "\u{E91B}";
pub const PLAY: &str = "\u{E768}";

pub fn glyph(code: &'static str, size: f32, color: Rgba) -> Div {
    div()
        .font_family("Segoe Fluent Icons")
        .text_size(px(size))
        .line_height(px(size))
        .text_color(color)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(code)
}

pub fn quick_link_glyph(label: &str) -> &'static str {
    match label {
        "Desktop" => DESKTOP,
        "Downloads" => DOWNLOADS,
        "Documents" => DOCUMENTS,
        "Pictures" => PICTURES,
        "Music" => MUSIC,
        "Videos" => VIDEOS,
        _ => FOLDER,
    }
}
use gpui::{rgb, Rgba, WindowAppearance};
use serde::{Deserialize, Serialize};

pub const QUICK_SWATCHES: [u32; 12] = [
    0x10B981, // Emerald
    0x2563EB, // Royal Blue
    0x38BDF8, // Sky
    0x8B5CF6, // Violet
    0xEC4899, // Pink
    0xF59E0B, // Amber
    0xEF4444, // Red
    0x14B8A6, // Teal
    0x0F172A, // Slate Dark
    0x18181B, // Zinc Dark
    0xF8FAFC, // Slate Light
    0xFFFBEB, // Warm Cream
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeSelection {
    Auto,
    OpusDark,
    Dark,
    Light,
    Midnight,
    Nord,
    Custom(String),
}

impl ThemeSelection {
    pub fn built_ins() -> [Self; 6] {
        [
            Self::Auto,
            Self::OpusDark,
            Self::Dark,
            Self::Light,
            Self::Midnight,
            Self::Nord,
        ]
    }

    pub fn label(&self, customs: &[CustomTheme]) -> String {
        match self {
            Self::Auto => "Auto".to_string(),
            Self::OpusDark => "Opus Dark".to_string(),
            Self::Dark => "Dark".to_string(),
            Self::Light => "Light".to_string(),
            Self::Midnight => "Midnight".to_string(),
            Self::Nord => "Nord".to_string(),
            Self::Custom(id) => customs
                .iter()
                .find(|c| &c.id == id)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Custom".to_string()),
        }
    }

    pub fn next(&self, customs: &[CustomTheme]) -> Self {
        let mut all: Vec<Self> = Self::built_ins().into_iter().collect();
        for c in customs {
            all.push(Self::Custom(c.id.clone()));
        }
        let pos = all.iter().position(|x| x == self).unwrap_or(0);
        all[(pos + 1) % all.len()].clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSlot {
    Background,
    Sidebar,
    Toolbar,
    Accent,
    Selection,
    Text,
    Border,
}

impl ColorSlot {
    pub fn all() -> [Self; 7] {
        [
            Self::Background,
            Self::Sidebar,
            Self::Toolbar,
            Self::Accent,
            Self::Selection,
            Self::Text,
            Self::Border,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Background => "Window Background",
            Self::Sidebar => "Sidebar",
            Self::Toolbar => "Toolbar & Tabs",
            Self::Accent => "Accent / Buttons",
            Self::Selection => "Row Selection",
            Self::Text => "Primary Text",
            Self::Border => "Borders & Dividers",
        }
    }

    pub fn get(self, ct: &CustomTheme) -> u32 {
        match self {
            Self::Background => ct.bg,
            Self::Sidebar => ct.sidebar_bg,
            Self::Toolbar => ct.toolbar_bg,
            Self::Accent => ct.accent_bg,
            Self::Selection => ct.row_selected,
            Self::Text => ct.text,
            Self::Border => ct.border,
        }
    }

    pub fn set(self, ct: &mut CustomTheme, hex: u32) {
        let clean = hex & 0x00FF_FFFF;
        match self {
            Self::Background => ct.bg = clean,
            Self::Sidebar => ct.sidebar_bg = clean,
            Self::Toolbar => ct.toolbar_bg = clean,
            Self::Accent => ct.accent_bg = clean,
            Self::Selection => ct.row_selected = clean,
            Self::Text => ct.text = clean,
            Self::Border => ct.border = clean,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomTheme {
    pub id: String,
    pub name: String,
    pub is_light: bool,
    pub bg: u32,
    pub sidebar_bg: u32,
    pub toolbar_bg: u32,
    pub accent_bg: u32,
    pub row_selected: u32,
    pub text: u32,
    pub border: u32,
}

impl CustomTheme {
    pub fn default_emerald() -> Self {
        Self {
            id: "emerald-dark".to_string(),
            name: "Emerald Dark".to_string(),
            is_light: false,
            bg: 0x0E1413,
            sidebar_bg: 0x0A0F0E,
            toolbar_bg: 0x131C1A,
            accent_bg: 0x10B981,
            row_selected: 0x17322A,
            text: 0xE6F2EF,
            border: 0x1F2E2B,
        }
    }

    pub fn preview_swatches(&self) -> [u32; 4] {
        [self.bg, self.sidebar_bg, self.accent_bg, self.text]
    }

    pub fn to_theme(&self) -> Theme {
        let header_bg = blend_hex(self.bg, self.toolbar_bg, 0.55);
        let input_bg = blend_hex(self.bg, self.sidebar_bg, 0.50);
        let card_bg = blend_hex(self.bg, self.toolbar_bg, 0.45);
        let row_hover = blend_hex(self.bg, self.row_selected, 0.45);
        let row_selected_hover = blend_hex(self.row_selected, self.accent_bg, 0.22);
        let text_muted = blend_hex(self.text, self.bg, 0.40);
        let text_disabled = blend_hex(self.text, self.bg, 0.68);
        let accent_fg = if is_bright(self.accent_bg) {
            0x0F172A
        } else {
            0xFFFFFF
        };

        let (folder_badge_bg, folder_badge_fg, file_badge_bg, file_badge_fg) = if self.is_light {
            (
                0xFEF3C7,
                0xB45309,
                blend_hex(self.accent_bg, 0xFFFFFF, 0.82),
                self.accent_bg,
            )
        } else {
            (
                0x3A2F1D,
                0xF2B84B,
                blend_hex(self.accent_bg, self.bg, 0.72),
                blend_hex(self.accent_bg, 0xFFFFFF, 0.35),
            )
        };

        Theme {
            bg: rgb(self.bg),
            sidebar_bg: rgb(self.sidebar_bg),
            toolbar_bg: rgb(self.toolbar_bg),
            header_bg: rgb(header_bg),
            input_bg: rgb(input_bg),
            card_bg: rgb(card_bg),
            row_hover: rgb(row_hover),
            row_selected: rgb(self.row_selected),
            row_selected_hover: rgb(row_selected_hover),
            border: rgb(self.border),
            text: rgb(self.text),
            text_muted: rgb(text_muted),
            text_disabled: rgb(text_disabled),
            accent_bg: rgb(self.accent_bg),
            accent_fg: rgb(accent_fg),
            folder_badge_bg: rgb(folder_badge_bg),
            folder_badge_fg: rgb(folder_badge_fg),
            file_badge_bg: rgb(file_badge_bg),
            file_badge_fg: rgb(file_badge_fg),
            tab_active_bg: rgb(self.toolbar_bg),
            tab_inactive_bg: rgb(self.sidebar_bg),
            bar_track: rgb(self.border),
            bar_fill: rgb(self.accent_bg),
        }
    }
}

pub fn format_hex(hex: u32) -> String {
    format!("#{:06X}", hex & 0x00FF_FFFF)
}

pub fn parse_hex(input: &str) -> Option<u32> {
    let clean = input.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    u32::from_str_radix(clean, 16).ok()
}

fn blend_hex(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ar = ((a >> 16) & 0xFF) as f32;
    let ag = ((a >> 8) & 0xFF) as f32;
    let ab = (a & 0xFF) as f32;
    let br = ((b >> 16) & 0xFF) as f32;
    let bg = ((b >> 8) & 0xFF) as f32;
    let bb = (b & 0xFF) as f32;

    let r = (ar + (br - ar) * t).round().clamp(0.0, 255.0) as u32;
    let g = (ag + (bg - ag) * t).round().clamp(0.0, 255.0) as u32;
    let bl = (ab + (bb - ab) * t).round().clamp(0.0, 255.0) as u32;
    (r << 16) | (g << 8) | bl
}

fn is_bright(hex: u32) -> bool {
    let r = ((hex >> 16) & 0xFF) as f32;
    let g = ((hex >> 8) & 0xFF) as f32;
    let b = (hex & 0xFF) as f32;
    (0.299 * r + 0.587 * g + 0.114 * b) > 165.0
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Rgba,
    pub sidebar_bg: Rgba,
    pub toolbar_bg: Rgba,
    pub header_bg: Rgba,
    pub input_bg: Rgba,
    pub card_bg: Rgba,
    pub row_hover: Rgba,
    pub row_selected: Rgba,
    pub row_selected_hover: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub text_muted: Rgba,
    pub text_disabled: Rgba,
    pub accent_bg: Rgba,
    pub accent_fg: Rgba,
    pub folder_badge_bg: Rgba,
    pub folder_badge_fg: Rgba,
    pub file_badge_bg: Rgba,
    pub file_badge_fg: Rgba,
    pub tab_active_bg: Rgba,
    pub tab_inactive_bg: Rgba,
    pub bar_track: Rgba,
    pub bar_fill: Rgba,
}

impl Theme {
    pub fn resolve(
        selection: &ThemeSelection,
        customs: &[CustomTheme],
        appearance: WindowAppearance,
    ) -> Self {
        match selection {
            ThemeSelection::Auto => {
                if matches!(
                    appearance,
                    WindowAppearance::Light | WindowAppearance::VibrantLight
                ) {
                    Self::light()
                } else {
                    Self::opus_dark()
                }
            }
            ThemeSelection::OpusDark => Self::opus_dark(),
            ThemeSelection::Dark => Self::dark(),
            ThemeSelection::Light => Self::light(),
            ThemeSelection::Midnight => Self::midnight(),
            ThemeSelection::Nord => Self::nord(),
            ThemeSelection::Custom(id) => customs
                .iter()
                .find(|c| &c.id == id)
                .map(|c| c.to_theme())
                .unwrap_or_else(Self::opus_dark),
        }
    }

    pub fn preview_swatches_for(
        selection: &ThemeSelection,
        customs: &[CustomTheme],
        appearance: WindowAppearance,
    ) -> [u32; 4] {
        match selection {
            ThemeSelection::Auto => {
                if matches!(
                    appearance,
                    WindowAppearance::Light | WindowAppearance::VibrantLight
                ) {
                    [0xFAFBFD, 0xF2F4F8, 0x2563EB, 0x181C24]
                } else {
                    [0x0E0E10, 0x141417, 0x3B82F6, 0xEAECEF]
                }
            }
            ThemeSelection::OpusDark => [0x0E0E10, 0x141417, 0x3B82F6, 0xEAECEF],
            ThemeSelection::Dark => [0x111318, 0x0D0F14, 0x2E436E, 0xE4E7EF],
            ThemeSelection::Light => [0xFAFBFD, 0xF2F4F8, 0x2563EB, 0x181C24],
            ThemeSelection::Midnight => [0x0B1020, 0x080C18, 0x3B82F6, 0xE6ECFF],
            ThemeSelection::Nord => [0x242933, 0x1E222A, 0x5E81AC, 0xECEFF4],
            ThemeSelection::Custom(id) => customs
                .iter()
                .find(|c| &c.id == id)
                .map(|c| c.preview_swatches())
                .unwrap_or([0x0E0E10, 0x141417, 0x3B82F6, 0xEAECEF]),
        }
    }

    pub fn snapshot_for_custom(
        selection: &ThemeSelection,
        customs: &[CustomTheme],
        appearance: WindowAppearance,
        id: String,
        name: String,
    ) -> CustomTheme {
        match selection {
            ThemeSelection::Custom(cur_id) => {
                if let Some(existing) = customs.iter().find(|c| &c.id == cur_id) {
                    let mut copy = existing.clone();
                    copy.id = id;
                    copy.name = name;
                    return copy;
                }
            }
            ThemeSelection::OpusDark => {
                return CustomTheme {
                    id,
                    name,
                    is_light: false,
                    bg: 0x0E0E10,
                    sidebar_bg: 0x141417,
                    toolbar_bg: 0x1E1E22,
                    accent_bg: 0x3B82F6,
                    row_selected: 0x1E3A5F,
                    text: 0xEAECEF,
                    border: 0x2B2B32,
                };
            }
            ThemeSelection::Light => {
                return CustomTheme {
                    id,
                    name,
                    is_light: true,
                    bg: 0xFAFBFD,
                    sidebar_bg: 0xF2F4F8,
                    toolbar_bg: 0xFFFFFF,
                    accent_bg: 0x2563EB,
                    row_selected: 0xDBE8FF,
                    text: 0x181C24,
                    border: 0xDDE2EC,
                };
            }
            ThemeSelection::Midnight => {
                return CustomTheme {
                    id,
                    name,
                    is_light: false,
                    bg: 0x0B1020,
                    sidebar_bg: 0x080C18,
                    toolbar_bg: 0x10172B,
                    accent_bg: 0x3B82F6,
                    row_selected: 0x1F3563,
                    text: 0xE6ECFF,
                    border: 0x1D2947,
                };
            }
            ThemeSelection::Nord => {
                return CustomTheme {
                    id,
                    name,
                    is_light: false,
                    bg: 0x242933,
                    sidebar_bg: 0x1E222A,
                    toolbar_bg: 0x2E3440,
                    accent_bg: 0x5E81AC,
                    row_selected: 0x3B485E,
                    text: 0xECEFF4,
                    border: 0x3B4252,
                };
            }
            ThemeSelection::Auto => {
                if matches!(
                    appearance,
                    WindowAppearance::Light | WindowAppearance::VibrantLight
                ) {
                    return CustomTheme {
                        id,
                        name,
                        is_light: true,
                        bg: 0xFAFBFD,
                        sidebar_bg: 0xF2F4F8,
                        toolbar_bg: 0xFFFFFF,
                        accent_bg: 0x2563EB,
                        row_selected: 0xDBE8FF,
                        text: 0x181C24,
                        border: 0xDDE2EC,
                    };
                }
                return CustomTheme {
                    id,
                    name,
                    is_light: false,
                    bg: 0x0E0E10,
                    sidebar_bg: 0x141417,
                    toolbar_bg: 0x1E1E22,
                    accent_bg: 0x3B82F6,
                    row_selected: 0x1E3A5F,
                    text: 0xEAECEF,
                    border: 0x2B2B32,
                };
            }
            ThemeSelection::Dark => {}
        }

        CustomTheme {
            id,
            name,
            is_light: false,
            bg: 0x111318,
            sidebar_bg: 0x0D0F14,
            toolbar_bg: 0x161922,
            accent_bg: 0x2E436E,
            row_selected: 0x26324D,
            text: 0xE4E7EF,
            border: 0x222633,
        }
    }

    pub fn opus_dark() -> Self {
        Self {
            bg: rgb(0x0E0E10),
            sidebar_bg: rgb(0x141417),
            toolbar_bg: rgb(0x1E1E22),
            header_bg: rgb(0x18181C),
            input_bg: rgb(0x121216),
            card_bg: rgb(0x1A1A1F),
            row_hover: rgb(0x23262E),
            row_selected: rgb(0x1E3A5F),
            row_selected_hover: rgb(0x264A78),
            border: rgb(0x2B2B32),
            text: rgb(0xEAECEF),
            text_muted: rgb(0x9499A6),
            text_disabled: rgb(0x525661),
            accent_bg: rgb(0x3B82F6),
            accent_fg: rgb(0xFFFFFF),
            folder_badge_bg: rgb(0x332A1A),
            folder_badge_fg: rgb(0xF5B942),
            file_badge_bg: rgb(0x1B2638),
            file_badge_fg: rgb(0x60A5FA),
            tab_active_bg: rgb(0x25272E),
            tab_inactive_bg: rgb(0x141417),
            bar_track: rgb(0x2A2D36),
            bar_fill: rgb(0x3B82F6),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg: rgb(0x111318),
            sidebar_bg: rgb(0x0d0f14),
            toolbar_bg: rgb(0x161922),
            header_bg: rgb(0x13161e),
            input_bg: rgb(0x10131a),
            card_bg: rgb(0x181c26),
            row_hover: rgb(0x1a1e29),
            row_selected: rgb(0x26324d),
            row_selected_hover: rgb(0x2d3b5c),
            border: rgb(0x222633),
            text: rgb(0xe4e7ef),
            text_muted: rgb(0x8b93a7),
            text_disabled: rgb(0x4b5263),
            accent_bg: rgb(0x2e436e),
            accent_fg: rgb(0xe4e7ef),
            folder_badge_bg: rgb(0x3a2f1d),
            folder_badge_fg: rgb(0xf2b84b),
            file_badge_bg: rgb(0x1f283a),
            file_badge_fg: rgb(0x7aa2f7),
            tab_active_bg: rgb(0x161922),
            tab_inactive_bg: rgb(0x0d0f14),
            bar_track: rgb(0x222736),
            bar_fill: rgb(0x4f86f7),
        }
    }

    pub fn light() -> Self {
        Self {
            bg: rgb(0xfafbfd),
            sidebar_bg: rgb(0xf2f4f8),
            toolbar_bg: rgb(0xffffff),
            header_bg: rgb(0xf5f7fa),
            input_bg: rgb(0xf1f3f7),
            card_bg: rgb(0xf2f5fa),
            row_hover: rgb(0xeef2f8),
            row_selected: rgb(0xdbe8ff),
            row_selected_hover: rgb(0xcde0ff),
            border: rgb(0xdde2ec),
            text: rgb(0x181c24),
            text_muted: rgb(0x5c6475),
            text_disabled: rgb(0xb0b7c6),
            accent_bg: rgb(0x2563eb),
            accent_fg: rgb(0xffffff),
            folder_badge_bg: rgb(0xfef3c7),
            folder_badge_fg: rgb(0xb45309),
            file_badge_bg: rgb(0xe0ecff),
            file_badge_fg: rgb(0x1d4ed8),
            tab_active_bg: rgb(0xffffff),
            tab_inactive_bg: rgb(0xe9edf5),
            bar_track: rgb(0xdbe1ec),
            bar_fill: rgb(0x2563eb),
        }
    }

    pub fn midnight() -> Self {
        Self {
            bg: rgb(0x0b1020),
            sidebar_bg: rgb(0x080c18),
            toolbar_bg: rgb(0x10172b),
            header_bg: rgb(0x0e1426),
            input_bg: rgb(0x0a0f1e),
            card_bg: rgb(0x131c35),
            row_hover: rgb(0x16213d),
            row_selected: rgb(0x1f3563),
            row_selected_hover: rgb(0x27427a),
            border: rgb(0x1d2947),
            text: rgb(0xe6ecff),
            text_muted: rgb(0x8899bf),
            text_disabled: rgb(0x465578),
            accent_bg: rgb(0x3b82f6),
            accent_fg: rgb(0xffffff),
            folder_badge_bg: rgb(0x3b2f16),
            folder_badge_fg: rgb(0xfbbf24),
            file_badge_bg: rgb(0x1a2d54),
            file_badge_fg: rgb(0x60a5fa),
            tab_active_bg: rgb(0x10172b),
            tab_inactive_bg: rgb(0x080c18),
            bar_track: rgb(0x1b2745),
            bar_fill: rgb(0x38bdf8),
        }
    }

    pub fn nord() -> Self {
        Self {
            bg: rgb(0x242933),
            sidebar_bg: rgb(0x1e222a),
            toolbar_bg: rgb(0x2e3440),
            header_bg: rgb(0x292f3a),
            input_bg: rgb(0x232832),
            card_bg: rgb(0x2e3440),
            row_hover: rgb(0x333a47),
            row_selected: rgb(0x3b485e),
            row_selected_hover: rgb(0x43526b),
            border: rgb(0x3b4252),
            text: rgb(0xeceff4),
            text_muted: rgb(0x9aa5b8),
            text_disabled: rgb(0x5c6678),
            accent_bg: rgb(0x5e81ac),
            accent_fg: rgb(0xeceff4),
            folder_badge_bg: rgb(0x433b2e),
            folder_badge_fg: rgb(0xebcb8b),
            file_badge_bg: rgb(0x2e3d4f),
            file_badge_fg: rgb(0x88c0d0),
            tab_active_bg: rgb(0x2e3440),
            tab_inactive_bg: rgb(0x1e222a),
            bar_track: rgb(0x3b4252),
            bar_fill: rgb(0x88c0d0),
        }
    }
}
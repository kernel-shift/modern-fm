use crate::theme::{CustomTheme, ThemeSelection};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteItem {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme: ThemeSelection,
    pub custom_themes: Vec<CustomTheme>,
    pub view_mode: String,
    pub thumb_size: u32,
    pub font_size: u32,
    pub show_hidden: bool,
    pub show_system_files: bool,
    pub checkbox_mode: bool,
    pub row_stripes: bool,
    pub grid_lines: bool,
    pub dual_pane: bool,
    pub split_horizontal: bool,
    pub split_ratio: f32,
    pub sidebar_width: f32,
    pub preview_width: f32,
    pub tab_bar_bottom: bool,
    pub search_scope: String,
    pub start_in_this_pc: bool,
    pub remember_last_folders: bool,
    pub last_left_path: String,
    pub last_right_path: String,
    pub favorites: Vec<FavoriteItem>,
    pub show_favorites_bar: bool,
    pub show_preview_pane: bool,
    pub auto_check_updates: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeSelection::Auto,
            custom_themes: vec![CustomTheme::default_emerald()],
            view_mode: "details".to_string(),
            thumb_size: 128,
            font_size: 12,
            show_hidden: false,
            show_system_files: false,
            checkbox_mode: false,
            row_stripes: true,
            grid_lines: false,
            dual_pane: false,
            split_horizontal: false,
            split_ratio: 0.5,
            sidebar_width: 230.0,
            preview_width: 292.0,
            tab_bar_bottom: false,
            search_scope: "global".to_string(),
            start_in_this_pc: true,
            remember_last_folders: true,
            last_left_path: "This PC".to_string(),
            last_right_path: "This PC".to_string(),
            favorites: Vec::new(),
            show_favorites_bar: true,
            show_preview_pane: false,
            auto_check_updates: true,
        }
    }
}

impl AppConfig {
    pub fn file_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let dir = PathBuf::from(appdata).join("ModernFM");
            let _ = std::fs::create_dir_all(&dir);
            return dir.join("config.json");
        }
        PathBuf::from("modern_fm_config.json")
    }

    pub fn backup_path() -> PathBuf {
        if let Ok(home) = std::env::var("USERPROFILE") {
            let desktop = PathBuf::from(&home).join("Desktop");
            if desktop.is_dir() {
                return desktop.join("ModernFM_config_backup.json");
            }
            let onedrive_desktop = PathBuf::from(&home).join("OneDrive").join("Desktop");
            if onedrive_desktop.is_dir() {
                return onedrive_desktop.join("ModernFM_config_backup.json");
            }
            return PathBuf::from(home).join("ModernFM_config_backup.json");
        }
        PathBuf::from("ModernFM_config_backup.json")
    }

    pub fn load() -> Self {
        let path = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<Self>(&raw) {
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = Self::file_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    pub fn export_backup(&self) -> Result<String, String> {
        let dst = Self::backup_path();
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&dst, json).map_err(|e| e.to_string())?;
        Ok(dst.to_string_lossy().to_string())
    }

    pub fn import_backup() -> Result<Self, String> {
        let src = Self::backup_path();
        let raw = std::fs::read_to_string(&src)
            .map_err(|_| format!("Backup not found: {}", src.to_string_lossy()))?;
        let cfg: Self = serde_json::from_str(&raw).map_err(|e| format!("Invalid backup: {e}"))?;
        cfg.save();
        Ok(cfg)
    }
}
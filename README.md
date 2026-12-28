<img width="1917" height="1078" alt="image" src="https://github.com/user-attachments/assets/11326028-b615-4a28-a106-7b3c1e1bda54" /># Modern FM

A fast, native Windows file manager built with **Rust** and **GPUI**.

## Download

Grab the latest portable **`ModernFM.exe`** from the [Releases](https://github.com/kernel-shift/modern-fm/releases/latest) page.

> **Tip:** Place `ModernFM.exe` in a user-writable folder (such as `Downloads`, `Desktop`, or a custom folder under your user profile) so the built-in auto-updater can replace it without admin prompts.

## Features

- **Multiple Views:** Details, Details + Thumbnails, Grid (with resizable thumbnail slider from `48px` to `320px`), and Tiles — plus optional check-box mode, row stripes, and grid lines.
- **Dual-Pane & Tabs:** Side-by-side (`L|R`) or stacked (`T/B`) split panes with draggable dividers, multi-tab browsing with tab locking, colors, custom titles, top/bottom tab bar placement, and reopen-closed-tab support.
- **Native Windows Integration:** `SHGetKnownFolderPath` Quick Access (supports OneDrive/redirected folders), lazy-expanding Folder Tree, live directory watching, Windows Shell drag & drop and clipboard, `Shift+Right-Click` native Windows Shell menu, localized `desktop.ini` folder names, and Explorer-style hidden `.lnk`/`.url` extensions.
- **Fast Search & Folder Sizes:** Optional [Everything](https://www.voidtools.com/) integration for instant global search (or current-folder filtering) plus background folder size calculation.
- **Inspector & Hover Info-Tips:** Toggleable right-side Inspector pane with image dimensions, text/code previews, and drive stats, plus floating hover info-tips across Details, Tiles, Grid, and Recycle Bin.
- **Built-in Recycle Bin:** Restore selected/all items, delete permanently, empty Recycle Bin, and fallback support via Windows Shell when `$I` metadata is missing.
- **File Tools:** Built-in image viewer, multi-file batch rename, ZIP compress/extract, set-as-desktop-wallpaper, open in Terminal, and persistent Favorites bar.
- **Themes, Text Size & Auto-Updates:** Built-in and custom hex-editable themes, adjustable text size (`11px`, `12px`, `14px`, `16px`), config backup/restore (`%APPDATA%\ModernFM\config.json`), and a GitHub auto-updater (`Settings → Updates`).

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+L` / `Alt+D` | Edit address bar (with autocomplete) |
| `Ctrl+F` | Focus search / filter |
| `Ctrl+1` / `2` / `3` / `4` | Switch view (Details / Det+Thumbs / Grid / Tiles) |
| `Ctrl+\` / `Ctrl+Shift+\` | Toggle split pane / toggle `L\|R` vs `T/B` |
| `Tab` | Switch active pane (dual-pane mode) |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | New tab / close tab / reopen closed tab |
| `Ctrl+P` | Toggle Inspector pane |
| `Ctrl+D` | Pin or unpin current folder to Favorites |
| `Ctrl+Shift+N` | New folder |
| `F2` | Rename (or Batch Rename when multiple items are selected) |
| `Delete` / `Shift+Delete` | Recycle Bin / permanent delete |
| `Alt+Left` / `Right` / `Up` | Back / Forward / Parent folder |
| `Alt+Enter` | Properties |
| `Shift+Right-Click` | Native Windows Shell context menu |
| `Ctrl+,` | Open Preferences |

## Build From Source

Requires **Rust** (edition 2024) on Windows 10/11:

```powershell
git clone [https://github.com/kernel-shift/modern-fm.git](https://github.com/kernel-shift/modern-fm.git)
cd modern-fm
cargo build --release
```

The compiled executable will be at `target\release\modern_fm.exe`.

## License

Add a `LICENSE` file (e.g., MIT) if you plan to accept contributions or allow redistribution.

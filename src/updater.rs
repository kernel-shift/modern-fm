use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const REPO_OWNER: &str = "kernel-shift";
const REPO_NAME: &str = "modern-fm";

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAssetInfo {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub html_url: String,
    pub notes: String,
    pub published_at: String,
    pub asset: Option<ReleaseAssetInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateReleaseInfo),
    Downloading {
        version: String,
        downloaded: u64,
        total: u64,
    },
    ReadyToInstall {
        version: String,
        installer_path: PathBuf,
        is_msi: bool,
    },
    Error(String),
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: Option<String>,
    html_url: Option<String>,
    body: Option<String>,
    published_at: Option<String>,
    assets: Option<Vec<GhAsset>>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
}

pub fn normalize_version(raw: &str) -> String {
    raw.trim()
        .trim_start_matches(['v', 'V'])
        .split('-')
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> Vec<u64> {
        normalize_version(s)
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let va = parse(a);
    let vb = parse(b);
    let len = va.len().max(vb.len());
    for i in 0..len {
        let xa = va.get(i).copied().unwrap_or(0);
        let xb = vb.get(i).copied().unwrap_or(0);
        if xa != xb {
            return xa.cmp(&xb);
        }
    }
    std::cmp::Ordering::Equal
}

fn pick_best_asset(assets: &[GhAsset]) -> Option<ReleaseAssetInfo> {
    let pick = |pred: fn(&str) -> bool| -> Option<ReleaseAssetInfo> {
        assets
            .iter()
            .find(|a| pred(&a.name.to_ascii_lowercase()))
            .map(|a| ReleaseAssetInfo {
                name: a.name.clone(),
                download_url: a.browser_download_url.clone(),
                size: a.size.unwrap_or(0),
            })
    };

    // Prefer per-user/Windows MSI installer first, then portable ModernFM.exe, then any .exe.
    pick(|n| n.ends_with(".msi"))
        .or_else(|| pick(|n| n == "modernfm.exe" || n == "modern_fm.exe"))
        .or_else(|| pick(|n| n.ends_with(".exe")))
}

pub fn check_latest_release() -> Result<Option<UpdateReleaseInfo>, String> {
    let url = format!("https://api.github.com/repos/{REPO_OWNER}/{REPO_NAME}/releases/latest");
    let script = format!(
        "$ProgressPreference = 'SilentlyContinue'; \
            $hdr = @{{ 'User-Agent' = 'ModernFM/{CURRENT_VERSION}'; 'Accept' = 'application/vnd.github+json' }}; \
            (Invoke-RestMethod -Uri '{url}' -Headers $hdr -TimeoutSec 15) | ConvertTo-Json -Depth 6 -Compress"
    );

    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to launch PowerShell: {e}"))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if err.contains("404") || err.is_empty() {
            return Ok(None);
        }
        return Err(format!("GitHub check failed: {err}"));
    }

    let raw = String::from_utf8_lossy(&out.stdout);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let rel: GhRelease =
        serde_json::from_str(trimmed).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;

    let tag_name = rel.tag_name.unwrap_or_default();
    let version = normalize_version(&tag_name);
    if version.is_empty() {
        return Ok(None);
    }

    if compare_versions(&version, CURRENT_VERSION) != std::cmp::Ordering::Greater {
        return Ok(None);
    }

    let asset = rel.assets.as_deref().and_then(pick_best_asset);
    let notes = rel
        .body
        .unwrap_or_default()
        .trim()
        .chars()
        .take(1600)
        .collect();

    Ok(Some(UpdateReleaseInfo {
        version,
        tag_name,
        html_url: rel
            .html_url
            .unwrap_or_else(|| format!("https://github.com/{REPO_OWNER}/{REPO_NAME}/releases")),
        notes,
        published_at: rel.published_at.unwrap_or_default(),
        asset,
    }))
}

pub fn updates_temp_dir() -> PathBuf {
    let dir = std::env::var("APPDATA")
        .map(|a| PathBuf::from(a).join("ModernFM").join("updates"))
        .unwrap_or_else(|_| std::env::temp_dir().join("ModernFM_updates"));
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn download_update_asset(
    asset: &ReleaseAssetInfo,
    on_progress: impl Fn(u64, u64),
) -> Result<PathBuf, String> {
    let safe_name: String = asset
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let file_name = if safe_name.is_empty() {
        "ModernFM_update.exe".to_string()
    } else {
        safe_name
    };
    let dest = updates_temp_dir().join(&file_name);
    let dest_str = dest.to_string_lossy().replace('\'', "''");
    let url_str = asset.download_url.replace('\'', "''");

    let script = format!(
        "$ProgressPreference = 'SilentlyContinue'; \
            $hdr = @{{ 'User-Agent' = 'ModernFM/{CURRENT_VERSION}' }}; \
            Invoke-WebRequest -Uri '{url_str}' -Headers $hdr -OutFile '{dest_str}' -TimeoutSec 300"
    );

    let mut child = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to start download: {e}"))?;

    let expected = asset.size;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Err("Download failed from GitHub Releases".to_string());
                }
                break;
            }
            Ok(None) => {
                let cur = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
                on_progress(cur, expected);
                std::thread::sleep(std::time::Duration::from_millis(180));
            }
            Err(e) => return Err(format!("Download monitor error: {e}")),
        }
    }

    let final_size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    if final_size == 0 {
        return Err("Downloaded file is empty".to_string());
    }
    on_progress(final_size, expected.max(final_size));
    Ok(dest)
}

pub fn launch_installer_and_exit(installer_path: &PathBuf, is_msi: bool) -> Result<(), String> {
    let pid = std::process::id();
    let script_path = updates_temp_dir().join("apply_update.ps1");
    let installer_escaped = installer_path.to_string_lossy().replace('\'', "''");

    let current_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ModernFM.exe"));
    let exe_escaped = current_exe.to_string_lossy().replace('\'', "''");

    let action_block = if is_msi {
        format!(
            "$p = Start-Process -FilePath 'msiexec.exe' -ArgumentList '/i \"{installer_escaped}\" /passive /norestart' -PassThru -Wait; \
                if (Test-Path '{exe_escaped}') {{ Start-Process -FilePath '{exe_escaped}' }}"
        )
    } else {
        format!(
            "Copy-Item -Path '{installer_escaped}' -Destination '{exe_escaped}' -Force; \
                Start-Process -FilePath '{exe_escaped}'"
        )
    };

    let ps_script = format!(
        "$ErrorActionPreference = 'SilentlyContinue'\r\n\
            for ($i = 0; $i -lt 60; $i++) {{\r\n\
            if (-not (Get-Process -Id {pid} -ErrorAction SilentlyContinue)) {{ break }}\r\n\
                Start-Sleep -Milliseconds 250\r\n\
            }}\r\n\
            Start-Sleep -Milliseconds 300\r\n\
            {action_block}\r\n\
            Remove-Item -LiteralPath $MyInvocation.MyCommand.Path -Force\r\n"
    );

    fs::write(&script_path, ps_script).map_err(|e| format!("Failed to write updater script: {e}"))?;

    Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
            &script_path.to_string_lossy(),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to launch updater helper: {e}"))?;

    std::process::exit(0);
}
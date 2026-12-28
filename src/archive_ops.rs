use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn is_supported_archive(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [
        ".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".zst",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn unique_path(dir: &Path, stem: &str, ext_with_dot: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{stem}{ext_with_dot}"));
    let mut n = 2usize;
    while candidate.exists() {
        candidate = dir.join(format!("{stem} ({n}){ext_with_dot}"));
        n += 1;
    }
    candidate
}

fn add_entry_recursive(
    zip: &mut ZipWriter<BufWriter<File>>,
    src: &Path,
    rel_name: &str,
    skip_output: &Path,
) -> Result<(), String> {
    if src == skip_output {
        return Ok(());
    }

    if src.is_dir() {
        let dir_name = if rel_name.ends_with('/') {
            rel_name.to_string()
        } else {
            format!("{rel_name}/")
        };
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.add_directory(&dir_name, opts)
            .map_err(|e| format!("Failed adding folder {dir_name}: {e}"))?;

        let rd = fs::read_dir(src).map_err(|e| format!("Cannot read {}: {e}", src.display()))?;
        for entry in rd.flatten() {
            let child_path = entry.path();
            let child_name = entry.file_name().to_string_lossy().to_string();
            let child_rel = format!("{dir_name}{child_name}");
            add_entry_recursive(zip, &child_path, &child_rel, skip_output)?;
        }
    } else if src.is_file() {
        let len = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .large_file(len >= 0xFFFF_FFFF);

        zip.start_file(rel_name, opts)
            .map_err(|e| format!("Failed starting {rel_name}: {e}"))?;
        let mut f =
            File::open(src).map_err(|e| format!("Cannot open {}: {e}", src.display()))?;
        io::copy(&mut f, zip).map_err(|e| format!("Failed compressing {rel_name}: {e}"))?;
    }

    Ok(())
}

/// Compresses one or more files/folders into a new `.zip` file inside `dst_dir`.
pub fn compress_to_zip(src_paths: &[String], dst_dir: &str) -> Result<String, String> {
    if src_paths.is_empty() {
        return Err("No items selected".to_string());
    }

    let out_dir = Path::new(dst_dir);
    let base_stem = if src_paths.len() == 1 {
        let p = Path::new(&src_paths[0]);
        if p.is_dir() {
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Archive".to_string())
        } else {
            p.file_stem()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Archive".to_string())
        }
    } else {
        out_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Archive".to_string())
    };

    let zip_path = unique_path(out_dir, &base_stem, ".zip");
    let file =
        File::create(&zip_path).map_err(|e| format!("Cannot create archive: {e}"))?;
    let mut zip = ZipWriter::new(BufWriter::new(file));

    for raw in src_paths {
        let p = Path::new(raw);
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        if let Err(err) = add_entry_recursive(&mut zip, p, &name, &zip_path) {
            let _ = fs::remove_file(&zip_path);
            return Err(err);
        }
    }

    let mut writer = zip
        .finish()
        .map_err(|e| format!("Failed finalizing archive: {e}"))?;
    writer
        .flush()
        .map_err(|e| format!("Failed flushing archive: {e}"))?;

    let created_name = zip_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Archive.zip".to_string());
    Ok(created_name)
}

fn extract_zip_native(src: &Path, target_dir: &Path) -> Result<usize, String> {
    let file = File::open(src).map_err(|e| format!("Cannot open archive: {e}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| format!("Invalid or unsupported ZIP: {e}"))?;

    let mut count = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed reading entry #{i}: {e}"))?;

        let Some(rel_path) = entry.enclosed_name() else {
            continue;
        };
        let out_path = target_dir.join(rel_path);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Cannot create directory {}: {e}", out_path.display()))?;
        } else {
            if let Some(p) = out_path.parent() {
                fs::create_dir_all(p)
                    .map_err(|e| format!("Cannot create parent folder: {e}"))?;
            }
            let mut out_file = File::create(&out_path)
                .map_err(|e| format!("Cannot write {}: {e}", out_path.display()))?;
            io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("Failed extracting {}: {e}", out_path.display()))?;
        }
        count += 1;
    }

    Ok(count)
}

fn count_tree(dir: &Path, limit: usize) -> usize {
    let mut total = 0usize;
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in rd.flatten() {
        total += 1;
        if total >= limit {
            return total;
        }
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            total += count_tree(&entry.path(), limit.saturating_sub(total));
        }
    }
    total
}

fn run_silent_tool(exe: &Path, args: &[&str], work_dir: &Path) -> Result<(), Option<String>> {
    let output = Command::new(exe)
        .args(args)
        .current_dir(work_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    match output {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let msg = if err.is_empty() {
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            } else {
                err
            };
            Err(Some(if msg.is_empty() {
                format!("Exit code {:?}", out.status.code())
            } else {
                msg.lines().next().unwrap_or("Extraction failed").to_string()
            }))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(None),
        Err(e) => Err(Some(e.to_string())),
    }
}

fn extract_with_external_tools(src: &Path, target_dir: &Path) -> Result<(), String> {
    let src_str = src.to_string_lossy().to_string();
    let is_rar = src_str.to_ascii_lowercase().ends_with(".rar");

    let mut tools: Vec<(PathBuf, Vec<&str>)> = Vec::new();

    if is_rar {
        for p in [
            r"C:\Program Files\WinRAR\UnRAR.exe",
            r"C:\Program Files (x86)\WinRAR\UnRAR.exe",
        ] {
            let pb = PathBuf::from(p);
            if pb.exists() {
                tools.push((pb, vec!["x", "-y", "-o+", "-p-", &src_str]));
            }
        }
        tools.push((
            PathBuf::from("UnRAR.exe"),
            vec!["x", "-y", "-o+", "-p-", &src_str],
        ));
    }

    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let nana = PathBuf::from(local_app)
            .join("Microsoft")
            .join("WindowsApps")
            .join("NanaZipC.exe");
        if nana.exists() {
            tools.push((nana, vec!["x", "-y", "-aoa", "-p", &src_str]));
        }
    }
    tools.push((
        PathBuf::from("NanaZipC.exe"),
        vec!["x", "-y", "-aoa", "-p", &src_str],
    ));

    for p in [
        r"C:\Program Files\7-Zip\7z.exe",
        r"C:\Program Files (x86)\7-Zip\7z.exe",
    ] {
        let pb = PathBuf::from(p);
        if pb.exists() {
            tools.push((pb, vec!["x", "-y", "-aoa", "-p", &src_str]));
        }
    }
    tools.push((
        PathBuf::from("7z.exe"),
        vec!["x", "-y", "-aoa", "-p", &src_str],
    ));

    // Windows 11 built-in libarchive tar.exe fallback (handles .rar, .7z, .tar, .gz, .xz, .zip)
    tools.push((PathBuf::from("tar.exe"), vec!["-xf", &src_str]));

    let mut last_err: Option<String> = None;
    for (exe, args) in tools {
        match run_silent_tool(&exe, &args, target_dir) {
            Ok(()) => return Ok(()),
            Err(Some(msg)) => last_err = Some(msg),
            Err(None) => {}
        }
    }

    Err(last_err.unwrap_or_else(|| {
        "No compatible extractor found (install NanaZip, 7-Zip, or WinRAR)".to_string()
    }))
}

/// Extracts `.zip` natively and `.rar` / `.7z` / `.tar` / `.gz` / `.bz2` / `.xz` / `.zst`
/// silently via WinRAR/NanaZip/7-Zip/Windows `tar.exe`.
pub fn extract_zip(archive_path: &str, to_subfolder: bool) -> Result<(String, usize), String> {
    let src = Path::new(archive_path);
    let parent = src
        .parent()
        .ok_or_else(|| "Invalid archive path".to_string())?;

    let before_names: HashSet<OsString> = if !to_subfolder {
        fs::read_dir(parent)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name())
            .collect()
    } else {
        HashSet::new()
    };

    let target_dir = if to_subfolder {
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Extracted".to_string());
        let folder = unique_path(parent, &stem, "");
        fs::create_dir_all(&folder)
            .map_err(|e| format!("Cannot create output folder: {e}"))?;
        folder
    } else {
        parent.to_path_buf()
    };

    let is_zip = archive_path.to_ascii_lowercase().ends_with(".zip");
    let count_res = if is_zip {
        match extract_zip_native(src, &target_dir) {
            Ok(n) => Ok(n),
            Err(_) => extract_with_external_tools(src, &target_dir).map(|()| {
                if to_subfolder {
                    count_tree(&target_dir, 50_000).max(1)
                } else {
                    count_new_entries(&target_dir, &before_names)
                }
            }),
        }
    } else {
        extract_with_external_tools(src, &target_dir).map(|()| {
            if to_subfolder {
                count_tree(&target_dir, 50_000).max(1)
            } else {
                count_new_entries(&target_dir, &before_names)
            }
        })
    };

    match count_res {
        Ok(count) => {
            let label = target_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| target_dir.to_string_lossy().to_string());
            Ok((label, count))
        }
        Err(err) => {
            if to_subfolder {
                let _ = fs::remove_dir_all(&target_dir);
            }
            Err(err)
        }
    }
}

fn count_new_entries(dir: &Path, before: &HashSet<OsString>) -> usize {
    let mut added = 0usize;
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            if !before.contains(&entry.file_name()) {
                added += 1;
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    added += count_tree(&entry.path(), 50_000);
                }
            }
        }
    }
    added.max(1)
}
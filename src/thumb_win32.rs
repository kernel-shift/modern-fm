use gpui::{Image, ImageFormat};
use std::collections::VecDeque;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDIBits, GetObjectW,
    SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Controls::IImageList;
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW, SHGetImageList,
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES,
    SHIL_EXTRALARGE, SHIL_JUMBO, SHIL_LARGE, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, GetIconInfo, DI_NORMAL, HICON, ICONINFO,
};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ThumbKey {
    pub path: String,
    pub size: u32,
    pub icon_only: bool,
}

struct ThumbJob {
    key: ThumbKey,
    generation: u64,
}

pub struct ThumbResult {
    pub key: ThumbKey,
    pub image: Option<Arc<Image>>,
}

struct QueueState {
    jobs: VecDeque<ThumbJob>,
}

pub struct ThumbPool {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    generation: Arc<AtomicU64>,
}

impl ThumbPool {
    pub fn start(worker_count: usize) -> (Self, flume::Receiver<ThumbResult>) {
        let queue = Arc::new((
            Mutex::new(QueueState {
                jobs: VecDeque::with_capacity(256),
            }),
            Condvar::new(),
        ));
        let generation = Arc::new(AtomicU64::new(1));
        let (tx, rx) = flume::unbounded();

        for idx in 0..worker_count {
            let q = Arc::clone(&queue);
            let gen_ref = Arc::clone(&generation);
            let tx_clone = tx.clone();

            let _ = std::thread::Builder::new()
                .name(format!("thumb-sta-{idx}"))
                .spawn(move || {
                    let com_ok =
                        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();

                    loop {
                        let job = {
                            let (lock, cvar) = &*q;
                            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                            while state.jobs.is_empty() {
                                state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
                            }
                            let Some(next) = state.jobs.pop_back() else {
                                continue;
                            };
                            next
                        };

                        if job.generation != gen_ref.load(Ordering::Relaxed) {
                            continue;
                        }

                        let img = extract_shell_thumbnail(
                            &job.key.path,
                            job.key.size,
                            job.key.icon_only,
                        )
                        .map(|png_bytes| Arc::new(Image::from_bytes(ImageFormat::Png, png_bytes)));

                        if tx_clone
                            .send(ThumbResult {
                                key: job.key,
                                image: img,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }

                    if com_ok {
                        unsafe { CoUninitialize() };
                    }
                });
        }

        (Self { queue, generation }, rx)
    }

    pub fn bump_generation(&self) -> u64 {
        let next = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let (lock, _) = &*self.queue;
        if let Ok(mut state) = lock.lock() {
            state.jobs.clear();
        }
        next
    }

    pub fn enqueue(&self, key: ThumbKey) {
        let current_gen = self.generation.load(Ordering::Relaxed);
        let (lock, cvar) = &*self.queue;
        if let Ok(mut state) = lock.lock() {
            if state.jobs.len() > 360 {
                state.jobs.pop_front();
            }
            state.jobs.push_back(ThumbJob {
                key,
                generation: current_gen,
            });
            cvar.notify_one();
        }
    }
}

fn has_opaque_black_corners(w: u32, h: u32, rgba: &[u8]) -> bool {
    let corners = [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)];
    corners.iter().all(|&(x, y)| {
        let i = ((y * w + x) * 4) as usize;
        rgba[i] < 12 && rgba[i + 1] < 12 && rgba[i + 2] < 12 && rgba[i + 3] > 240
    })
}

fn has_visible_pixel(rgba: &[u8]) -> bool {
    rgba.chunks_exact(4).any(|px| px[3] > 8)
}

fn is_shortcut_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url"))
}

fn is_jumbo_padded_top_left(w: u32, h: u32, rgba: &[u8]) -> bool {
    if w < 128 || h < 128 {
        return false;
    }
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut any = false;
    for y in 0..h {
        let row = (y * w * 4) as usize;
        for x in 0..w {
            if rgba[row + (x as usize) * 4 + 3] > 8 {
                any = true;
                if x > max_x {
                    max_x = x;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }
    any && max_x < w / 2 && max_y < h / 2
}

unsafe fn create_shell_factory(path: &str) -> Option<IShellItemImageFactory> {
    let candidates: &[&str] = match path {
        "This PC" => &[
            "shell:MyComputerFolder",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        ],
        "Recycle Bin" => &[
            "shell:RecycleBinFolder",
            "::{645FF040-5081-101B-9F08-00AA002F954E}",
        ],
        other => &[other],
    };

    for cand in candidates {
        let wide: Vec<u16> = OsStr::new(cand)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let factory: Result<IShellItemImageFactory, _> =
            unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) };
        if let Ok(f) = factory {
            return Some(f);
        }
    }
    None
}

fn extract_shell_thumbnail(path: &str, size: u32, icon_only: bool) -> Option<Vec<u8>> {
    let is_virtual = path == "This PC" || path == "Recycle Bin";
    let is_shortcut = !is_virtual && is_shortcut_path(path);
    let is_dir = !is_virtual && !is_shortcut && Path::new(path).is_dir();
    let req = SIZE {
        cx: size as i32,
        cy: size as i32,
    };

    unsafe {
        if let Some(factory) = create_shell_factory(path) {
            // 1. In Grid/Tiles mode, try a real cached thumbnail first (skip shortcuts).
            if !icon_only && !is_virtual && !is_shortcut {
                if let Ok(hbmp) = factory.GetImage(
                    req,
                    SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
                ) {
                    let parsed = hbitmap_to_rgba(hbmp);
                    let _ = DeleteObject(hbmp.into());

                    if let Some((w, h, pixels, has_alpha)) = parsed {
                        let bad_folder_box =
                            is_dir && (!has_alpha || has_opaque_black_corners(w, h, &pixels));
                        if !bad_folder_box && has_visible_pixel(&pixels) {
                            return encode_rgba_png(w, h, &pixels);
                        }
                    }
                }
            }

            // 2. Shell icon extraction with multiple flag fallbacks.
            let icon_flags = [
                SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
                SIIGBF_ICONONLY,
                SIIGBF_RESIZETOFIT,
            ];
            for flags in icon_flags {
                if let Ok(hbmp) = factory.GetImage(req, flags) {
                    let parsed = hbitmap_to_rgba(hbmp);
                    let _ = DeleteObject(hbmp.into());

                    if let Some((w, h, pixels, _)) = parsed {
                        if has_visible_pixel(&pixels) && !is_jumbo_padded_top_left(w, h, &pixels) {
                            return encode_rgba_png(w, h, &pixels);
                        }
                    }
                }
            }
        }

        // 3. Rock-solid fallback for .lnk / .url / UWP / tricky paths via SHGetFileInfoW + ImageList.
        if !is_virtual {
            if let Some((w, h, pixels)) = extract_shgetfileinfo_icon(path, size) {
                return encode_rgba_png(w, h, &pixels);
            }
        }
    }

    None
}

unsafe fn extract_shgetfileinfo_icon(path: &str, size: u32) -> Option<(u32, u32, Vec<u8>)> {
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // Try system image list (256px / 48px / 32px) from the real file first (preserves .lnk target icons).
    let mut sfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX,
        )
    };
    if res != 0 && sfi.iIcon >= 0 {
        let lists: &[i32] = if size >= 96 {
            &[SHIL_JUMBO as i32, SHIL_EXTRALARGE as i32, SHIL_LARGE as i32]
        } else if size >= 40 {
            &[SHIL_EXTRALARGE as i32, SHIL_LARGE as i32]
        } else {
            &[SHIL_LARGE as i32]
        };

        for &shil in lists {
            let Ok(ilist): Result<IImageList, _> = (unsafe { SHGetImageList(shil) }) else {
                continue;
            };
            // 1 = ILD_TRANSPARENT
            let Ok(hicon) = (unsafe { ilist.GetIcon(sfi.iIcon, 1) }) else {
                continue;
            };
            if hicon.is_invalid() {
                continue;
            }
            let target_sz = match shil {
                x if x == SHIL_JUMBO as i32 => 256,
                x if x == SHIL_EXTRALARGE as i32 => 48,
                _ => 32,
            };
            let parsed = unsafe { hicon_to_rgba(hicon, target_sz) };
            let _ = unsafe { DestroyIcon(hicon) };

            if let Some((w, h, pixels)) = parsed {
                if has_visible_pixel(&pixels)
                    && !(shil == SHIL_JUMBO as i32 && is_jumbo_padded_top_left(w, h, &pixels))
                {
                    return Some((w, h, pixels));
                }
            }
        }
    }

    // Direct SHGFI_ICON | SHGFI_LARGEICON (first real path, then generic extension fallback).
    for use_attrs in [false, true] {
        let mut sfi_icon = SHFILEINFOW::default();
        let (attrs, flags) = if use_attrs {
            (
                FILE_ATTRIBUTE_NORMAL,
                SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
            )
        } else {
            (FILE_FLAGS_AND_ATTRIBUTES(0), SHGFI_ICON | SHGFI_LARGEICON)
        };
        let ok = unsafe {
            SHGetFileInfoW(
                PCWSTR(wide.as_ptr()),
                attrs,
                Some(&mut sfi_icon),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                flags,
            )
        };
        if ok != 0 && !sfi_icon.hIcon.is_invalid() {
            let parsed = unsafe { hicon_to_rgba(sfi_icon.hIcon, 32) };
            let _ = unsafe { DestroyIcon(sfi_icon.hIcon) };
            if let Some((w, h, pixels)) = parsed {
                if has_visible_pixel(&pixels) {
                    return Some((w, h, pixels));
                }
            }
        }
    }

    None
}

unsafe fn render_icon_on_bg(hicon: HICON, w: u32, h: u32, fill_byte: u8) -> Option<Vec<u8>> {
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.is_invalid() {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(hbmp) =
        (unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) })
    else {
        let _ = unsafe { DeleteDC(hdc) };
        return None;
    };
    if bits.is_null() {
        let _ = unsafe { DeleteObject(hbmp.into()) };
        let _ = unsafe { DeleteDC(hdc) };
        return None;
    }

    let byte_len = (w * h * 4) as usize;
    unsafe {
        std::ptr::write_bytes(bits as *mut u8, fill_byte, byte_len);
        let prev = SelectObject(hdc, hbmp.into());
        let _ = DrawIconEx(hdc, 0, 0, hicon, w as i32, h as i32, 0, None, DI_NORMAL);
        SelectObject(hdc, prev);
    }

    let mut out = vec![0u8; byte_len];
    unsafe {
        std::ptr::copy_nonoverlapping(bits as *const u8, out.as_mut_ptr(), byte_len);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc);
    }
    Some(out)
}

unsafe fn hicon_to_rgba(hicon: HICON, fallback_size: u32) -> Option<(u32, u32, Vec<u8>)> {
    let mut info = ICONINFO::default();
    let mut target_w = fallback_size.max(16);
    let mut target_h = fallback_size.max(16);

    if unsafe { GetIconInfo(hicon, &mut info) }.is_ok() {
        let color_parsed = if !info.hbmColor.is_invalid() {
            unsafe { hbitmap_to_rgba(info.hbmColor) }
        } else {
            None
        };
        if !info.hbmColor.is_invalid() {
            let _ = unsafe { DeleteObject(info.hbmColor.into()) };
        }
        if !info.hbmMask.is_invalid() {
            let _ = unsafe { DeleteObject(info.hbmMask.into()) };
        }
        if let Some((w, h, pixels, has_alpha)) = color_parsed {
            if has_alpha && has_visible_pixel(&pixels) {
                return Some((w, h, pixels));
            }
            target_w = w;
            target_h = h;
        }
    }

    // Legacy masked icon fallback: render on black and white to recover exact alpha cleanly.
    let black = unsafe { render_icon_on_bg(hicon, target_w, target_h, 0x00) }?;
    let white = unsafe { render_icon_on_bg(hicon, target_w, target_h, 0xFF) }?;
    let mut rgba = vec![0u8; black.len()];

    for i in (0..black.len()).step_by(4) {
        let bb = black[i] as i32;
        let bg = black[i + 1] as i32;
        let br = black[i + 2] as i32;
        let wb = white[i] as i32;
        let wg = white[i + 1] as i32;
        let wr = white[i + 2] as i32;
        let diff = ((wr - br) + (wg - bg) + (wb - bb)) / 3;
        let a = (255 - diff).clamp(0, 255) as u8;
        if a == 0 {
            continue;
        }
        let af = a as u32;
        rgba[i] = ((br.max(0) as u32 * 255) / af).min(255) as u8;
        rgba[i + 1] = ((bg.max(0) as u32 * 255) / af).min(255) as u8;
        rgba[i + 2] = ((bb.max(0) as u32 * 255) / af).min(255) as u8;
        rgba[i + 3] = a;
    }

    Some((target_w, target_h, rgba))
}

unsafe fn hbitmap_to_rgba(hbmp: HBITMAP) -> Option<(u32, u32, Vec<u8>, bool)> {
    let mut bm = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            hbmp.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut c_void),
        )
    };
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        return None;
    }

    let w = bm.bmWidth as u32;
    let h = bm.bmHeight as u32;

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.is_invalid() {
        return None;
    }

    let lines = unsafe {
        GetDIBits(
            hdc,
            hbmp,
            0,
            h,
            Some(pixels.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    let _ = unsafe { DeleteDC(hdc) };

    if lines == 0 {
        return None;
    }

    let has_alpha = pixels.chunks_exact(4).any(|px| px[3] != 0);
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2); // BGRA -> RGBA
        if has_alpha {
            let a = px[3] as u32;
            if a > 0 && a < 255 {
                px[0] = ((px[0] as u32 * 255) / a).min(255) as u8;
                px[1] = ((px[1] as u32 * 255) / a).min(255) as u8;
                px[2] = ((px[2] as u32 * 255) / a).min(255) as u8;
            }
        } else {
            px[3] = 255;
        }
    }

    Some((w, h, pixels, has_alpha))
}

fn encode_rgba_png(w: u32, h: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((w * h) as usize);
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(out)
}
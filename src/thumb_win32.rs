use gpui::{Image, ImageFormat};
use std::collections::VecDeque;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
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
    let is_dir = !is_virtual && std::path::Path::new(path).is_dir();
    let req = SIZE {
        cx: size as i32,
        cy: size as i32,
    };

    unsafe {
        let factory = create_shell_factory(path)?;

        // 1. In Grid mode, try a real cached thumbnail first
        if !icon_only && !is_virtual {
            if let Ok(hbmp) = factory.GetImage(
                req,
                SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
            ) {
                let parsed = hbitmap_to_rgba(hbmp);
                let _ = DeleteObject(hbmp.into());

                if let Some((w, h, pixels, has_alpha)) = parsed {
                    let bad_folder_box =
                        is_dir && (!has_alpha || has_opaque_black_corners(w, h, &pixels));
                    if !bad_folder_box {
                        return encode_rgba_png(w, h, &pixels);
                    }
                }
            }
        }

        // 2. Fallback (or Sidebar / List / Virtual icon): full-color Windows Shell icon
        let hbmp: HBITMAP = factory
            .GetImage(req, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK)
            .ok()?;
        let parsed = hbitmap_to_rgba(hbmp);
        let _ = DeleteObject(hbmp.into());

        let (w, h, pixels, _) = parsed?;
        encode_rgba_png(w, h, &pixels)
    }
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
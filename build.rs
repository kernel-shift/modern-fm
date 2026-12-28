use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hw + r;
    let qy = (py - cy).abs() - hh + r;
    let out_d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let in_d = qx.max(qy).min(0.0);
    out_d + in_d - r
}

fn blend_over(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let sa = src[3];
    let da = dst[3];
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    [
        (src[0] * sa + dst[0] * da * (1.0 - sa)) / out_a,
        (src[1] * sa + dst[1] * da * (1.0 - sa)) / out_a,
        (src[2] * sa + dst[2] * da * (1.0 - sa)) / out_a,
        out_a,
    ]
}

fn cov(dist: f32, aa: f32) -> f32 {
    ((0.5 * aa - dist) / aa).clamp(0.0, 1.0)
}

fn render_icon_dib(size: u32) -> Vec<u8> {
    let w = size as usize;
    let h = size as usize;
    let aa = 1.15 / (size as f32);

    let xor_len = w * h * 4;
    let and_stride = ((w + 31) / 32) * 4;
    let and_len = and_stride * h;
    let img_bytes = (xor_len + and_len) as u32;

    let mut buf = Vec::with_capacity(40 + xor_len + and_len);

    // BITMAPINFOHEADER (40 bytes)
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(size as i32).to_le_bytes());
    buf.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // doubled for XOR + AND masks
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&32u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf.extend_from_slice(&img_bytes.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());

    let mut and_mask = vec![0u8; and_len];

    // Bottom-up pixel rows (y = h-1 down to 0)
    for row_idx in 0..h {
        let y = h - 1 - row_idx;
        let py = (y as f32 + 0.5) / (size as f32);

        for x in 0..w {
            let px = (x as f32 + 0.5) / (size as f32);
            let mut c = [0.0f32; 4];

            // Dark rounded tile background + subtle border
            let d_outer = sd_rounded_box(px, py, 0.5, 0.5, 0.46, 0.46, 0.20);
            let a_outer = cov(d_outer, aa);
            if a_outer > 0.0 {
                let d_inner = sd_rounded_box(px, py, 0.5, 0.5, 0.43, 0.43, 0.175);
                let a_inner = cov(d_inner, aa);
                c = blend_over(c, [0.12, 0.24, 0.22, a_outer]);
                let bg_t = py.clamp(0.0, 1.0);
                c = blend_over(
                    c,
                    [
                        0.05 + 0.03 * bg_t,
                        0.08 + 0.04 * bg_t,
                        0.09 + 0.04 * bg_t,
                        a_inner,
                    ],
                );
            }

            // Folder back tab (emerald)
            let d_tab = sd_rounded_box(px, py, 0.34, 0.33, 0.16, 0.08, 0.045);
            let d_back = sd_rounded_box(px, py, 0.50, 0.47, 0.31, 0.19, 0.07);
            let a_back = cov(d_tab.min(d_back), aa);
            if a_back > 0.0 {
                c = blend_over(c, [0.03, 0.56, 0.42, a_back]);
            }

            // Folder front body (vibrant emerald-teal gradient)
            let d_front = sd_rounded_box(px, py, 0.50, 0.56, 0.31, 0.20, 0.075);
            let a_front = cov(d_front, aa);
            if a_front > 0.0 {
                let t = ((py - 0.36) / 0.40).clamp(0.0, 1.0);
                let r = 0.20 * (1.0 - t) + 0.05 * t;
                let g = 0.85 * (1.0 - t) + 0.60 * t;
                let b = 0.62 * (1.0 - t) + 0.54 * t;
                c = blend_over(c, [r, g, b, a_front]);
            }

            // Signature pink accent pill inside folder
            let d_pill = sd_rounded_box(px, py, 0.37, 0.64, 0.12, 0.035, 0.035);
            let a_pill = cov(d_pill, aa);
            if a_pill > 0.0 {
                c = blend_over(c, [0.93, 0.28, 0.60, a_pill]);
            }

            let r8 = (c[0] * 255.0).round().clamp(0.0, 255.0) as u8;
            let g8 = (c[1] * 255.0).round().clamp(0.0, 255.0) as u8;
            let b8 = (c[2] * 255.0).round().clamp(0.0, 255.0) as u8;
            let a8 = (c[3] * 255.0).round().clamp(0.0, 255.0) as u8;

            buf.extend_from_slice(&[b8, g8, r8, a8]);

            if a8 == 0 {
                let byte_idx = row_idx * and_stride + (x / 8);
                and_mask[byte_idx] |= 0x80 >> (x % 8);
            }
        }
    }

    buf.extend_from_slice(&and_mask);
    buf
}

fn generate_default_ico(path: &Path) {
    let sizes: [u32; 4] = [16, 32, 48, 256];
    let images: Vec<(u32, Vec<u8>)> = sizes.iter().map(|&s| (s, render_icon_dib(s))).collect();

    let mut ico = Vec::new();
    // ICONDIR header (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(images.len() as u16).to_le_bytes());

    let mut offset = 6 + (images.len() as u32) * 16;
    for (sz, dib) in &images {
        let dim = if *sz >= 256 { 0u8 } else { *sz as u8 };
        ico.push(dim);
        ico.push(dim);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }

    for (_, dib) in images {
        ico.extend_from_slice(&dib);
    }

    fs::write(path, ico).expect("failed to write generated app.ico");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let custom_ico = PathBuf::from("assets/icon.ico");
    let ico_path = if custom_ico.exists() {
        custom_ico
    } else {
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
        let generated = out_dir.join("app.ico");
        generate_default_ico(&generated);
        generated
    };

    // Forward slashes prevent rc.exe from treating \N or \t in paths as escapes
    let ico_str = ico_path.to_string_lossy().replace('\\', "/");

    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id(&ico_str, "1")
        .set("ProductName", "Modern FM")
        .set("FileDescription", "Modern FM — Native Windows File Manager")
        .set("OriginalFilename", "ModernFM.exe")
        .set("InternalName", "ModernFM");
    res.compile().expect("failed to compile Windows resources");
}
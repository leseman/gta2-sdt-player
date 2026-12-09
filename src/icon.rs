//! Application icon.
//!
//! `app_icon()` looks for an icon image in `src/` (repo `src/`, plus the
//! CWD `src/`, `CARGO_MANIFEST_DIR/src`, and next to the executable),
//! in any image format the `image` crate can decode (PNG, JPEG, ICO,
//! BMP, WebP, …). Any `*.png` in `src/` qualifies; common names
//! (`icon`, `app`, `app-icon`, `appicon`, `logo`, `sdt`, `sdt-player`)
//! are preferred. If none is found, a generated placeholder is used so
//! builds and app bundles always have an icon.

use eframe::egui::IconData;

/// Common icon file stems, in preference order (matched case-insensitively).
const PREFERRED_STEMS: [&str; 8] = [
    "icon",
    "app",
    "app-icon",
    "appicon",
    "logo",
    "sdt",
    "sdt-player",
    "sdt_player",
];

/// Load the app icon. See module docs.
pub fn app_icon() -> IconData {
    if let Some(icon) = find_and_load_icon() {
        return icon;
    }
    if let Some(icon) = embedded_icon() {
        return icon;
    }
    generated_icon()
}

/// Icon embedded at build time (`src/icon.png` in the repository); used if
/// no image can be found at runtime.
fn embedded_icon() -> Option<IconData> {
    let bytes = include_bytes!("icon.png");
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 {
        return None;
    }
    Some(IconData {
        rgba: rgba.into_raw(),
        width: w,
        height: h,
    })
}

/// Directory list to scan for icons, in preference order.
fn icon_search_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = vec![std::path::PathBuf::from("src")];
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest_src = manifest.join("src");
    if !dirs.iter().any(|d| d == &manifest_src) {
        dirs.push(manifest_src);
    }
    let repo_root = manifest.clone();
    if !dirs.iter().any(|d| d == &repo_root) {
        dirs.push(repo_root);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
            dirs.push(parent.join("Resources")); // macOS app bundle resources
        }
    }
    dirs
}

fn is_decodable_image_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "ico" | "bmp" | "webp"
    )
}

fn find_and_load_icon() -> Option<IconData> {
    for dir in icon_search_dirs() {
        if !dir.is_dir() {
            continue;
        }
        let mut files: Vec<std::path::PathBuf> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect(),
            Err(_) => continue,
        };
        files.sort();

        let stem_lc = |p: &std::path::Path| {
            p.file_stem()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        };
        let ext_lc = |p: &std::path::Path| {
            p.extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        };
        let ok_ext = |p: &std::path::Path| is_decodable_image_ext(&ext_lc(p));

        // Preferred names first, then any image file.
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        for want in PREFERRED_STEMS {
            if let Some(p) = files.iter().find(|p| ok_ext(p) && stem_lc(p) == want) {
                candidates.push(p.clone());
            }
            // e.g. icon.* where * is any decodable format
            if let Some(p) = files
                .iter()
                .find(|p| ok_ext(p) && stem_lc(p).starts_with(want))
            {
                if !candidates.contains(p) {
                    candidates.push(p.clone());
                }
            }
        }
        for p in files.iter().filter(|p| ok_ext(p)) {
            if !candidates.contains(p) {
                candidates.push(p.clone());
            }
        }

        for path in candidates {
            if let Some(icon) = load_image(&path) {
                return Some(icon);
            }
        }
    }
    None
}

fn load_image(path: &std::path::Path) -> Option<IconData> {
    let img = image::open(path).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 {
        return None;
    }
    Some(IconData {
        rgba: rgba.into_raw(),
        width: w,
        height: h,
    })
}

/// Simple generated fallback: rounded dark square with an equalizer motif.
fn generated_icon() -> IconData {
    let (w, h) = (256u32, 256u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let bg = (28u8, 32u8, 48u8);
    let accent = (64u8, 200u8, 168u8);
    let accent2 = (96u8, 150u8, 240u8);

    let in_rounded_rect = |x: f32, y: f32, r: f32| {
        let inset = 24.0f32;
        let (x0, y0, x1, y1) = (inset, inset, w as f32 - inset, h as f32 - inset);
        if x < x0 + r && y < y0 + r {
            let dx = x - (x0 + r);
            let dy = y - (y0 + r);
            dx * dx + dy * dy <= r * r
        } else if x > x1 - r && y < y0 + r {
            let dx = x - (x1 - r);
            let dy = y - (y0 + r);
            dx * dx + dy * dy <= r * r
        } else if x < x0 + r && y > y1 - r {
            let dx = x - (x0 + r);
            let dy = y - (y1 - r);
            dx * dx + dy * dy <= r * r
        } else if x > x1 - r && y > y1 - r {
            let dx = x - (x1 - r);
            let dy = y - (y1 - r);
            dx * dx + dy * dy <= r * r
        } else {
            x >= x0 && x <= x1 && y >= y0 && y <= y1
        }
    };

    let bars = [
        (56.0f32, 108.0f32),
        (104.0, 168.0),
        (152.0, 132.0),
        (200.0, 88.0),
    ];

    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let fx = x as f32;
            let fy = y as f32;
            if !in_rounded_rect(fx, fy, 44.0) {
                continue; // transparent
            }
            let mut color = bg;
            let bar_base = 196.0f32;
            for (bi, (cx, bh)) in bars.iter().enumerate() {
                let (cx, bh) = (*cx, *bh);
                if fx >= cx - 13.0 && fx <= cx + 13.0 && fy >= bar_base - bh && fy <= bar_base {
                    color = if bi % 2 == 0 { accent } else { accent2 };
                    break;
                }
            }
            rgba[i] = color.0;
            rgba[i + 1] = color.1;
            rgba[i + 2] = color.2;
            rgba[i + 3] = 255;
        }
    }
    IconData {
        rgba,
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_icon_is_valid() {
        let icon = generated_icon();
        assert_eq!(icon.width % 4, 0);
        assert_eq!(icon.height % 4, 0);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        assert!(icon.rgba.iter().any(|&v| v != 0), "non-blank");
        assert!(icon.rgba.contains(&0), "has transparency or zeros");
    }

    #[test]
    fn picks_up_icon_in_src_if_present() {
        // Must not panic; may return generated fallback.
        let _ = app_icon();
    }

    #[test]
    fn loads_decodable_png_image() {
        let tmp = std::env::temp_dir().join(format!("icon-png-test-{}.png", std::process::id()));
        image::RgbaImage::from_pixel(32, 32, image::Rgba([255, 0, 0, 255]))
            .save(&tmp)
            .unwrap();
        let icon = load_image(&tmp).expect("decode png");
        assert_eq!(icon.width, 32);
        assert_eq!(icon.height, 32);
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        assert_eq!(&icon.rgba[0..4], &[255, 0, 0, 255]); // first pixel red
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn embedded_icon_loads() {
        let icon = embedded_icon().expect("embedded icon");
        assert!(icon.width > 0 && icon.height > 0);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }
}

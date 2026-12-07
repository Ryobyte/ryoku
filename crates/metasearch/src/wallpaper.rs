//! A small, blurred copy of the desktop wallpaper, for the glass look.

use image::{imageops::FilterType, ImageReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct Wallpaper {
    pub jpeg: Vec<u8>,
    /// Average color, as `#rrggbb`.
    pub color: String,
}

/// Where Windows keeps the current wallpaper.
fn desktop_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RYOKU_WALLPAPER") {
        return Some(path.into());
    }
    let dir = PathBuf::from(std::env::var_os("APPDATA")?);
    Some(dir.join("Microsoft/Windows/Themes/TranscodedWallpaper"))
}

/// The current wallpaper, or `None` if there is none (for example a plain desktop color).
pub fn current() -> Option<Arc<Wallpaper>> {
    type Cached = Option<(PathBuf, SystemTime, Arc<Wallpaper>)>;
    static CACHE: Mutex<Cached> = Mutex::new(None);

    let path = desktop_path()?;
    let changed = std::fs::metadata(&path).ok()?.modified().ok()?;
    let mut cache = CACHE.lock().ok()?;
    if let Some((p, t, w)) = cache.as_ref() {
        if *p == path && *t == changed {
            return Some(w.clone());
        }
    }
    let fresh = Arc::new(render(&path)?);
    *cache = Some((path, changed, fresh.clone()));
    Some(fresh)
}

fn render(path: &Path) -> Option<Wallpaper> {
    let full = ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    // Tiny plus blur: the browser's own scaling then gives a smooth, cheap frosted look.
    let small = full.resize_exact(128, 72, FilterType::Triangle).to_rgb8();
    let soft = image::imageops::blur(&small, 5.0);
    let mean = image::imageops::resize(&soft, 1, 1, FilterType::Triangle);
    let [r, g, b] = mean.get_pixel(0, 0).0;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 92)
        .encode_image(&soft)
        .ok()?;
    Some(Wallpaper {
        jpeg,
        color: format!("#{r:02x}{g:02x}{b:02x}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_a_blurred_thumbnail_from_a_file_without_extension() {
        let path = std::env::temp_dir().join(format!("ryoku_wall_{}", std::process::id()));
        image::RgbImage::from_pixel(640, 360, image::Rgb([200, 40, 40]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let w = render(&path).unwrap();
        assert!(w.color.starts_with("#c"), "{}", w.color);
        assert!(w.jpeg.len() < 20_000);
        std::fs::write(&path, b"not an image").unwrap();
        assert!(render(&path).is_none());
        let _ = std::fs::remove_file(path);
    }
}

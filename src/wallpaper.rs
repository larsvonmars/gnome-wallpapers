use gio::prelude::*;
use gio::Settings;

use std::path::{Path, PathBuf};

pub const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "bmp", "gif", "svg", "avif", "jxl", "tiff",
];

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn scan_folder(folder: &Path) -> Vec<PathBuf> {
    let mut images = Vec::new();
    if !folder.is_dir() {
        return images;
    }
    for entry in walkdir::WalkDir::new(folder).follow_links(true) {
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_file() && is_image(entry.path()) {
            images.push(entry.into_path());
        }
    }
    images.sort();
    images
}

pub fn apply_wallpaper(path: &Path, options: &str) -> Result<(), String> {
    let settings = Settings::new("org.gnome.desktop.background");
    let uri = format!("file://{}", path.display());
    settings
        .set_string("picture-uri", &uri)
        .map_err(|err| format!("failed to set picture-uri: {err}"))?;
    settings.set_string("picture-uri-dark", &uri).ok();
    settings.set_string("picture-options", options).ok();
    Ok(())
}

pub fn current_wallpaper() -> Option<PathBuf> {
    let settings = Settings::new("org.gnome.desktop.background");
    let uri = settings.string("picture-uri");
    if uri.is_empty() {
        return None;
    }
    let path = uri.strip_prefix("file://")?;
    Some(PathBuf::from(path))
}

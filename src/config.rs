use std::collections::HashMap;
use std::path::PathBuf;

use gio::prelude::*;
use gio::Settings;
use glib::{Variant, VariantTy};

pub const SCHEMA_ID: &str = "io.github.gnomewallpapers";
pub const MONITOR_FOLDERS_KEY: &str = "monitor-folders";
pub const MONITOR_VIDEOS_KEY: &str = "monitor-videos";
pub const ACTIVE_WALLPAPERS_KEY: &str = "active-wallpapers";

#[derive(Debug, Clone)]
pub struct Config {
    pub folders: Vec<PathBuf>,
    pub monitor_folders: HashMap<String, PathBuf>,
    pub monitor_videos: HashMap<String, PathBuf>,
    pub interval_seconds: u64,
    pub shuffle: bool,
    pub fit: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            monitor_folders: HashMap::new(),
            monitor_videos: HashMap::new(),
            interval_seconds: 600,
            shuffle: true,
            fit: "zoom".to_string(),
        }
    }
}

pub fn schema_installed() -> bool {
    gio::SettingsSchemaSource::default()
        .map(|source| source.lookup(SCHEMA_ID, true).is_some())
        .unwrap_or(false)
}

pub fn load() -> Config {
    if !schema_installed() {
        return Config::default();
    }
    let settings = Settings::new(SCHEMA_ID);
    let folders = settings
        .strv("folders")
        .iter()
        .filter_map(|entry| {
            if entry.is_empty() {
                None
            } else {
                Some(PathBuf::from(entry.to_string()))
            }
        })
        .collect();
    let monitor_folders = read_str_dict(&settings, MONITOR_FOLDERS_KEY)
        .into_iter()
        .filter_map(|(connector, folder)| {
            if folder.is_empty() {
                None
            } else {
                Some((connector, PathBuf::from(folder)))
            }
        })
        .collect();
    let monitor_videos = read_str_dict(&settings, MONITOR_VIDEOS_KEY)
        .into_iter()
        .filter_map(|(connector, video)| {
            if video.is_empty() {
                None
            } else {
                Some((connector, PathBuf::from(video)))
            }
        })
        .collect();
    Config {
        folders,
        monitor_folders,
        monitor_videos,
        interval_seconds: settings.uint("interval-seconds") as u64,
        shuffle: settings.boolean("shuffle"),
        fit: settings.string("fit").to_string(),
    }
}

pub fn save(config: &Config) -> Result<(), String> {
    if !schema_installed() {
        return Err("GSettings schema not installed".to_string());
    }
    let settings = Settings::new(SCHEMA_ID);
    let folders: Vec<&str> = config
        .folders
        .iter()
        .filter_map(|path| path.to_str())
        .collect();
    settings
        .set_strv("folders", folders.as_slice())
        .map_err(|err| format!("failed to set folders: {err}"))?;
    let monitor_folders: HashMap<String, String> = config
        .monitor_folders
        .iter()
        .filter_map(|(connector, path)| {
            path.to_str().map(|folder| (connector.clone(), folder.to_string()))
        })
        .collect();
    write_str_dict(&settings, MONITOR_FOLDERS_KEY, &monitor_folders)?;
    let monitor_videos: HashMap<String, String> = config
        .monitor_videos
        .iter()
        .filter_map(|(connector, path)| {
            path.to_str().map(|video| (connector.clone(), video.to_string()))
        })
        .collect();
    write_str_dict(&settings, MONITOR_VIDEOS_KEY, &monitor_videos)?;
    settings
        .set_uint("interval-seconds", config.interval_seconds as u32)
        .map_err(|err| format!("failed to set interval-seconds: {err}"))?;
    settings
        .set_boolean("shuffle", config.shuffle)
        .map_err(|err| format!("failed to set shuffle: {err}"))?;
    settings
        .set_string("fit", &config.fit)
        .map_err(|err| format!("failed to set fit: {err}"))?;
    Settings::sync();
    Ok(())
}

pub fn read_active_wallpapers() -> HashMap<String, String> {
    if !schema_installed() {
        return HashMap::new();
    }
    let settings = Settings::new(SCHEMA_ID);
    read_str_dict(&settings, ACTIVE_WALLPAPERS_KEY)
}

pub fn write_active_wallpapers(active: &HashMap<String, String>) -> Result<(), String> {
    if !schema_installed() {
        return Err("GSettings schema not installed".to_string());
    }
    let settings = Settings::new(SCHEMA_ID);
    write_str_dict(&settings, ACTIVE_WALLPAPERS_KEY, active)?;
    Settings::sync();
    Ok(())
}

fn read_str_dict(settings: &Settings, key: &str) -> HashMap<String, String> {
    settings
        .value(key)
        .get::<HashMap<String, String>>()
        .unwrap_or_default()
}

fn write_str_dict(
    settings: &Settings,
    key: &str,
    map: &HashMap<String, String>,
) -> Result<(), String> {
    let entries: Vec<Variant> = map
        .iter()
        .map(|(k, v)| {
            Variant::from_dict_entry(
                &Variant::from(k.as_str()),
                &Variant::from(v.as_str()),
            )
        })
        .collect();
    let dict_type = VariantTy::new("{ss}").map_err(|err| err.to_string())?;
    let variant = Variant::array_from_iter_with_type(dict_type, entries);
    settings
        .set(key, variant)
        .map_err(|err| format!("failed to set {key}: {err}"))
}

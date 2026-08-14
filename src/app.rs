use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gio::prelude::*;

use crate::config;
use crate::rotation::RotationSet;
use crate::wallpaper;

pub fn run_gui() -> glib::ExitCode {
    gtk4::init().expect("failed to initialize GTK");
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnomewallpapers")
        .flags(gio::ApplicationFlags::FLAGS_NONE)
        .build();
    app.connect_activate(|app| {
        if let Err(err) = crate::ui::window::create(app) {
            eprintln!("failed to build main window: {err}");
        }
    });
    app.run()
}

pub fn run_daemon() -> glib::ExitCode {
    let config = config::load();
    if config.folders.is_empty() && config.monitor_folders.is_empty() {
        if !config.monitor_videos.is_empty() {
            eprintln!(
                "only animated wallpapers configured (handled by the extension); nothing to rotate"
            );
            return glib::ExitCode::SUCCESS;
        }
        eprintln!("no wallpaper folders configured; run the GUI once to add folders");
        return glib::ExitCode::FAILURE;
    }

    let mut rotation_set = RotationSet::new(
        collect_images(&config.folders),
        &config.monitor_folders,
        config.shuffle,
    );
    if rotation_set.is_empty() {
        eprintln!("no images found in the configured folders");
        return glib::ExitCode::FAILURE;
    }

    let fit = config.fit.clone();
    let interval = config.interval_seconds.max(1) as u32;

    advance(
        &mut rotation_set,
        &config.monitor_folders,
        &config.monitor_videos,
        &fit,
    );

    let main_loop = glib::MainLoop::new(None, false);
    glib::timeout_add_seconds_local(interval, move || {
        advance(
            &mut rotation_set,
            &config.monitor_folders,
            &config.monitor_videos,
            &fit,
        );
        glib::ControlFlow::Continue
    });
    main_loop.run();
    glib::ExitCode::SUCCESS
}

pub fn collect_images(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut images = Vec::new();
    for folder in folders {
        images.extend(wallpaper::scan_folder(folder));
    }
    images
}

fn advance(
    rotation_set: &mut RotationSet,
    monitor_folders: &HashMap<String, PathBuf>,
    monitor_videos: &HashMap<String, PathBuf>,
    fit: &str,
) {
    let step = rotation_set.next();
    if let Some(image) = step.global {
        apply(&image, fit);
    }

    let mut active = config::read_active_wallpapers();
    for (connector, image) in &step.monitors {
        active.insert(connector.clone(), uri(image));
    }
    active.retain(|connector, _| {
        monitor_folders.contains_key(connector) && !monitor_videos.contains_key(connector)
    });
    if let Err(err) = config::write_active_wallpapers(&active) {
        eprintln!("failed to write per-monitor wallpapers: {err}");
    }
}

fn uri(image: &Path) -> String {
    format!("file://{}", image.display())
}

fn apply(image: &std::path::Path, fit: &str) {
    match wallpaper::apply_wallpaper(image, fit) {
        Ok(()) => eprintln!("applied {}", image.display()),
        Err(err) => eprintln!("failed to apply {}: {err}", image.display()),
    }
}

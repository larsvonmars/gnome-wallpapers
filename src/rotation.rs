use std::collections::HashMap;
use std::path::PathBuf;

use crate::wallpaper;

pub struct Rotation {
    pool: Vec<PathBuf>,
    order: Vec<usize>,
    cursor: usize,
}

impl Rotation {
    pub fn new(images: Vec<PathBuf>, shuffle: bool) -> Self {
        let count = images.len();
        let mut order: Vec<usize> = (0..count).collect();
        if shuffle {
            fastrand::shuffle(&mut order);
        }
        Self {
            pool: images,
            order,
            cursor: 0,
        }
    }

    pub fn next(&mut self) -> Option<PathBuf> {
        if self.pool.is_empty() {
            return None;
        }
        let index = self.order[self.cursor % self.order.len()];
        self.cursor = (self.cursor + 1) % self.order.len();
        Some(self.pool[index].clone())
    }
}

/// Result of advancing a full rotation cycle.
#[derive(Debug, Default)]
pub struct RotationStep {
    /// Next wallpaper for the global background, if any.
    pub global: Option<PathBuf>,
    /// Next wallpaper per monitor connector name, if any.
    pub monitors: HashMap<String, PathBuf>,
}

/// A set of independent rotations: one global plus one per configured monitor.
pub struct RotationSet {
    global: Option<Rotation>,
    monitors: HashMap<String, Rotation>,
}

impl RotationSet {
    pub fn new(
        global_images: Vec<PathBuf>,
        monitor_folders: &HashMap<String, PathBuf>,
        shuffle: bool,
    ) -> Self {
        let global = if global_images.is_empty() {
            None
        } else {
            Some(Rotation::new(global_images, shuffle))
        };
        let monitors = monitor_folders
            .iter()
            .filter_map(|(connector, folder)| {
                let images = wallpaper::scan_folder(folder);
                if images.is_empty() {
                    None
                } else {
                    Some((connector.clone(), Rotation::new(images, shuffle)))
                }
            })
            .collect();
        Self { global, monitors }
    }

    pub fn is_empty(&self) -> bool {
        self.global.is_none() && self.monitors.is_empty()
    }

    /// Advance every rotation and return the new global and per-monitor wallpapers.
    pub fn next(&mut self) -> RotationStep {
        let global = self.global.as_mut().and_then(|rotation| rotation.next());
        let monitors = self
            .monitors
            .iter_mut()
            .filter_map(|(connector, rotation)| {
                rotation.next().map(|path| (connector.clone(), path))
            })
            .collect();
        RotationStep { global, monitors }
    }
}

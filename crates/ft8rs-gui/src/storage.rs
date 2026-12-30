//! Keep app.ron, the instance lock and downloaded NN models in their original
//! per-user directory. The desktop bundle identifier is not a storage key.

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};
use tauri::{LogicalPosition, LogicalSize, PhysicalPosition, WebviewWindow};
use tempfile::NamedTempFile;

pub fn storage_dir(app_id: &str) -> Option<PathBuf> {
    let base = dirs::data_dir()?;
    #[cfg(target_os = "windows")]
    return Some(base.join(app_id).join("data"));
    #[cfg(target_os = "macos")]
    return Some(base.join(app_id.replace(|c: char| c.is_ascii_whitespace(), "-")));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    Some(
        base.join(
            app_id
                .to_lowercase()
                .replace(|c: char| c.is_ascii_whitespace(), ""),
        ),
    )
}

#[derive(Default)]
pub struct Store {
    path: Option<PathBuf>,
    values: BTreeMap<String, String>,
    dirty: bool,
    read_error: Option<String>,
}

impl Store {
    pub fn open() -> Self {
        match storage_dir(crate::APP_ID) {
            Some(dir) => Self::from_path(dir.join("app.ron")),
            None => Self::read_only("Cannot locate the ft8.rs user data directory".to_owned()),
        }
    }

    pub fn from_path(path: PathBuf) -> Self {
        // A missing file is normal on first run. A file we cannot read or
        // parse must never be replaced by default settings on shutdown.
        let values = match fs::read(&path) {
            Ok(bytes) => match ron::de::from_bytes(&bytes) {
                Ok(map) => map,
                Err(err) => {
                    return Self::read_only(format!("Cannot parse {}: {err}", path.display()))
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => return Self::read_only(format!("Cannot read {}: {err}", path.display())),
        };
        Self {
            path: Some(path),
            values,
            ..Self::default()
        }
    }

    fn read_only(error: String) -> Self {
        log::warn!("{error}. Settings will be kept in memory only.");
        Self {
            read_error: Some(error),
            ..Self::default()
        }
    }

    pub fn get_string(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }

    pub fn set_string(&mut self, key: &str, value: String) {
        if self.values.get(key) != Some(&value) {
            self.values.insert(key.to_owned(), value);
            self.dirty = true;
        }
    }

    pub fn flush(&mut self) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(err) = &self.read_error {
            return Err(err.clone());
        }
        if let Some(path) = &self.path {
            let dir = path.parent().ok_or("Missing preferences directory")?;
            let save = || -> io::Result<()> {
                fs::create_dir_all(dir)?;
                let mut temp = NamedTempFile::new_in(dir)?;
                ron::Options::default()
                    .to_io_writer_pretty(&mut temp, &self.values, Default::default())
                    .map_err(io::Error::other)?;
                temp.as_file().sync_all()?;
                temp.persist(path)?;
                Ok(())
            };
            save().map_err(|err| format!("Cannot save {}: {err}", path.display()))?;
        }
        self.dirty = false;
        Ok(())
    }
}

// Read the legacy eframe layout once, then save the Tauri frame separately.
// This avoids replacing renderer-specific data when an older build is used.
const WINDOW_KEY: &str = "tauri_window";

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
struct Point {
    x: f64,
    y: f64,
}

#[derive(Debug, Deserialize, Serialize)]
struct Geometry {
    outer_position_pixels: Option<Point>,
    scale_factor: f64,
    inner_size_points: Point,
}

#[derive(Debug, Deserialize, Serialize)]
struct WindowState {
    normal_geometry: Geometry,
    fullscreen: bool,
    maximized: bool,
}

impl Store {
    fn window_state(&self) -> Option<WindowState> {
        [WINDOW_KEY, "window"].into_iter().find_map(|key| {
            let state: WindowState = ron::from_str(self.values.get(key)?).ok()?;
            let g = &state.normal_geometry;
            let size = g.inner_size_points;
            ((0.25..=16.0).contains(&g.scale_factor)
                && (1.0..=65536.0).contains(&size.x)
                && (1.0..=65536.0).contains(&size.y))
            .then_some(state)
        })
    }

    /// Run on the desktop event loop before revealing the main window.
    pub fn restore_window(&self, window: &WebviewWindow) {
        let Some(state) = self.window_state() else {
            return;
        };
        let g = state.normal_geometry;
        let mut size = g.inner_size_points;
        let monitors = window.available_monitors().unwrap_or_default();
        let saved = g.outer_position_pixels.and_then(|p| {
            monitors.iter().find_map(|m| {
                // macOS uses logical screen coordinates across monitors.
                let ratio = if cfg!(target_os = "macos") {
                    m.scale_factor() / g.scale_factor
                } else {
                    1.0
                };
                let area = m.work_area();
                let x = p.x * ratio - f64::from(area.position.x);
                let y = p.y * ratio - f64::from(area.position.y);
                ((0.0..f64::from(area.size.width) - 48.0).contains(&x)
                    && (0.0..f64::from(area.size.height) - 32.0).contains(&y))
                .then_some((m, p))
            })
        });
        if let Some(m) = saved.map(|(m, _)| m).or_else(|| monitors.first()) {
            let bounds = m.work_area().size.to_logical::<f64>(m.scale_factor());
            size.x = size.x.min(bounds.width);
            size.y = size.y.min(bounds.height);
        }
        let _ = window.set_size(LogicalSize::new(size.x, size.y));
        if let Some((_, p)) = saved {
            if cfg!(target_os = "macos") {
                let _ = window.set_position(LogicalPosition::new(
                    p.x / g.scale_factor,
                    p.y / g.scale_factor,
                ));
            } else {
                let _ = window.set_position(PhysicalPosition::new(
                    p.x.round() as i32,
                    p.y.round() as i32,
                ));
            }
        } else {
            // A previously attached display may no longer exist.
            let _ = window.center();
        }
        if state.fullscreen {
            let _ = window.set_fullscreen(true);
        } else if state.maximized {
            let _ = window.maximize();
        }
    }

    /// Capture while the native window still exists. Preserve its normal
    /// geometry across closing while maximized, fullscreen or minimized.
    pub fn save_window(&mut self, window: &WebviewWindow) {
        if window.is_minimized().unwrap_or(false) {
            return;
        }
        let maximized = window.is_maximized().unwrap_or(false);
        let fullscreen = window.is_fullscreen().unwrap_or(false);
        let normal_geometry = if let Some(state) =
            self.window_state().filter(|_| maximized || fullscreen)
        {
            state.normal_geometry
        } else {
            let (Ok(size), Ok(scale_factor)) = (window.inner_size(), window.scale_factor()) else {
                return;
            };
            if size.width == 0 || size.height == 0 {
                return;
            }
            let size = size.to_logical::<f64>(scale_factor);
            Geometry {
                outer_position_pixels: window.outer_position().ok().map(|p| Point {
                    x: p.x.into(),
                    y: p.y.into(),
                }),
                scale_factor,
                inner_size_points: Point {
                    x: size.width,
                    y: size.height,
                },
            }
        };
        let state = WindowState {
            normal_geometry,
            fullscreen,
            maximized,
        };
        if let Ok(value) = ron::to_string(&state) {
            self.set_string(WINDOW_KEY, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_app_ron_round_trips_unknown_values_and_device_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.ron");
        fs::write(
            &path,
            r#"{"mycall":"K8VAR","device":"id:声卡","egui":"(opaque:42)"}"#,
        )
        .unwrap();
        let mut store = Store::from_path(path.clone());
        assert_eq!(store.get_string("mycall").as_deref(), Some("K8VAR"));
        store.set_string("mycall", "JA1FWS".into());
        store.flush().unwrap();
        let restored = Store::from_path(path);
        assert_eq!(restored.get_string("mycall").as_deref(), Some("JA1FWS"));
        assert_eq!(restored.get_string("egui").as_deref(), Some("(opaque:42)"));
        assert_eq!(restored.get_string("device").as_deref(), Some("id:声卡"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn invalid_store_cannot_be_clobbered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.ron");
        fs::write(&path, "truncated {").unwrap();
        let mut store = Store::from_path(path.clone());
        store.set_string("mode", "FT4".into());
        assert!(store.flush().is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "truncated {");
    }

    #[test]
    fn restores_legacy_monitor_and_prefers_new_frame_when_available() {
        let mut store = Store::default();
        let legacy = "(normal_geometry:(outer_position_pixels:Some((x:-32.0,y:16.0)),scale_factor:2.0,inner_size_points:(x:820.0,y:760.0)),fullscreen:false,maximized:true)";
        store.set_string("window", legacy.into());
        let mut state = store.window_state().unwrap();
        assert_eq!(
            state.normal_geometry.outer_position_pixels.unwrap().x,
            -32.0
        );
        assert_eq!(state.normal_geometry.inner_size_points.x, 820.0);
        assert!(state.maximized);
        state.maximized = false;
        store.set_string(WINDOW_KEY, ron::to_string(&state).unwrap());
        assert!(!store.window_state().unwrap().maximized);
        assert_eq!(store.get_string("window").as_deref(), Some(legacy));
    }
}

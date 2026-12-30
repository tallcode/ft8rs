//! Persist startup failures even for the Windows GUI subsystem (no console).
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::debug_info::Recorder;

struct FileLogger(Option<Mutex<File>>, Arc<Recorder>);

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn
            || (metadata.level() == log::Level::Info && metadata.target() == "ft8rs")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let line = format_args!(
                "{}.{:03} UTC-epoch {} [{}] {}",
                now.as_secs(),
                now.subsec_millis(),
                record.level(),
                record.target(),
                record.args(),
            );
            self.1.log(now.as_millis() as i64, line);
            if let Some(mut file) = self.0.as_ref().and_then(|file| file.lock().ok()) {
                let _ = writeln!(file, "{line}");
                // Write through every entry: panic=abort never runs destructors.
                let _ = file.flush();
            }
        }
    }

    fn flush(&self) {
        if let Some(mut file) = self.0.as_ref().and_then(|file| file.lock().ok()) {
            let _ = file.flush();
        }
    }
}

pub fn init(recorder: Arc<Recorder>) -> Option<PathBuf> {
    let mut directories = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        directories.push(PathBuf::from(local).join("ft8rs").join("logs"));
    }
    if let Some(parent) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        directories.push(parent.join("logs"));
    }
    directories.push(std::env::temp_dir().join("ft8rs").join("logs"));
    let (file, path) = directories
        .into_iter()
        .find_map(|dir| open_log(&dir).ok())
        .unzip();
    let logger = Box::leak(Box::new(FileLogger(file.map(Mutex::new), recorder)));
    let path = if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
        path
    } else {
        None
    };
    let previous_hook = std::panic::take_hook();
    let panic_log_path = path.clone();
    std::panic::set_hook(Box::new(move |info| {
        report_failure(
            &format!("Application panic: {info}"),
            panic_log_path.as_deref(),
        );
        previous_hook(info);
    }));
    path
}

fn open_log(dir: &Path) -> std::io::Result<(File, PathBuf)> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("ft8rs-gui.log");
    // Keep the previous session so relaunching after a crash preserves evidence.
    if path.exists() {
        std::fs::copy(&path, dir.join("ft8rs-gui.previous.log"))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)?;
    Ok((file, path))
}

pub fn report_failure(error: &str, log_path: Option<&Path>) {
    log::error!("{error}");
    let location = log_path
        .map(|p| format!("Details: {}", p.display()))
        .unwrap_or_else(|| "Could not create a diagnostic log.".to_string());
    let message = format!("ft8.rs could not continue.\n\n{error}\n\n{location}");
    eprintln!("{message}");
    #[cfg(windows)]
    show_error_dialog(&message);
}

#[cfg(windows)]
fn show_error_dialog(message: &str) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }
    let text: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    let caption: Vec<u16> = "ft8.rs startup error"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: both UTF-16 buffers are NUL-terminated and live for this synchronous
    // call. A null owner is valid even if native window creation failed.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x10);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_logs_keep_app_lifecycle_and_warnings_without_library_chatter() {
        use log::{Level, Log, Metadata};
        let logger = FileLogger(None, Arc::new(Recorder::default()));
        let enabled = |target, level| {
            logger.enabled(&Metadata::builder().target(target).level(level).build())
        };
        assert!(enabled("ft8rs", Level::Info));
        assert!(!enabled("ft8rs", Level::Debug));
        for target in ["ft8rs_engine::worker", "tauri", "wry", "tao"] {
            assert!(!enabled(target, Level::Info));
            assert!(enabled(target, Level::Warn));
            assert!(enabled(target, Level::Error));
        }
    }

    #[test]
    fn restarting_preserves_the_failed_session_log() {
        let dir = tempfile::tempdir().unwrap();
        let (mut file, path) = open_log(dir.path()).unwrap();
        writeln!(file, "graphics initialization failed").unwrap();
        drop(file);
        let (_file, _) = open_log(dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ft8rs-gui.previous.log")).unwrap(),
            "graphics initialization failed\n"
        );
    }
}

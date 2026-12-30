#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod bands;
mod clock_sync;
mod debug_info;
mod diagnostics;
mod i18n;
mod single_instance;
mod storage;
mod wsjtx_udp;

use std::sync::{Arc, Mutex};
use tauri::{ipc::Channel, Manager, RunEvent, WebviewWindow, WebviewWindowBuilder};

pub(crate) const APP_NAME: &str = ft8rs::about::NAME;
pub(crate) const APP_ID: &str = "ft8rs";

#[tauri::command]
fn connect(
    window: WebviewWindow,
    on_change: Channel<serde_json::Value>,
    bridge: tauri::State<app::Bridge>,
) -> Result<(), String> {
    bridge.send(app::Input::Connect(window.label().to_owned(), on_change))
}

#[tauri::command]
fn action(
    window: WebviewWindow,
    kind: String,
    payload: Option<serde_json::Value>,
    bridge: tauri::State<app::Bridge>,
) -> Result<(), String> {
    bridge.send(app::Input::Action(
        window.label().to_owned(),
        kind,
        payload.unwrap_or_default(),
    ))
}

// The bundled HTML paints a usable shell without waiting for any device,
// model or socket. Show only after its first layout to avoid a white flash.
#[tauri::command]
fn ready(window: WebviewWindow) -> Result<(), String> {
    window
        .show()
        .and_then(|_| window.set_focus())
        .map_err(|e| e.to_string())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    clock_sync::run_write_helper();
    if ft8rs_engine::run_decode_worker_if_requested() {
        return Ok(());
    }
    let primary = match single_instance::acquire() {
        Ok(single_instance::Startup::Primary(primary)) => primary,
        Ok(single_instance::Startup::Secondary) => return Ok(()),
        Err(error) => {
            diagnostics::report_failure(&error.to_string(), None);
            return Err(error.into());
        }
    };
    let recorder = Arc::new(debug_info::Recorder::default());
    let log_path = diagnostics::init(recorder.clone());
    let activation = primary.activation.clone();
    log::info!(
        "Starting ft8.rs {} on {} / {} (Tauri)",
        env!("FT8RS_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let result = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![connect, action, ready])
        .on_menu_event(|app, event| {
            if let Some(bridge) = app.try_state::<app::Bridge>() {
                let _ = bridge.send(app::Input::Menu(event.id().0.clone()));
            }
        })
        .setup(move |app| {
            // Set the native appearance before creating the first WebView.
            let store = storage::Store::open();
            app.set_theme(app::ThemePreference::load(Some(&store)).native());
            let config = &app.config().app.windows[0];
            let builder = WebviewWindowBuilder::from_config(app, config)?;
            // macOS overlays its native traffic lights on the toolbar. On
            // Windows only the main window supplies its own caption buttons.
            #[cfg(windows)]
            let builder = builder.decorations(false);
            let window = builder
                .on_navigation(|url| {
                    matches!(
                        (url.scheme(), url.host_str()),
                        ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
                    )
                })
                .build()?;
            store.restore_window(&window);
            let store = Arc::new(Mutex::new(store));
            activation.attach(&window);
            let runtime = app::Bridge::spawn(window.clone(), store.clone(), recorder)?;
            app.manage(runtime);
            app.manage(store.clone());
            // macOS keeps the traffic lights when zoomed, but moves them off
            // the toolbar in native fullscreen. Include restored windows.
            #[cfg(target_os = "macos")]
            let sync_fullscreen = {
                use std::sync::atomic::{AtomicBool, Ordering};
                let last = AtomicBool::new(false);
                let sync = move |window: &WebviewWindow| {
                    if let Ok(fullscreen) = window.is_fullscreen() {
                        if last.swap(fullscreen, Ordering::Relaxed) != fullscreen {
                            let _ = window
                                .state::<app::Bridge>()
                                .send(app::Input::Fullscreen(fullscreen));
                        }
                    }
                };
                sync(&window);
                sync
            };
            let main = window.clone();
            window.on_window_event(move |event| {
                match event {
                    #[cfg(target_os = "macos")]
                    tauri::WindowEvent::Resized(_) => sync_fullscreen(&main),
                    tauri::WindowEvent::CloseRequested { .. } => {
                        store.lock().unwrap().save_window(&main);
                    }
                    // A detached inspector must not keep a receiver with no
                    // main controls alive after the operator closes the app.
                    tauri::WindowEvent::Destroyed => main.app_handle().exit(0),
                    _ => {}
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!());
    let application = result.inspect_err(|error| {
        diagnostics::report_failure(&error.to_string(), log_path.as_deref());
    })?;
    application.run(move |handle, event| {
        // Quit from the application menu does not always send CloseRequested.
        if let RunEvent::ExitRequested { .. } = event {
            if let Some(main) = handle.get_webview_window("main") {
                handle
                    .state::<Arc<Mutex<storage::Store>>>()
                    .lock()
                    .unwrap()
                    .save_window(&main);
            }
        }
        if let RunEvent::Exit = event {
            handle.state::<app::Bridge>().shutdown();
            log::info!("Application closed normally");
        }
    });
    Ok(())
}

//! One receiver thread and at most one unacknowledged update per WebView.
//! Hidden windows cannot stall the receiver or accumulate IPC messages.
use super::*;
use crate::storage::Store;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{mpsc, Mutex},
    thread,
};
use tauri::{ipc::Channel, AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub(crate) enum Input {
    Connect(String, Channel<Value>),
    Action(String, String, Value),
    Menu(String),
    #[cfg(target_os = "macos")]
    Fullscreen(bool),
    Closed(String),
    Quit,
}

pub(crate) struct Bridge {
    tx: mpsc::Sender<Input>,
    wake: thread::Thread,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Bridge {
    pub(crate) fn spawn(
        window: WebviewWindow,
        store: Arc<Mutex<Store>>,
        recorder: Arc<Recorder>,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let join = thread::Builder::new()
            .name("ft8rs-presentation".into())
            .spawn(move || run(window, store, recorder, rx))?;
        Ok(Self {
            tx,
            wake: join.thread().clone(),
            thread: Mutex::new(Some(join)),
        })
    }
    pub(crate) fn send(&self, request: Input) -> Result<(), String> {
        self.tx
            .send(request)
            .map_err(|_| "Receiver stopped".to_string())?;
        self.wake.unpark();
        Ok(())
    }
    pub(crate) fn shutdown(&self) {
        let _ = self.send(Input::Quit);
        if let Some(join) = self.thread.lock().unwrap().take() {
            if join.join().is_err() {
                log::error!("Receiver thread exited unexpectedly");
            }
        }
    }
}

struct Client {
    output: Channel<Value>,
    last: Option<Value>,
    in_flight: Option<u64>,
}

impl Client {
    // A failed render may have applied only part of a patch. Discard both
    // snapshot baselines so the next packet replaces state and table together.
    fn finish_packet(&mut self, serial: u64, resync: bool) {
        if self.in_flight != Some(serial) {
            return;
        }
        self.in_flight = None;
        if resync {
            self.last = None;
        }
    }
}

fn run(
    window: WebviewWindow,
    store: Arc<Mutex<Store>>,
    recorder: Arc<Recorder>,
    rx: Receiver<Input>,
) {
    let handle = window.app_handle().clone();
    let prefs = Preferences::load(Some(&store.lock().unwrap()));
    let mut last_theme = prefs.theme;
    let mut app = Ft8rsApp::new(prefs, recorder);
    let _ = app.engine.send(EngineCommand::RefreshDevices);
    app.update_check.check_if_due();
    let mut clients = HashMap::<String, Client>::new();
    let mut serial = 0u64;
    let mut last_menu = None;
    let mut last_title = String::new();
    let mut last_save = Instant::now();
    let mut prompt_active = false;
    let mut quit = false;
    loop {
        for req in rx.try_iter().take(64) {
            match req {
                Input::Connect(label, output) => {
                    if label == "settings" {
                        app.settings_connected();
                    }
                    clients.insert(
                        label,
                        Client {
                            output,
                            last: None,
                            in_flight: None,
                        },
                    );
                }
                #[cfg(target_os = "macos")]
                Input::Fullscreen(value) => app.fullscreen = value,
                Input::Closed(label) => {
                    clients.remove(&label);
                    if label == "settings" {
                        app.settings_open = false;
                    }
                }
                Input::Action(label, kind, arg) => match kind.as_str() {
                    "ack" | "resync" => {
                        if let (Some(client), Some(serial)) =
                            (clients.get_mut(&label), arg.as_u64())
                        {
                            client.finish_packet(serial, kind == "resync");
                        }
                    }
                    "dialog" => match arg.as_str() {
                        Some("about") => app.dialog = Some("about"),
                        Some("settings") => app.open_settings(),
                        Some("copyright") => app.dialog = Some("copyright"),
                        None if label != "main" => {
                            clients.remove(&label);
                            if label == "settings" {
                                app.settings_open = false;
                            }
                            close_panel(&handle, label);
                        }
                        _ => {}
                    },
                    "test_alert" if label != "settings" || !clients.contains_key(&label) => {}
                    "frontend_error" => log::error!("WebView {label}: {arg}"),
                    _ => app.action(&kind, &arg),
                },
                Input::Menu(id) => {
                    match id.as_str() {
                        "settings" => app.open_settings(),
                        "about" => app.dialog = Some("about"),
                        _ => app.menu_action(&id),
                    }
                    last_menu = None;
                }
                Input::Quit => {
                    app.auto_start_pending = false;
                    app.start_after_check = false;
                    quit = true;
                    break;
                }
            }
        }
        let audio_settings = clients.contains_key("settings") && app.tab == SettingsTab::Audio;
        let dx_output =
            app.preferences.profile == DecodeProfile::Dx && app.preferences.alert_device.is_some();
        app.alert_outputs.poll(audio_settings || dx_output);
        let more = app.tick();
        if quit || last_save.elapsed() >= Duration::from_secs(2) {
            let mut data = store.lock().unwrap();
            app.preferences.save(&mut data);
            if let Err(e) = data.flush() {
                app.error = Some(e);
            }
            last_save = Instant::now();
        }
        if quit {
            break;
        }
        let theme = app.preferences.theme;
        if last_theme != theme {
            handle.set_theme(theme.native());
            last_theme = theme;
        }
        if let Some(panel) = app.dialog.take() {
            open_panel(&handle, panel, app.locale);
        }
        let menu = app.menu_state();
        if last_menu != Some(menu) {
            let ui = handle.clone();
            let lang = app.locale;
            let _ = handle.run_on_main_thread(move || {
                // Windows uses the toolbar. Installing an application menu
                // would also attach a menu bar to every new settings panel.
                if !cfg!(windows) {
                    if let Err(e) = menu.install(&ui) {
                        log::error!("Native menu: {e}");
                    }
                }
                if let Some(w) = ui.get_webview_window("settings") {
                    let _ = w.set_title(lang.text("Settings"));
                }
            });
            last_menu = Some(menu);
        }
        let prompt = app.monitor.pending_target.is_some()
            || matches!(app.monitor.status, EngineStatus::Error(_));
        if prompt && !prompt_active {
            let w = window.clone();
            let _ = handle.run_on_main_thread(move || focus(&w));
        }
        prompt_active = prompt;
        let title = app.title();
        if title != last_title {
            last_title = title.clone();
            let w = window.clone();
            let _ = handle.run_on_main_thread(move || {
                let _ = w.set_title(&title);
            });
        }
        clients.retain(|label, client| {
            if client.in_flight.is_some() {
                return true;
            }
            let reset = client.last.is_none();
            // Static credits only need a new snapshot when their appearance changes.
            if matches!(label.as_str(), "copyright" | "about")
                && client
                    .last
                    .as_ref()
                    .is_some_and(|s| s["theme"] == theme.as_str())
            {
                return true;
            }
            let table = if label == "main" {
                app.table_update(reset)
            } else {
                None
            };
            let state = app.snapshot(label);
            let changed = client.last.as_ref() != Some(&state);
            if !changed && table.is_none() {
                return true;
            }
            serial += 1;
            let mut packet = json!({"serial":serial});
            if changed {
                client.last = Some(state.clone());
                packet["state"] = state;
            }
            if let Some(delta) = table {
                packet["table"] = delta;
            }
            client.in_flight = Some(serial);
            client.output.send(packet).is_ok()
        });
        if !more {
            let wait = if app.is_monitoring() { 16 } else { 150 };
            thread::park_timeout(Duration::from_millis(wait));
        }
    }
}

#[test]
fn resync_replaces_only_the_failed_packets_baseline() {
    let mut client = Client {
        output: Channel::new(|_| Ok(())),
        last: Some(json!({"theme": "auto"})),
        in_flight: Some(12),
    };
    client.finish_packet(11, true);
    assert_eq!(client.in_flight, Some(12));
    assert!(client.last.is_some());
    client.finish_packet(12, false);
    assert!(client.in_flight.is_none());
    client.finish_packet(12, true);
    assert!(client.last.is_some());
    client.in_flight = Some(13);
    client.finish_packet(13, true);
    assert!(client.in_flight.is_none());
    assert!(client.last.is_none());
}

fn focus(window: &WebviewWindow) {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

fn close_panel(handle: &AppHandle, label: String) {
    let ui = handle.clone();
    let _ = handle.run_on_main_thread(move || {
        if let Some(window) = ui.get_webview_window(&label) {
            let _ = window.destroy();
        }
        let parent = if label == "copyright" {
            "about"
        } else {
            "main"
        };
        if let Some(window) = ui.get_webview_window(parent) {
            focus(&window);
        }
    });
}

// Lazy top-level OS windows. The common receiver survives any panel's lifetime.
fn open_panel(handle: &AppHandle, label: &'static str, locale: Locale) {
    let app = handle.clone();
    let _ = handle.run_on_main_thread(move || {
        if let Some(window) = app.get_webview_window(label) {
            focus(&window);
            return;
        }
        let (title, w, h, min_w, min_h) = match label {
            "settings" => (locale.text("Settings"), 620., 520., 460., 360.),
            "about" => ("About ft8.rs", 470., 535., 360., 320.),
            "copyright" => ("WSJT-X Copyright Notice", 475., 275., 340., 230.),
            _ => return,
        };
        let window = WebviewWindowBuilder::new(&app, label, WebviewUrl::App("panel.html".into()))
            .title(title)
            .inner_size(w, h)
            .min_inner_size(min_w, min_h)
            .maximizable(false)
            .visible(false)
            .center()
            .on_navigation(|url| {
                matches!(
                    (url.scheme(), url.host_str()),
                    ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
                )
            })
            .build();
        match window {
            Ok(window) => {
                let w = window.clone();
                window.on_window_event(move |event| match event {
                    tauri::WindowEvent::CloseRequested { api, .. } if label == "settings" => {
                        // Commit text still being edited before destroying the WebView.
                        if w.eval("window.dispatchEvent(new Event('ft8rs-close'))")
                            .is_ok()
                        {
                            api.prevent_close();
                        }
                    }
                    tauri::WindowEvent::Destroyed => {
                        let _ = w.state::<Bridge>().send(Input::Closed(label.to_owned()));
                    }
                    _ => {}
                });
            }
            Err(e) => log::error!("Could not open {label}: {e}"),
        }
    });
}

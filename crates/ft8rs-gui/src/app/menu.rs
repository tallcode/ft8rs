//! Application menu and its guarded receiver actions.
use super::*;
use ft8rs::DecodeMode;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};

/// UI labels are independent of the stable lowercase storage and menu IDs.
pub(super) fn profile_label(profile: DecodeProfile) -> &'static str {
    match profile {
        DecodeProfile::Wsjtx => "WSJT-X",
        DecodeProfile::WsjtxPlus => "WSJT-X+",
        DecodeProfile::Jtdx => "JTDX",
        DecodeProfile::Hybrid => "Hybrid",
        DecodeProfile::Dx => "DX",
    }
}

/// Profile names stay the same in both interface languages.
const MENU_PROFILES: [DecodeProfile; 5] = [
    DecodeProfile::Wsjtx,
    DecodeProfile::WsjtxPlus,
    DecodeProfile::Jtdx,
    DecodeProfile::Hybrid,
    DecodeProfile::Dx,
];

impl Ft8rsApp {
    fn set_debug_collection(&mut self, enabled: bool) {
        self.debug_info
            .set_active(enabled && debug_info::eligible(&self.preferences.mycall));
        self.debug_result = None;
    }

    fn save_debug_info(&mut self) {
        if debug_info::eligible(&self.preferences.mycall) && self.debug_info.can_save() {
            let udp_listener = self.preferences.udp_in_on.then(|| {
                format!(
                    "{}:{}",
                    self.preferences.udp_in_host.trim(),
                    self.preferences.udp_in_port.trim()
                )
            });
            self.debug_result = None;
            if let Err(err) = self.debug_info.save(udp_listener) {
                self.debug_save_failed(&err);
            }
        }
    }

    pub(super) fn debug_save_failed(&mut self, err: &str) {
        let label = self.locale.text("Unable to save debug information");
        self.debug_result = Some(Err(format!("{label}: {err}")));
    }

    fn open_debug_directory(&mut self) {
        if debug_info::eligible(&self.preferences.mycall) {
            self.debug_result = None;
            if let Err(err) = self.debug_info.open_directory() {
                let label = self.locale.text("Unable to open debug information folder");
                self.debug_result = Some(Err(format!("{label}: {err}")));
            }
        }
    }

    pub(super) fn sync_debug_access(&mut self) {
        let eligible = debug_info::eligible(&self.preferences.mycall);
        if !eligible {
            if self.debug_info.active() {
                self.set_debug_collection(false);
            }
            self.debug_result = None;
        }
    }

    pub(super) fn menu_action(&mut self, id: &str) {
        match id {
            "debug:collect" if debug_info::eligible(&self.preferences.mycall) => {
                self.set_debug_collection(!self.debug_info.active())
            }
            "debug:save" => self.save_debug_info(),
            "debug:open" => self.open_debug_directory(),
            _ => {
                if let Some((key, value)) = id.split_once(':') {
                    if matches!(key, "profile" | "mode" | "language") {
                        self.edit(&serde_json::json!({(key):value}));
                    }
                }
            }
        }
    }

    pub(super) fn menu_state(&self) -> MenuState {
        MenuState {
            mode: self.preferences.mode,
            profile: self.preferences.profile,
            dx_needs_call: self.preferences.live_dx_needs_call(self.is_monitoring()),
            language: self.preferences.language,
            locale: self.locale,
            developer: debug_info::eligible(&self.preferences.mycall),
            active: self.debug_info.active(),
            can_save: self.debug_info.can_save(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct MenuState {
    mode: DecodeMode,
    profile: DecodeProfile,
    dx_needs_call: bool,
    language: Language,
    locale: Locale,
    developer: bool,
    active: bool,
    can_save: bool,
}

impl MenuState {
    pub(super) fn install(self, app: &tauri::AppHandle) -> tauri::Result<()> {
        let tr = |s| self.locale.text(s);
        let menu = Menu::new(app)?;
        let submenu = Submenu::new(app, crate::APP_NAME, true)?;
        let settings =
            MenuItem::with_id(app, "settings", tr("Settings…"), true, Some("CmdOrCtrl+,"))?;
        let about = MenuItem::with_id(app, "about", tr("About"), true, None::<&str>)?;
        let separator = PredefinedMenuItem::separator(app)?;
        let quit = PredefinedMenuItem::quit(app, Some(tr("Quit")))?;
        submenu.append_items(&[
            &about,
            &separator,
            &settings,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ])?;
        menu.append(&submenu)?;
        let mode = Submenu::new(app, tr("Mode"), true)?;
        for m in [DecodeMode::Ft8, DecodeMode::Ft4] {
            mode.append(&CheckMenuItem::with_id(
                app,
                format!("mode:{}", m.as_str()),
                m.as_str(),
                m.supports(self.profile),
                self.mode == m,
                None::<&str>,
            )?)?;
        }
        let profile = Submenu::new(app, tr("Profile"), true)?;
        for p in MENU_PROFILES {
            profile.append(&CheckMenuItem::with_id(
                app,
                format!("profile:{}", p.as_str()),
                profile_label(p),
                self.mode.supports(p) && !(p == DecodeProfile::Dx && self.dx_needs_call),
                self.profile == p,
                None::<&str>,
            )?)?;
        }
        let language = Submenu::new(app, tr("Language"), true)?;
        for l in Language::ALL {
            language.append(&CheckMenuItem::with_id(
                app,
                format!("language:{}", l.as_str()),
                l.label(self.locale),
                true,
                self.language == l,
                None::<&str>,
            )?)?;
        }
        menu.append_items(&[&mode, &profile, &language])?;
        // WKWebView uses the AppKit responder chain for keyboard editing.
        #[cfg(target_os = "macos")]
        {
            let edit = Submenu::new(
                app,
                if self.locale == Locale::Chinese {
                    "编辑"
                } else {
                    "Edit"
                },
                true,
            )?;
            edit.append_items(&[
                &PredefinedMenuItem::undo(app, None)?,
                &PredefinedMenuItem::redo(app, None)?,
                &PredefinedMenuItem::separator(app)?,
                &PredefinedMenuItem::cut(app, None)?,
                &PredefinedMenuItem::copy(app, None)?,
                &PredefinedMenuItem::paste(app, None)?,
                &PredefinedMenuItem::select_all(app, None)?,
            ])?;
            let window = Submenu::new(
                app,
                if self.locale == Locale::Chinese {
                    "窗口"
                } else {
                    "Window"
                },
                true,
            )?;
            window.append_items(&[
                &PredefinedMenuItem::minimize(app, None)?,
                &PredefinedMenuItem::close_window(app, None)?,
            ])?;
            menu.append_items(&[&edit, &window])?;
        }
        if self.developer {
            let dev = Submenu::new(app, tr("Developer Mode"), true)?;
            dev.append_items(&[
                &CheckMenuItem::with_id(
                    app,
                    "debug:collect",
                    tr("Collect Debug Information"),
                    true,
                    self.active,
                    None::<&str>,
                )?,
                &MenuItem::with_id(
                    app,
                    "debug:save",
                    tr("Save Debug Information"),
                    self.can_save,
                    None::<&str>,
                )?,
                &MenuItem::with_id(
                    app,
                    "debug:open",
                    tr("Open Debug Information Folder"),
                    true,
                    None::<&str>,
                )?,
            ])?;
            menu.append(&dev)?;
        }
        app.set_menu(menu)?;
        Ok(())
    }
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod instance;
mod portal;

use findora_common::{
    LauncherSettings, ShortcutStatus, default_settings_path, load_settings, save_settings,
    validate_shortcut_trigger,
};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent};
use tokio::sync::watch;

struct AppState {
    settings_path: PathBuf,
    settings: Mutex<LauncherSettings>,
    shortcut_status: Mutex<ShortcutStatus>,
    shortcut_tx: watch::Sender<String>,
}

#[derive(Debug, Clone, Serialize)]
struct LauncherStatePayload {
    settings: LauncherSettings,
    shortcut_status: ShortcutStatus,
}

#[tauri::command]
fn get_launcher_state(state: State<'_, Arc<AppState>>) -> Result<LauncherStatePayload, String> {
    let settings = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?
        .clone();
    let shortcut_status = state
        .shortcut_status
        .lock()
        .map_err(|_| "shortcut status lock poisoned".to_string())?
        .clone();
    Ok(LauncherStatePayload {
        settings,
        shortcut_status,
    })
}

#[tauri::command]
fn hide_launcher(window: WebviewWindow) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

#[tauri::command]
fn show_launcher(app: AppHandle) {
    present_main_window(&app);
}

#[tauri::command]
fn update_settings(
    state: State<'_, Arc<AppState>>,
    new_settings: LauncherSettings,
) -> Result<LauncherSettings, String> {
    validate_shortcut_trigger(&new_settings.shortcut).map_err(|e| e.to_string())?;

    let mut guard = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?;
    let shortcut_changed = guard.shortcut != new_settings.shortcut;
    save_settings(&state.settings_path, &new_settings).map_err(|e| e.to_string())?;
    *guard = new_settings.clone();
    drop(guard);

    if shortcut_changed {
        let _ = state.shortcut_tx.send(new_settings.shortcut.clone());
    }
    Ok(new_settings)
}

#[tauri::command]
fn retry_shortcut_registration(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let shortcut = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?
        .shortcut
        .clone();
    state
        .shortcut_tx
        .send(shortcut)
        .map_err(|e| format!("failed to trigger shortcut re-registration: {e}"))
}

fn present_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        eprintln!("[findora] main window not found during activation");
        return;
    };

    if let Err(err) = window.unminimize() {
        eprintln!("[findora] failed to unminimize main window: {err}");
    }
    if let Err(err) = window.show() {
        eprintln!("[findora] failed to show main window: {err}");
    }
    if let Err(err) = window.set_focus() {
        eprintln!("[findora] failed to focus main window: {err}");
    }
    if let Err(err) = app.emit("shortcut-activated", "toggle_launcher") {
        eprintln!("[findora] failed to emit shortcut-activated event: {err}");
    }
}

fn main() {
    let activate_only = std::env::args().any(|arg| arg == "--activate");
    let socket_path = instance::default_socket_path();

    match instance::try_activate_existing(&socket_path) {
        Ok(true) => {
            eprintln!("[findora] Existing instance activated; exiting secondary process.");
            return;
        }
        Ok(false) => {
            if activate_only {
                eprintln!("[findora] --activate passed and no existing instance found; launching.");
            }
        }
        Err(err) => {
            eprintln!("[findora] single-instance check warning: {err}");
        }
    }

    let listener = match instance::bind_listener(&socket_path) {
        Ok(l) => Some(l),
        Err(err) => {
            eprintln!("[findora] failed to bind single-instance socket: {err}");
            None
        }
    };

    let settings_path = default_settings_path();
    let initial_settings = load_settings(&settings_path).unwrap_or_else(|err| {
        eprintln!("[findora] failed to load settings, using defaults: {err}");
        LauncherSettings::default()
    });
    let (shortcut_tx, shortcut_rx) = watch::channel(initial_settings.shortcut.clone());

    let app_state = Arc::new(AppState {
        settings_path,
        settings: Mutex::new(initial_settings.clone()),
        shortcut_status: Mutex::new(ShortcutStatus::Registering),
        shortcut_tx,
    });

    let state_for_blur = Arc::clone(&app_state);
    let state_for_portal = Arc::clone(&app_state);

    tauri::Builder::default()
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_launcher_state,
            hide_launcher,
            show_launcher,
            update_settings,
            retry_shortcut_registration,
        ])
        .setup(move |app| {
            if let Some(listener) = listener {
                let handle = app.handle().clone();
                instance::spawn_listener(listener, move || {
                    present_main_window(&handle);
                });
            }

            if !initial_settings.start_hidden {
                present_main_window(app.handle());
            }

            let portal_handle = app.handle().clone();
            let portal_state = Arc::clone(&state_for_portal);
            tauri::async_runtime::spawn(async move {
                portal::run_portal_loop(
                    portal_handle,
                    shortcut_rx,
                    present_main_window,
                    move |status| {
                        if let Ok(mut guard) = portal_state.shortcut_status.lock() {
                            *guard = status;
                        }
                    },
                )
                .await;
            });

            Ok(())
        })
        .on_window_event(move |window, event| {
            if let WindowEvent::Focused(false) = event
                && let Ok(guard) = state_for_blur.settings.lock()
                && guard.hide_on_blur
                && let Err(err) = window.hide()
            {
                eprintln!("[findora] failed to hide window on blur: {err}");
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Findora Tauri application");

    let _ = std::fs::remove_file(&socket_path);
}

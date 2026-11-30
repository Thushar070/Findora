#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

const LAUNCHER_SHORTCUT_ID: &str = "toggle_launcher";
const DEFAULT_SHORTCUT_TRIGGER: &str = "CTRL+SHIFT+space";

#[tauri::command]
fn hide_launcher(window: WebviewWindow) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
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
    if let Err(err) = app.emit("shortcut-activated", LAUNCHER_SHORTCUT_ID) {
        eprintln!("[findora] failed to emit shortcut-activated event: {err}");
    }
}

async fn run_wayland_shortcut_listener(app: AppHandle) -> Result<(), String> {
    let proxy = GlobalShortcuts::new().await.map_err(|e| e.to_string())?;
    let session = proxy.create_session().await.map_err(|e| e.to_string())?;

    let shortcut = NewShortcut::new(LAUNCHER_SHORTCUT_ID, "Toggle Findora Launcher")
        .preferred_trigger(DEFAULT_SHORTCUT_TRIGGER);

    let bind_req = proxy
        .bind_shortcuts(&session, &[shortcut], None)
        .await
        .map_err(|e| e.to_string())?;
    let bind_res = bind_req.response().map_err(|e| e.to_string())?;
    eprintln!("[findora] GlobalShortcuts bound: {:?}", bind_res);
    if let Err(err) = app.emit(
        "shortcut-status",
        "Global shortcut registered (Ctrl+Shift+Space)",
    ) {
        eprintln!("[findora] failed to emit shortcut-status event: {err}");
    }

    let mut activated = proxy.receive_activated().await.map_err(|e| e.to_string())?;

    while let Some(signal) = activated.next().await {
        if signal.shortcut_id() == LAUNCHER_SHORTCUT_ID {
            eprintln!("[findora] GlobalShortcuts Activated signal received");
            present_main_window(&app);
        }
    }

    if let Err(err) = session.close().await {
        eprintln!("[findora] failed to close GlobalShortcuts session: {err}");
    }
    Ok(())
}

fn format_shortcut_unavailable_message(err: &str) -> String {
    format!("Global shortcut unavailable: {err}")
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![hide_launcher])
        .setup(|app| {
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if let Err(err) = run_wayland_shortcut_listener(handle.clone()).await {
                    let msg = format_shortcut_unavailable_message(&err);
                    eprintln!("[findora] {msg}");
                    if let Err(emit_err) = handle.emit("shortcut-status", msg) {
                        eprintln!("[findora] failed to emit shortcut-status error: {emit_err}");
                    }
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Findora Tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_error_message_includes_reason() {
        let msg = format_shortcut_unavailable_message("portal service absent");
        assert_eq!(msg, "Global shortcut unavailable: portal service absent");
    }

    #[test]
    fn default_shortcut_constants_match_phase0_spec() {
        assert_eq!(LAUNCHER_SHORTCUT_ID, "toggle_launcher");
        assert_eq!(DEFAULT_SHORTCUT_TRIGGER, "CTRL+SHIFT+space");
    }
}

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use findora_common::ShortcutStatus;
use futures_util::StreamExt;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;

const LAUNCHER_SHORTCUT_ID: &str = "toggle_launcher";

fn emit_status(
    app: &AppHandle,
    status: ShortcutStatus,
    on_status: &(impl Fn(ShortcutStatus) + Send + Sync),
) {
    on_status(status.clone());
    if let Err(err) = app.emit("shortcut-status", &status) {
        eprintln!("[findora] failed to emit shortcut-status: {err}");
    }
}

async fn run_session(
    app: &AppHandle,
    trigger: &str,
    rx: &mut watch::Receiver<Option<String>>,
    on_activate: &(impl Fn(&AppHandle) + Send + Sync),
    on_status: &(impl Fn(ShortcutStatus) + Send + Sync),
) -> Result<(), String> {
    emit_status(app, ShortcutStatus::Registering, on_status);

    let proxy = GlobalShortcuts::new().await.map_err(|e| e.to_string())?;
    let session = proxy.create_session().await.map_err(|e| e.to_string())?;

    let shortcut = NewShortcut::new(LAUNCHER_SHORTCUT_ID, "Toggle Findora Launcher")
        .preferred_trigger(trigger);

    let bind_req = proxy
        .bind_shortcuts(&session, &[shortcut], None)
        .await
        .map_err(|e| e.to_string())?;
    let bind_res = bind_req.response().map_err(|e| e.to_string())?;
    eprintln!("[findora] GlobalShortcuts bound: {:?}", bind_res);

    let bound_trigger = bind_res
        .shortcuts()
        .first()
        .map(|s| s.trigger_description().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| trigger.to_string());

    emit_status(
        app,
        ShortcutStatus::Connected {
            trigger: bound_trigger,
        },
        on_status,
    );

    let mut activated = proxy.receive_activated().await.map_err(|e| e.to_string())?;
    let mut should_continue = true;

    loop {
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_ok() {
                    eprintln!("[findora] Shortcut configuration changed; restarting portal session");
                } else {
                    should_continue = false;
                }
                break;
            }
            maybe_signal = activated.next() => {
                match maybe_signal {
                    Some(signal) if signal.shortcut_id() == LAUNCHER_SHORTCUT_ID => {
                        eprintln!("[findora] GlobalShortcuts Activated signal received");
                        on_activate(app);
                    }
                    Some(_) => {}
                    None => {
                        return Err("GlobalShortcuts signal stream ended (portal restarted?)".to_string());
                    }
                }
            }
        }
    }

    if let Err(err) = session.close().await {
        eprintln!("[findora] failed to close GlobalShortcuts session: {err}");
    }
    if !should_continue {
        return Err("shortcut config channel closed".to_string());
    }
    Ok(())
}

/// Runs the Wayland GlobalShortcuts portal loop when enabled by the user.
/// When `rx` holds `None`, no portal session is created and status remains `Disabled`.
pub async fn run_portal_loop(
    app: AppHandle,
    mut rx: watch::Receiver<Option<String>>,
    on_activate: impl Fn(&AppHandle) + Send + Sync + 'static,
    on_status: impl Fn(ShortcutStatus) + Send + Sync + 'static,
) {
    loop {
        let maybe_trigger = rx
            .borrow_and_update()
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let Some(trigger) = maybe_trigger else {
            emit_status(&app, ShortcutStatus::Disabled, &on_status);
            if rx.changed().await.is_err() {
                break;
            }
            continue;
        };

        match run_session(&app, &trigger, &mut rx, &on_activate, &on_status).await {
            Ok(()) => {
                if rx.has_changed().is_err() {
                    break;
                }
            }
            Err(err) => {
                eprintln!("[findora] GlobalShortcuts error: {err}");
                emit_status(
                    &app,
                    ShortcutStatus::Unavailable { reason: err },
                    &on_status,
                );

                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                }
            }
        }
    }
}

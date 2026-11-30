use std::time::Duration;
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("Connecting to XDG Desktop Portal GlobalShortcuts...");
    let proxy = GlobalShortcuts::new().await?;
    println!("Connected to GlobalShortcuts portal.");

    let session = proxy.create_session().await?;
    println!("Created GlobalShortcuts session: {:?}", session);

    let shortcut = NewShortcut::new("toggle_launcher", "Toggle Findora Launcher")
        .preferred_trigger("CTRL+SHIFT+space");

    println!("Binding shortcut CTRL+SHIFT+space...");
    let bind_req = proxy
        .bind_shortcuts(&session, &[shortcut], None)
        .await?;
    let bind_res = bind_req.response()?;
    println!("BindShortcuts response: {:?}", bind_res);

    let list_req = proxy.list_shortcuts(&session).await?;
    let list_res = list_req.response()?;
    println!("ListShortcuts response: {:?}", list_res);

    println!("Listening for Activated signals for 3 seconds...");
    let mut activated = proxy.receive_activated().await?;
    let timeout = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(timeout);

    loop {
        tokio::select! {
            _ = &mut timeout => {
                println!("Listen window elapsed cleanly (no physical keypress during 3s automated run).");
                break;
            }
            Some(signal) = activated.next() => {
                println!("Received Activated signal: {:?}", signal);
            }
        }
    }

    session.close().await?;
    println!("Session closed cleanly.");
    Ok(())
}

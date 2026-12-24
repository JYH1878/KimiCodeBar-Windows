use kimicodebar::local_usage::zcode_attribution as attribution;
use tauri::{AppHandle, Emitter};

async fn local<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| "zcode_history_unavailable".to_owned())?
}

#[tauri::command]
pub async fn get_zcode_status() -> Result<attribution::Status, String> {
    local(attribution::status).await
}

#[tauri::command]
pub async fn acknowledge_zcode_notices() -> Result<(), String> {
    local(attribution::acknowledge_notices).await
}

#[tauri::command]
pub async fn set_zcode_binding(
    app: AppHandle,
    channel: String,
    account: Option<String>,
    create_only: Option<bool>,
) -> Result<(), String> {
    local(move || {
        attribution::set_binding(&channel, account.as_deref(), create_only.unwrap_or(false))
    })
    .await?;
    let _ = app.emit("local-usage-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn preview_zcode_backfill(
    scope: attribution::Scope,
) -> Result<attribution::Preview, String> {
    local(move || attribution::preview(&scope)).await
}

#[tauri::command]
pub async fn apply_zcode_backfill(
    app: AppHandle,
    scope: attribution::Scope,
    token: String,
) -> Result<u64, String> {
    let count = local(move || attribution::apply(&scope, &token)).await?;
    if count > 0 {
        let _ = app.emit("local-usage-updated", ());
    }
    Ok(count)
}

#[tauri::command]
pub async fn undo_zcode_backfill(app: AppHandle, token: String) -> Result<u64, String> {
    let count = local(move || attribution::undo(&token)).await?;
    if count > 0 {
        let _ = app.emit("local-usage-updated", ());
    }
    Ok(count)
}

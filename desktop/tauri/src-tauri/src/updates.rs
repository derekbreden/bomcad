use super::AppServerState;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

async fn available(app: &AppHandle) -> Result<Option<Update>, String> {
    let handle = app.clone();
    app.updater_builder()
        .timeout(Duration::from_secs(120))
        .on_before_exit(move || {
            handle.state::<AppServerState>().shutdown();
            handle.cleanup_before_exit();
        })
        .build()
        .map_err(|err| err.to_string())?
        .check()
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn check_for_update(app: AppHandle) -> Result<Option<String>, String> {
    Ok(available(&app).await?.map(|update| update.version))
}

#[tauri::command]
pub async fn install_update(app: AppHandle, version: String) -> Result<(), String> {
    let update = available(&app)
        .await?
        .filter(|u| u.version == version)
        .ok_or("The available version changed. Check again.")?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|err| err.to_string())?;
    app.state::<AppServerState>().shutdown();
    app.restart();
}

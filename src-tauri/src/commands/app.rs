use crate::diagnostics::{app_info, AppInfo};
use crate::error::AppResult;

#[tauri::command]
pub fn get_app_info() -> AppResult<AppInfo> {
    Ok(app_info())
}

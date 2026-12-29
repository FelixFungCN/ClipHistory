use crate::config::{self, Hotkey, APP_VERSION};
use crate::hotkey;
use crate::panel;
use crate::state::AppState;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Theme, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_autostart::ManagerExt;

pub fn open_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let res = WebviewWindowBuilder::new(
        app,
        "settings",
        WebviewUrl::App("settings-win.html".into()),
    )
    .title("ClipHistory 设置")
    .inner_size(480.0, 440.0)
    .resizable(false)
    .maximizable(false)
    .minimizable(false)
    .theme(Some(Theme::Light))
    .center()
    .build();
    if let Ok(w) = res {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Value {
    let st = app.state::<AppState>();
    let c = st.config.lock().unwrap();
    json!({
        "hotkey": c.hotkey,
        "hotkeyLabel": config::hotkey_label(&c.hotkey),
        "autostart": c.autostart,
        "retentionDays": c.retention_days,
        "fontScale": c.font_scale,
        "version": APP_VERSION,
    })
}

pub fn apply_autostart(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let res = if enabled {
        app.autolaunch().enable()
    } else {
        app.autolaunch().disable()
    };
    res.map_err(|e| format!("设置开机自启失败: {e}"))?;
    {
        let st = app.state::<AppState>();
        let mut c = st.config.lock().unwrap();
        c.autostart = enabled;
        let _ = c.save();
    }
    {
        let st = app.state::<AppState>();
        let tray = st.tray_autostart.lock().unwrap();
        if let Some(item) = tray.as_ref() {
            let _ = item.set_checked(enabled);
        }
    }
    let _ = app.emit("settings-changed", ());
    Ok(())
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Result<(), String> {
    apply_autostart(&app, enabled)
}

/// 保存保留天数后立即按新天数清理一次图片与文件
#[tauri::command]
pub fn set_retention(app: AppHandle, days: u32) -> Result<Value, String> {
    let days = days.clamp(1, 3650);
    {
        let st = app.state::<AppState>();
        let mut c = st.config.lock().unwrap();
        c.retention_days = days;
        c.save()?;
    }
    let st = app.state::<AppState>();
    let removed = st.db.cleanup_binary(days);
    if removed > 0 {
        panel::notify_changed(&app);
    }
    Ok(json!({ "retentionDays": days, "removed": removed }))
}

#[tauri::command]
pub fn reset_font_scale(app: AppHandle) -> Result<f64, String> {
    {
        let st = app.state::<AppState>();
        let mut c = st.config.lock().unwrap();
        c.font_scale = 1.0;
        c.save()?;
    }
    panel::apply_font_scale(&app);
    let _ = app.emit("settings-changed", ());
    Ok(1.0)
}

#[tauri::command]
pub fn set_hotkey(app: AppHandle, hk: Hotkey) -> Result<Value, String> {
    hotkey::apply_hotkey(&app, hk)?;
    let st = app.state::<AppState>();
    let c = st.config.lock().unwrap();
    Ok(json!({
        "hotkey": c.hotkey,
        "hotkeyLabel": config::hotkey_label(&c.hotkey),
    }))
}

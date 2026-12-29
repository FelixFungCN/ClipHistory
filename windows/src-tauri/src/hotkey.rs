use crate::config::{self, Hotkey};
use crate::state::AppState;
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

pub fn to_shortcut(hk: &Hotkey) -> Result<Shortcut, String> {
    let mut parts: Vec<&str> = Vec::new();
    if hk.mods.iter().any(|m| m == "ctrl") {
        parts.push("ctrl");
    }
    if hk.mods.iter().any(|m| m == "alt") {
        parts.push("alt");
    }
    if hk.mods.iter().any(|m| m == "shift") {
        parts.push("shift");
    }
    if hk.mods.iter().any(|m| m == "win") {
        parts.push("super");
    }
    if parts.is_empty() {
        return Err("至少需要一个修饰键（Ctrl / Alt / Shift / Win）".into());
    }
    parts.push(hk.code.as_str());
    parts
        .join("+")
        .parse::<Shortcut>()
        .map_err(|e| format!("快捷键格式无效: {e}"))
}

pub fn register_current(app: &AppHandle) -> Result<(), String> {
    let hk = {
        let st = app.state::<AppState>();
        let c = st.config.lock().unwrap();
        c.hotkey.clone()
    };
    let sc = to_shortcut(&hk)?;
    app.global_shortcut()
        .register(sc)
        .map_err(|e| e.to_string())
}

/// 校验并立即重新注册全局热键；冲突或无效时恢复旧热键并返回错误
pub fn apply_hotkey(app: &AppHandle, hk: Hotkey) -> Result<(), String> {
    if !config::ALLOWED_CODES.contains(&hk.code.as_str()) {
        return Err("不支持的按键".into());
    }
    let mods: Vec<String> = ["ctrl", "alt", "shift", "win"]
        .iter()
        .filter(|m| hk.mods.iter().any(|x| x == **m))
        .map(|m| m.to_string())
        .collect();
    if mods.is_empty() {
        return Err("至少需要一个修饰键（Ctrl / Alt / Shift / Win）".into());
    }
    let new_hk = Hotkey {
        mods,
        code: hk.code,
    };
    let new_sc = to_shortcut(&new_hk)?;
    let old_hk = {
        let st = app.state::<AppState>();
        let c = st.config.lock().unwrap();
        c.hotkey.clone()
    };
    let old_sc = to_shortcut(&old_hk).ok();
    let _ = app.global_shortcut().unregister_all();
    match app.global_shortcut().register(new_sc) {
        Ok(()) => {
            let st = app.state::<AppState>();
            let mut c = st.config.lock().unwrap();
            c.hotkey = new_hk;
            let _ = c.save();
            Ok(())
        }
        Err(e) => {
            if let Some(old) = old_sc {
                let _ = app.global_shortcut().register(old);
            }
            Err(format!("该快捷键已被其他程序占用或无法注册（{e}）"))
        }
    }
}

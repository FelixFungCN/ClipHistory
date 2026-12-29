use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const APP_DIR_NAME: &str = "ClipHistory";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Hotkey {
    /// 修饰键：ctrl / alt / shift / win
    pub mods: Vec<String>,
    /// 与浏览器 KeyboardEvent.code 一致的按键标识，如 KeyB、Digit1、F5
    pub code: String,
}

impl Default for Hotkey {
    fn default() -> Self {
        Hotkey {
            mods: vec!["ctrl".into()],
            code: "KeyB".into(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct PanelPos {
    pub x: i32,
    pub y: i32,
}

fn default_true_version() -> u32 {
    1
}
fn default_retention() -> u32 {
    30
}
fn default_font_scale() -> f64 {
    1.0
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    #[serde(default = "default_true_version")]
    pub version: u32,
    #[serde(default)]
    pub hotkey: Hotkey,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default = "default_retention")]
    pub retention_days: u32,
    #[serde(default = "default_font_scale")]
    pub font_scale: f64,
    #[serde(default)]
    pub panel_pos: Option<PanelPos>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: 1,
            hotkey: Hotkey::default(),
            autostart: false,
            retention_days: default_retention(),
            font_scale: 1.0,
            panel_pos: None,
        }
    }
}

pub fn data_dir() -> PathBuf {
    match std::env::var("LOCALAPPDATA") {
        Ok(dir) if !dir.is_empty() => PathBuf::from(dir).join(APP_DIR_NAME),
        _ => std::env::temp_dir().join(APP_DIR_NAME),
    }
}

pub fn db_path() -> PathBuf {
    data_dir().join("clipboard.db")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn ensure_data_dir() -> Result<(), String> {
    std::fs::create_dir_all(data_dir()).map_err(|e| format!("创建数据目录失败: {e}"))
}

impl Config {
    pub fn load() -> Config {
        let path = config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(mut c) => {
                    c.sanitize();
                    c
                }
                Err(_) => Config::default(),
            },
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        ensure_data_dir()?;
        let path = config_path();
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| format!("写配置失败: {e}"))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("写配置失败: {e}"))
    }

    pub fn sanitize(&mut self) {
        if self.retention_days == 0 {
            self.retention_days = default_retention();
        }
        self.retention_days = self.retention_days.min(3650);
        if !self.font_scale.is_finite() {
            self.font_scale = 1.0;
        }
        self.font_scale = (self.font_scale.clamp(0.85, 1.4) * 100.0).round() / 100.0;
        if self.hotkey.code.is_empty() || self.hotkey.mods.is_empty() {
            self.hotkey = Hotkey::default();
        }
    }
}

pub fn key_label(code: &str) -> String {
    if let Some(rest) = code.strip_prefix("Key") {
        if rest.len() == 1 {
            return rest.to_string();
        }
    }
    if let Some(rest) = code.strip_prefix("Digit") {
        if rest.len() == 1 {
            return rest.to_string();
        }
    }
    match code {
        "Space" => "Space".into(),
        "Enter" => "Enter".into(),
        "Tab" => "Tab".into(),
        "Backspace" => "Backspace".into(),
        "Delete" => "Delete".into(),
        "Insert" => "Insert".into(),
        "Home" => "Home".into(),
        "End" => "End".into(),
        "PageUp" => "PageUp".into(),
        "PageDown" => "PageDown".into(),
        "ArrowUp" => "↑".into(),
        "ArrowDown" => "↓".into(),
        "ArrowLeft" => "←".into(),
        "ArrowRight" => "→".into(),
        "Backquote" => "`".into(),
        "Minus" => "-".into(),
        "Equal" => "=".into(),
        "BracketLeft" => "[".into(),
        "BracketRight" => "]".into(),
        "Backslash" => "\\".into(),
        "Semicolon" => ";".into(),
        "Quote" => "'".into(),
        "Comma" => ",".into(),
        "Period" => ".".into(),
        "Slash" => "/".into(),
        other => other.to_string(),
    }
}

pub fn hotkey_label(hk: &Hotkey) -> String {
    let mut parts: Vec<String> = Vec::new();
    for m in ["ctrl", "alt", "shift", "win"] {
        if hk.mods.iter().any(|x| x == m) {
            parts.push(match m {
                "ctrl" => "Ctrl".into(),
                "alt" => "Alt".into(),
                "shift" => "Shift".into(),
                _ => "Win".into(),
            });
        }
    }
    parts.push(key_label(&hk.code));
    parts.join("+")
}

pub const ALLOWED_CODES: &[&str] = &[
    "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL",
    "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX",
    "KeyY", "KeyZ", "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7",
    "Digit8", "Digit9", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    "Space", "Insert", "Delete", "Home", "End", "PageUp", "PageDown", "Backquote", "Minus", "Equal",
    "BracketLeft", "BracketRight", "Backslash", "Semicolon", "Quote", "Comma", "Period", "Slash",
];

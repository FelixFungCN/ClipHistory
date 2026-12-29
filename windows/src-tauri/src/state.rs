use crate::config::Config;
use crate::db::Db;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

pub struct AppState {
    pub config: Mutex<Config>,
    pub db: Db,
    pub panel: Mutex<PanelState>,
    /// 每次数据变更递增（对齐 Mac db.onChange 的 generation）
    pub generation: AtomicU64,
    pub tray_autostart: Mutex<Option<tauri::menu::CheckMenuItem<tauri::Wry>>>,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub hwnd: isize,
    pub pid: u32,
    pub bundle: Option<String>,
    pub name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AckInfo {
    pub gen: u64,
    pub q: String,
    pub k: String,
    pub thumb_ids: Vec<i64>,
    /// prepareForShow: 回调后直接标记 last；prepare(隐藏预渲染): 仅在仍隐藏时标记
    pub is_prepare: bool,
    pub require_hidden: bool,
}

pub struct PanelState {
    pub visible: bool,
    pub focused_once: bool,
    pub pending_focus: bool,
    pub page_ready: bool,
    pub current_query: String,
    pub current_kind: String,
    pub target: Option<Target>,
    pub last_gen: Option<u64>,
    pub last_query: Option<String>,
    pub last_kind: Option<String>,
    pub sent_thumbs: HashSet<i64>,
    pub paste_scheduled: bool,
    pub next_token: u64,
    pub prepare_token: u64,
    pub delay_token: u64,
    pub pending_acks: HashMap<u64, AckInfo>,
    pub dragging: bool,
    pub last_hide_ms: u64,
}

impl PanelState {
    pub fn new() -> Self {
        PanelState {
            visible: false,
            focused_once: false,
            pending_focus: false,
            page_ready: false,
            current_query: String::new(),
            current_kind: "all".into(),
            target: None,
            last_gen: None,
            last_query: None,
            last_kind: None,
            sent_thumbs: HashSet::new(),
            paste_scheduled: false,
            next_token: 1,
            prepare_token: 0,
            delay_token: 0,
            pending_acks: HashMap::new(),
            dragging: false,
            last_hide_ms: 0,
        }
    }
}

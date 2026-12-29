#![cfg(windows)]

use crate::clipboard::{self, Captured};
use crate::db::NewItem;
use crate::panel;
use crate::winutil;
use crate::AppState;
use core::ptr::{null, null_mut};
use sha2::{Digest, Sha256};
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostQuitMessage,
    RegisterClassExW, TranslateMessage, MSG, WNDCLASSEXW, WM_CLIPBOARDUPDATE, WM_DESTROY,
    WM_POWERBROADCAST, WS_OVERLAPPED,
};

const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

const MAX_ITEM_BYTES: usize = 1024 * 1024;
const THUMB_MAX_PX: u32 = 96;

static IGNORE_SEQ: AtomicU32 = AtomicU32::new(0);
static LAST_SEQ: AtomicU32 = AtomicU32::new(0);
static APP: OnceLock<AppHandle> = OnceLock::new();

/// 自己回写剪贴板后记录序号，下一次 WM_CLIPBOARDUPDATE 若序号一致则跳过
pub fn mark_self_write() {
    let seq = clipboard::sequence_number();
    IGNORE_SEQ.store(seq, Ordering::SeqCst);
}

pub fn is_blank(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_whitespace() || c == '\u{00A0}' || c == '\u{3000}')
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

pub fn start(app: AppHandle) {
    let _ = APP.set(app);
    std::thread::spawn(|| unsafe {
        run_loop();
    });
}

unsafe fn run_loop() {
    let hinst = GetModuleHandleW(null());
    let cls: Vec<u16> = "ClipHistoryCaptureWindow"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let title: Vec<u16> = "ClipHistoryCaptureWindow"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wc);
    // 隐藏的顶层窗口：既能收 WM_CLIPBOARDUPDATE，也能收广播的 WM_POWERBROADCAST
    let hwnd = CreateWindowExW(
        0,
        cls.as_ptr(),
        title.as_ptr(),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        hinst,
        null(),
    );
    if hwnd.is_null() {
        return;
    }
    AddClipboardFormatListener(hwnd);
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    RemoveClipboardFormatListener(hwnd);
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            handle_update();
            0
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMRESUMEAUTOMATIC || wparam == PBT_APMRESUMESUSPEND {
                if let Some(app) = APP.get() {
                    panel::hide_on_wake(app);
                }
            }
            1
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn handle_update() {
    let Some(app) = APP.get() else {
        return;
    };
    let seq = clipboard::sequence_number();
    if seq == 0 {
        return;
    }
    let ignore = IGNORE_SEQ.swap(0, Ordering::SeqCst);
    if seq == ignore {
        LAST_SEQ.store(seq, Ordering::SeqCst);
        return;
    }
    if LAST_SEQ.load(Ordering::SeqCst) == seq {
        return;
    }
    LAST_SEQ.store(seq, Ordering::SeqCst);

    // 来源 App 记为实际复制时的前台进程（exe FileDescription 优先，回退 exe 文件名）
    let (src_name, src_bundle) = match winutil::foreground_info() {
        Some(f) if f.pid != winutil::current_pid() => (Some(f.name), f.bundle),
        _ => (None, None),
    };

    let Some(cap) = clipboard::read_clipboard() else {
        return;
    };

    let item = match cap {
        Captured::Files { paths, body } => {
            let paths_json = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".into());
            NewItem {
                kind: "file".into(),
                hash: sha256_hex(body.as_bytes()),
                size_bytes: body.len() as i64,
                body,
                data: None,
                uti: None,
                paths: Some(paths_json),
                thumb: None,
                src_bundle,
                src_name,
            }
        }
        Captured::Image { uti, data, rgba } => {
            let hash = sha256_hex(&data);
            let thumb = crate::images::make_thumb_data_url(&rgba, THUMB_MAX_PX);
            NewItem {
                kind: "image".into(),
                body: String::new(),
                size_bytes: data.len() as i64,
                data: Some(data),
                uti: Some(uti.to_string()),
                paths: None,
                thumb,
                hash,
                src_bundle,
                src_name,
            }
        }
        Captured::Text(text) => {
            if text.is_empty() || is_blank(&text) || text.len() > MAX_ITEM_BYTES {
                return;
            }
            NewItem {
                kind: "text".into(),
                hash: sha256_hex(text.as_bytes()),
                size_bytes: text.len() as i64,
                body: text,
                data: None,
                uti: None,
                paths: None,
                thumb: None,
                src_bundle,
                src_name,
            }
        }
    };
    let state = app.state::<AppState>();
    if state.db.insert(&item).is_some() {
        panel::notify_changed(app);
    }
}

use crate::clipboard;
use crate::config::PanelPos;
use crate::db::{self, Item};
use crate::state::{AckInfo, AppState, Target};
use crate::winutil;
use serde_json::{json, Value};
use std::mem::size_of;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, WebviewWindow};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL,
    VK_LBUTTON, VK_V,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
};

pub const PANEL_W: i32 = 720;
pub const PANEL_H: i32 = 520;
const SEARCH_LIMIT: usize = 200;

const INIT_SCRIPT: &str = r#"
window.__clipPlatform = 'windows';
window.__clipPost = function (msg) { window.__TAURI_INTERNALS__.invoke('panel_message', { msg: msg }); };
window.__clipAck = function (token) { window.__TAURI_INTERNALS__.invoke('panel_ack', { token: token }); };
"#;

pub fn create_panel(app: &AppHandle) -> tauri::Result<()> {
    use tauri::{Theme, WebviewUrl, WebviewWindowBuilder};
    WebviewWindowBuilder::new(app, "panel", WebviewUrl::App("panel.html".into()))
        .title("ClipHistory")
        .inner_size(PANEL_W as f64, PANEL_H as f64)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .focused(false)
        .theme(Some(Theme::Light))
        .initialization_script(INIT_SCRIPT)
        .build()?;
    Ok(())
}

pub fn focus_search(app: &AppHandle) {
    eval(app, "window.focusSearch && window.focusSearch()");
}

pub fn show(app: &AppHandle) {
    let Some(win) = panel_window(app) else {
        return;
    };
    cancel_pending_prepare(app);
    cancel_delayed(app);

    // 记录面板打开时的前台窗口 / 进程，作为粘贴目标与「重新复制」的来源
    let panel_hwnd = window_hwnd(&win);
    let fg_hwnd = winutil::foreground_hwnd();
    let mut new_target: Option<Target> = None;
    if fg_hwnd != 0 && Some(fg_hwnd) != panel_hwnd {
        let cls = winutil::class_name(fg_hwnd);
        let is_taskbar = matches!(
            cls.as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "NotifyIconOverflowWindow"
        );
        if !is_taskbar {
            if let Some(f) = winutil::info_for_hwnd(fg_hwnd) {
                if f.pid != winutil::current_pid() {
                    new_target = Some(Target {
                        hwnd: f.hwnd,
                        pid: f.pid,
                        bundle: f.bundle,
                        name: Some(f.name),
                    });
                }
            }
        }
    }

    let (ready, need_prepare) = {
        let st = app.state::<AppState>();
        let mut p = st.panel.lock().unwrap();
        if let Some(t) = new_target {
            p.target = Some(t);
        }
        p.current_query.clear();
        p.current_kind = "all".into();
        p.focused_once = false;
        p.pending_focus = true;
        let gen = st.generation.load(Ordering::SeqCst);
        let need = p.last_gen != Some(gen)
            || p.last_query.as_deref() != Some("")
            || p.last_kind.as_deref() != Some("all");
        (p.page_ready, need)
    };

    let (px, py) = restore_position(app, &win);
    let _ = win.set_position(tauri::PhysicalPosition::new(px, py));

    if ready {
        if need_prepare {
            let (payload, gen, thumb_ids) = build_payload(app);
            eval_prepare_for_show(app, &payload, gen, thumb_ids);
        } else {
            eval(app, "window.prepareEmpty()");
        }
    }

    {
        let st = app.state::<AppState>();
        st.panel.lock().unwrap().visible = true;
    }
    let _ = win.show();
    let _ = win.set_focus();
    if let Some(h) = panel_hwnd {
        winutil::set_foreground(h);
    }
    apply_font_scale(app);
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn hide(app: &AppHandle, restore_focus: bool) {
    let target = {
        let st = app.state::<AppState>();
        let mut p = st.panel.lock().unwrap();
        if !p.visible {
            return;
        }
        p.visible = false;
        p.last_hide_ms = now_ms();
        p.current_query.clear();
        p.current_kind = "all".into();
        p.focused_once = false;
        p.pending_focus = false;
        p.target.clone()
    };
    cancel_delayed(app);
    if let Some(w) = panel_window(app) {
        let _ = w.hide();
    }
    if restore_focus {
        if let Some(t) = target {
            if winutil::is_window(t.hwnd) {
                winutil::set_foreground(t.hwnd);
            }
        }
    }
}

pub fn hide_on_wake(app: &AppHandle) {
    let visible = {
        let st = app.state::<AppState>();
        let p = st.panel.lock().unwrap();
        p.visible
    };
    if visible {
        hide(app, false);
    }
}

pub fn toggle(app: &AppHandle) {
    let visible = {
        let st = app.state::<AppState>();
        let p = st.panel.lock().unwrap();
        p.visible
    };
    if visible {
        hide(app, true);
    } else {
        show(app);
    }
}

/// 托盘左键：面板可见时关闭；若刚刚因点击托盘导致的失焦而隐藏，则不重新打开
pub fn tray_click(app: &AppHandle) {
    let (visible, just_hid) = {
        let st = app.state::<AppState>();
        let p = st.panel.lock().unwrap();
        (p.visible, now_ms().saturating_sub(p.last_hide_ms) < 400)
    };
    if visible {
        hide(app, true);
    } else if !just_hid {
        show(app);
    }
}

pub fn on_focus_changed(app: &AppHandle, focused: bool) {
    if focused {
        let need_focus = {
            let st = app.state::<AppState>();
            let mut p = st.panel.lock().unwrap();
            p.focused_once = true;
            if p.pending_focus {
                p.pending_focus = false;
                true
            } else {
                false
            }
        };
        if need_focus {
            focus_search(app);
        }
    } else {
        let should_hide = {
            let st = app.state::<AppState>();
            let p = st.panel.lock().unwrap();
            p.visible && p.focused_once
        };
        if should_hide {
            hide(app, false);
        }
    }
}

fn panel_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("panel")
}

fn window_hwnd(win: &WebviewWindow) -> Option<isize> {
    win.hwnd().ok().map(|h| h.0 as isize)
}

fn eval(app: &AppHandle, js: &str) {
    if let Some(w) = panel_window(app) {
        let _ = w.eval(js);
    }
}

fn next_token(app: &AppHandle) -> u64 {
    let st = app.state::<AppState>();
    let mut p = st.panel.lock().unwrap();
    p.next_token += 1;
    p.next_token
}

fn cancel_pending_prepare(app: &AppHandle) {
    let st = app.state::<AppState>();
    let mut p = st.panel.lock().unwrap();
    p.prepare_token = p.prepare_token.wrapping_add(1);
}

fn cancel_delayed(app: &AppHandle) {
    let st = app.state::<AppState>();
    let mut p = st.panel.lock().unwrap();
    p.next_token += 1;
    p.delay_token = p.next_token;
    p.paste_scheduled = false;
}

fn fresh_delay_token(app: &AppHandle) -> u64 {
    let st = app.state::<AppState>();
    let mut p = st.panel.lock().unwrap();
    p.next_token += 1;
    p.delay_token = p.next_token;
    p.delay_token
}

pub fn apply_font_scale(app: &AppHandle) {
    let v = {
        let st = app.state::<AppState>();
        let c = st.config.lock().unwrap();
        c.font_scale
    };
    eval(app, &format!("window.setFontScale({:.2})", v));
}

pub fn toast(app: &AppHandle, msg: &str) {
    if let Ok(js_msg) = serde_json::to_string(msg) {
        eval(app, &format!("window.toast && window.toast({})", js_msg));
    }
}

fn keywords(q: &str) -> Vec<String> {
    q.to_lowercase()
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn decode_paths(json_str: Option<&str>) -> Vec<String> {
    match json_str {
        Some(s) if !s.is_empty() => serde_json::from_str::<Vec<String>>(s).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn base_name(p: &str) -> &str {
    let trimmed = p.trim_end_matches(|c| c == '\\' || c == '/');
    trimmed
        .rsplit(|c| c == '\\' || c == '/')
        .next()
        .unwrap_or(p)
}

fn file_label(paths: &[String]) -> String {
    if paths.is_empty() {
        return "文件已不存在".into();
    }
    if paths.len() == 1 {
        return base_name(&paths[0]).to_string();
    }
    let names: Vec<&str> = paths.iter().take(3).map(|p| base_name(p)).collect();
    let suffix = if paths.len() > 3 { "等" } else { "" };
    format!(
        "{} 个文件\u{00A0}\u{00A0}{}{}",
        paths.len(),
        names.join("、"),
        suffix
    )
}

/// 返回 (payload, generation, 本次新带缩略图的条目 id)
fn build_payload(app: &AppHandle) -> (Value, u64, Vec<i64>) {
    let st = app.state::<AppState>();
    let gen = st.generation.load(Ordering::SeqCst);
    let (q, k, sent) = {
        let p = st.panel.lock().unwrap();
        (
            p.current_query.clone(),
            p.current_kind.clone(),
            p.sent_thumbs.clone(),
        )
    };
    let kw = if k == "image" {
        Vec::new()
    } else {
        keywords(&q)
    };
    let rows = st.db.search_display(&kw, SEARCH_LIMIT, &k);
    let total = st.db.count(&kw, &k);
    let mut items: Vec<Value> = Vec::with_capacity(rows.len());
    let mut thumb_ids: Vec<i64> = Vec::new();
    for r in rows {
        let id = r.id;
        let kind = r.kind.clone();
        let mut entry = json!({
            "id": id,
            "kind": kind,
            "src": r.src_name.clone().unwrap_or_else(|| "未知".into()),
            "ts": r.created_at,
        });
        if kind == "image" {
            if let Some(t) = &r.thumb {
                if !t.is_empty() && !sent.contains(&id) {
                    entry["thumb"] = json!(t);
                    thumb_ids.push(id);
                }
            }
        } else if kind == "file" {
            let paths = decode_paths(r.paths.as_deref());
            let missing = !paths
                .iter()
                .any(|p| std::path::Path::new(p).exists());
            entry["body"] = json!(file_label(&paths));
            entry["missing"] = json!(missing);
        } else {
            entry["body"] = json!(r.body);
        }
        items.push(entry);
    }
    let payload = json!({
        "items": items,
        "total": total,
        "query": if k == "image" { String::new() } else { q },
        "kind": k,
    });
    (payload, gen, thumb_ids)
}

fn send_items(app: &AppHandle) {
    {
        let st = app.state::<AppState>();
        let p = st.panel.lock().unwrap();
        if !p.page_ready {
            return;
        }
    }
    let (payload, gen, thumb_ids) = build_payload(app);
    let q = payload["query"].as_str().unwrap_or("").to_string();
    let k = payload["kind"].as_str().unwrap_or("all").to_string();
    let token = next_token(app);
    {
        let st = app.state::<AppState>();
        let mut p = st.panel.lock().unwrap();
        p.pending_acks.insert(
            token,
            AckInfo {
                gen,
                q,
                k,
                thumb_ids,
                is_prepare: false,
                require_hidden: false,
            },
        );
    }
    let js = format!(
        "window.render({});window.__clipAck&&window.__clipAck({});",
        payload, token
    );
    eval(app, &js);
}

fn eval_prepare_for_show(app: &AppHandle, payload: &Value, gen: u64, thumb_ids: Vec<i64>) {
    let token = next_token(app);
    {
        let st = app.state::<AppState>();
        let mut p = st.panel.lock().unwrap();
        p.pending_acks.insert(
            token,
            AckInfo {
                gen,
                q: String::new(),
                k: "all".into(),
                thumb_ids,
                is_prepare: true,
                require_hidden: false,
            },
        );
    }
    let js = format!(
        "window.prepareForShow({});window.__clipAck&&window.__clipAck({});",
        payload, token
    );
    eval(app, &js);
}

/// 复制/删除后趁面板还藏着就把下一屏渲染好，打开时只负责显示
fn prepare_hidden(app: &AppHandle) {
    {
        let st = app.state::<AppState>();
        let p = st.panel.lock().unwrap();
        if p.visible || !p.page_ready {
            return;
        }
        let gen = st.generation.load(Ordering::SeqCst);
        if p.last_gen == Some(gen)
            && p.last_query.as_deref() == Some("")
            && p.last_kind.as_deref() == Some("all")
        {
            return;
        }
    }
    let (payload, gen, thumb_ids) = build_payload(app);
    let token = next_token(app);
    {
        let st = app.state::<AppState>();
        let mut p = st.panel.lock().unwrap();
        p.pending_acks.insert(
            token,
            AckInfo {
                gen,
                q: String::new(),
                k: "all".into(),
                thumb_ids,
                is_prepare: true,
                require_hidden: true,
            },
        );
    }
    let js = format!(
        "window.prepare({});window.__clipAck&&window.__clipAck({});",
        payload, token
    );
    eval(app, &js);
}

pub fn notify_changed(app: &AppHandle) {
    let st = app.state::<AppState>();
    st.generation.fetch_add(1, Ordering::SeqCst);
    let (visible, ready, token) = {
        let mut p = st.panel.lock().unwrap();
        p.prepare_token = p.prepare_token.wrapping_add(1);
        (p.visible, p.page_ready, p.prepare_token)
    };
    if visible {
        send_items(app);
        return;
    }
    if !ready {
        return;
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        let ok = {
            let st = app2.state::<AppState>();
            let p = st.panel.lock().unwrap();
            p.prepare_token == token && !p.visible
        };
        if ok {
            prepare_hidden(&app2);
        }
    });
}

#[tauri::command]
pub fn panel_message(app: AppHandle, msg: Value) {
    handle_message(&app, &msg);
}

#[tauri::command]
pub fn panel_ack(app: AppHandle, token: u64) {
    let st = app.state::<AppState>();
    let info = st.panel.lock().unwrap().pending_acks.remove(&token);
    if let Some(info) = info {
        let mut p = st.panel.lock().unwrap();
        if info.is_prepare {
            let gen_ok = st.generation.load(Ordering::SeqCst) == info.gen;
            let state_ok = p.current_query == info.q && p.current_kind == info.k;
            let hidden_ok = !info.require_hidden || !p.visible;
            if gen_ok && state_ok && hidden_ok {
                p.last_gen = Some(info.gen);
                p.last_query = Some(info.q);
                p.last_kind = Some(info.k);
            }
        }
        for id in info.thumb_ids {
            p.sent_thumbs.insert(id);
        }
    }
}

fn handle_message(app: &AppHandle, msg: &Value) {
    let t = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match t {
        "ready" => {
            {
                let st = app.state::<AppState>();
                let mut p = st.panel.lock().unwrap();
                p.page_ready = true;
                p.sent_thumbs.clear();
            }
            send_items(app);
            apply_font_scale(app);
            let visible = {
                let st = app.state::<AppState>();
                let v = st.panel.lock().unwrap().visible;
                v
            };
            if visible {
                focus_search(app);
            }
        }
        "search" => {
            let q = msg
                .get("q")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let changed = {
                let st = app.state::<AppState>();
                let mut p = st.panel.lock().unwrap();
                if p.current_kind != "image" {
                    p.current_query = q;
                    true
                } else {
                    false
                }
            };
            if changed {
                send_items(app);
            }
        }
        "filter" => {
            let kind = msg
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("all")
                .to_string();
            {
                let st = app.state::<AppState>();
                let mut p = st.panel.lock().unwrap();
                p.current_kind = kind.clone();
                if kind == "image" {
                    p.current_query.clear();
                }
            }
            send_items(app);
        }
        "expand" => {
            let Some(id) = msg.get("id").and_then(|v| v.as_i64()) else {
                return;
            };
            let st = app.state::<AppState>();
            if let Some(item) = st.db.get(id) {
                if item.kind == "text" {
                    let (text, truncated) = db::expand_body(&item.body);
                    let payload = json!({
                        "id": item.id,
                        "body": text,
                        "truncated": truncated,
                    });
                    eval(app, &format!("window.expand({})", payload));
                }
            }
        }
        "font-scale" => {
            let value = msg.get("value").and_then(|v| v.as_f64()).unwrap_or(1.0);
            let v = (value.clamp(0.85, 1.4) * 100.0).round() / 100.0;
            let st = app.state::<AppState>();
            let mut c = st.config.lock().unwrap();
            c.font_scale = v;
            let _ = c.save();
        }
        "drag-start" => {
            let x = msg.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = msg.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            start_drag(app, x, y);
        }
        "delete" => {
            let Some(id) = msg.get("id").and_then(|v| v.as_i64()) else {
                return;
            };
            let st = app.state::<AppState>();
            st.db.delete(id);
            notify_changed(app);
        }
        "copy" => {
            let Some(id) = msg.get("id").and_then(|v| v.as_i64()) else {
                return;
            };
            copy_item(app, id);
        }
        "paste" => {
            let Some(id) = msg.get("id").and_then(|v| v.as_i64()) else {
                return;
            };
            paste_item(app, id);
        }
        "close" => hide(app, true),
        _ => {}
    }
}

fn start_drag(app: &AppHandle, _px: f64, _py: f64) {
    {
        let st = app.state::<AppState>();
        let mut p = st.panel.lock().unwrap();
        if !p.visible || p.dragging {
            return;
        }
        p.dragging = true;
    }
    let Some(win) = panel_window(app) else {
        return;
    };
    let Some(hwnd) = window_hwnd(&win) else {
        return;
    };
    let (scx, scy) = winutil::cursor_pos();
    let (sx, sy) = winutil::window_rect(hwnd)
        .map(|(l, t, _, _)| (l, t))
        .unwrap_or((0, 0));
    let app2 = app.clone();
    std::thread::spawn(move || {
        let mut moved = false;
        loop {
            let down = unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } as u16 & 0x8000;
            if down == 0 {
                break;
            }
            let (cx, cy) = winutil::cursor_pos();
            let dx = cx - scx;
            let dy = cy - scy;
            if !moved {
                // 抖动小于 4px 视为点击，不拖动
                if dx.abs() < 4 && dy.abs() < 4 {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                }
                moved = true;
            }
            unsafe {
                SetWindowPos(
                    hwnd as HWND,
                    std::ptr::null_mut(),
                    sx + dx,
                    sy + dy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        if moved {
            if let Some((l, t, _, _)) = winutil::window_rect(hwnd) {
                let st = app2.state::<AppState>();
                let mut c = st.config.lock().unwrap();
                c.panel_pos = Some(PanelPos { x: l, y: t });
                let _ = c.save();
            }
            eval(&app2, "window.suppressClick && window.suppressClick()");
        }
        let st = app2.state::<AppState>();
        st.panel.lock().unwrap().dragging = false;
    });
}

/// 默认位置：目标窗口所在屏幕工作区水平居中，纵向位于高度的 32% 处
fn default_position_for(work: (i32, i32, i32, i32), pw: i32, ph: i32) -> (i32, i32) {
    let (l, t, r, b) = work;
    let x = l + (r - l - pw) / 2;
    let y = t + ((b - t - ph) as f64 * 0.32).floor() as i32;
    (x, y)
}

fn restore_position(app: &AppHandle, win: &WebviewWindow) -> (i32, i32) {
    // 物理像素尺寸（高 DPI 缩放下不等于 720x520 逻辑像素）
    let (pw, ph) = win
        .outer_size()
        .map(|s| (s.width as i32, s.height as i32))
        .unwrap_or((PANEL_W, PANEL_H));
    let st = app.state::<AppState>();
    let (target_hwnd, saved) = {
        let p = st.panel.lock().unwrap();
        let c = st.config.lock().unwrap();
        (p.target.as_ref().map(|t| t.hwnd), c.panel_pos)
    };
    let work = if let Some(h) = target_hwnd {
        winutil::work_area_for_hwnd(h)
    } else {
        let fg = winutil::foreground_hwnd();
        if fg != 0 {
            winutil::work_area_for_hwnd(fg)
        } else {
            let (cx, cy) = winutil::cursor_pos();
            winutil::work_area_for_point(cx, cy)
        }
    };
    if let Some(s) = saved {
        let cx = s.x + pw / 2;
        let cy = s.y + ph / 2;
        let (l, t, r, b) = work;
        // 保存位置中心不在当前屏幕内时回默认
        if cx >= l && cx < r && cy >= t && cy < b {
            return (s.x, s.y);
        }
    }
    default_position_for(work, pw, ph)
}

fn recopy_item(app: &AppHandle, item: &Item) {
    let st = app.state::<AppState>();
    let (bundle, name) = {
        let p = st.panel.lock().unwrap();
        match &p.target {
            Some(t) => (
                t.bundle.clone().or_else(|| item.src_bundle.clone()),
                t.name.clone().or_else(|| item.src_name.clone()),
            ),
            None => (item.src_bundle.clone(), item.src_name.clone()),
        }
    };
    st.db.recopy(item.id, bundle.as_deref(), name.as_deref());
    notify_changed(app);
}

fn existing_of(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|p| std::path::Path::new(p).exists())
        .cloned()
        .collect()
}

fn schedule_hide(app: &AppHandle) {
    let token = fresh_delay_token(app);
    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1800));
        let still = {
            let st = app2.state::<AppState>();
            let p = st.panel.lock().unwrap();
            p.delay_token == token
        };
        if still {
            hide(&app2, true);
        }
    });
}

/// Ctrl+C 只复制：写回剪贴板、关面板、恢复焦点、不发 Ctrl+V；写入成功同样视为重新复制一次
pub fn copy_item(app: &AppHandle, id: i64) {
    let Some(item) = app.state::<AppState>().db.get(id) else {
        return;
    };
    match item.kind.as_str() {
        "text" => {
            if !clipboard::write_text(&item.body) {
                toast(app, "写入剪贴板失败");
                return;
            }
            recopy_item(app, &item);
            hide(app, true);
        }
        "image" => {
            if !clipboard::write_image(&item) {
                toast(app, "写入剪贴板失败");
                return;
            }
            recopy_item(app, &item);
            hide(app, true);
        }
        "file" => {
            let paths = decode_paths(item.paths.as_deref());
            let exist = existing_of(&paths);
            if exist.is_empty() {
                toast(app, "文件已不存在");
                return;
            }
            if !clipboard::write_files(&exist) {
                toast(app, "写入剪贴板失败");
                return;
            }
            recopy_item(app, &item);
            if exist.len() < paths.len() {
                toast(
                    app,
                    &format!(
                        "已复制 {}/{} 个文件（{} 个已不存在）",
                        exist.len(),
                        paths.len(),
                        paths.len() - exist.len()
                    ),
                );
                schedule_hide(app);
            } else {
                hide(app, true);
            }
        }
        _ => {}
    }
}

fn existing_files_check(paths: &[String]) -> (Vec<String>, String) {
    let exist = existing_of(paths);
    let msg = format!(
        "已粘贴 {}/{} 个文件（{} 个已不存在）",
        exist.len(),
        paths.len(),
        paths.len() - exist.len()
    );
    (exist, msg)
}

/// Enter 或双击粘贴：写回剪贴板 → 关闭面板 → 激活目标窗口 → SendInput Ctrl+V
pub fn paste_item(app: &AppHandle, id: i64) {
    {
        let st = app.state::<AppState>();
        let p = st.panel.lock().unwrap();
        if p.paste_scheduled {
            return;
        }
    }
    let Some(item) = app.state::<AppState>().db.get(id) else {
        return;
    };
    match item.kind.as_str() {
        "text" => {
            if !clipboard::write_text(&item.body) {
                toast(app, "写入剪贴板失败");
                return;
            }
            recopy_item(app, &item);
            perform_paste(app);
        }
        "image" => {
            if !clipboard::write_image(&item) {
                toast(app, "写入剪贴板失败");
                return;
            }
            recopy_item(app, &item);
            perform_paste(app);
        }
        "file" => {
            let paths = decode_paths(item.paths.as_deref());
            let exist = existing_of(&paths);
            if exist.is_empty() {
                toast(app, "文件已不存在");
                return;
            }
            if !clipboard::write_files(&exist) {
                toast(app, "写入剪贴板失败");
                return;
            }
            recopy_item(app, &item);
            if exist.len() < paths.len() {
                let (_, msg) = existing_files_check(&paths);
                toast(app, &msg);
                let token = fresh_delay_token(app);
                {
                    let st = app.state::<AppState>();
                    st.panel.lock().unwrap().paste_scheduled = true;
                }
                let app2 = app.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(1800));
                    let ok = {
                        let st = app2.state::<AppState>();
                        let mut p = st.panel.lock().unwrap();
                        let ok = p.delay_token == token;
                        p.paste_scheduled = false;
                        ok
                    };
                    if ok {
                        perform_paste(&app2);
                    }
                });
            } else {
                perform_paste(app);
            }
        }
        _ => {}
    }
}

fn perform_paste(app: &AppHandle) {
    let (target, visible) = {
        let st = app.state::<AppState>();
        let p = st.panel.lock().unwrap();
        (p.target.clone(), p.visible)
    };
    if !visible {
        return;
    }
    hide(app, false);
    let Some(t) = target else {
        return;
    };
    if winutil::is_window(t.hwnd) {
        winutil::set_foreground(t.hwnd);
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs_f64(1.0);
        std::thread::sleep(Duration::from_millis(20));
        loop {
            let visible = {
                let st = app2.state::<AppState>();
                let v = st.panel.lock().unwrap().visible;
                v
            };
            if visible {
                return;
            }
            let fg = winutil::foreground_hwnd();
            let mut fpid = 0u32;
            if fg != 0 {
                unsafe {
                    GetWindowThreadProcessId(fg as HWND, &mut fpid);
                }
            }
            if fg != 0 && (fg == t.hwnd || fpid == t.pid) {
                unsafe { send_ctrl_v() };
                return;
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    });
}

unsafe fn send_ctrl_v() {
    let make = |vk: u16, up: bool| -> INPUT {
        let mut input: INPUT = std::mem::zeroed();
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
            time: 0,
            dwExtraInfo: 0,
        };
        input
    };
    let inputs = [
        make(VK_CONTROL, false),
        make(VK_V, false),
        make(VK_V, true),
        make(VK_CONTROL, true),
    ];
    SendInput(
        inputs.len() as u32,
        inputs.as_ptr(),
        size_of::<INPUT>() as i32,
    );
}

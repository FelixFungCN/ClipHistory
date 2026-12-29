#![cfg(windows)]

use crate::capture;
use crate::db::Item;
use crate::images;
use core::ptr::null_mut;
use std::time::Duration;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

const CF_DIB: u32 = 8;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;
const CF_UNICODETEXT: u32 = 13;

pub fn reg_format(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
}

fn open_clipboard() -> bool {
    for _ in 0..15 {
        if unsafe { OpenClipboard(null_mut()) } != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    false
}

unsafe fn read_format_bytes(fmt: u32) -> Option<Vec<u8>> {
    let h = GetClipboardData(fmt);
    if h.is_null() {
        return None;
    }
    let size = GlobalSize(h);
    if size == 0 {
        return Some(Vec::new());
    }
    let p = GlobalLock(h);
    if p.is_null() {
        return None;
    }
    let data = std::slice::from_raw_parts(p as *const u8, size).to_vec();
    GlobalUnlock(h);
    Some(data)
}

unsafe fn read_text() -> Option<String> {
    let h = GetClipboardData(CF_UNICODETEXT);
    if h.is_null() {
        return None;
    }
    let p = GlobalLock(h);
    if p.is_null() {
        return None;
    }
    let size = GlobalSize(h);
    let len = size / 2;
    let slice = std::slice::from_raw_parts(p as *const u16, len);
    let end = slice.iter().position(|&c| c == 0).unwrap_or(len);
    let s = String::from_utf16_lossy(&slice[..end]);
    GlobalUnlock(h);
    Some(s)
}

unsafe fn read_files() -> Option<Vec<String>> {
    let h = GetClipboardData(CF_HDROP);
    if h.is_null() {
        return None;
    }
    let hdrop = h as isize as HDROP;
    let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
    if count == 0 {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    let mut paths = Vec::new();
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, null_mut(), 0);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
        let p = String::from_utf16_lossy(&buf[..n as usize]);
        if p.is_empty() {
            continue;
        }
        if !seen.insert(p.clone()) {
            continue;
        }
        // 剔除不存在的路径
        if std::path::Path::new(&p).exists() {
            paths.push(p);
        }
    }
    if paths.is_empty() {
        return None;
    }
    paths.sort();
    Some(paths)
}

/// 系统标记为排除 / 临时 / 禁止历史的内容不入库
unsafe fn should_exclude() -> bool {
    let f_excl = reg_format("ExcludeClipboardContentFromMonitorProcessing");
    if f_excl != 0 && IsClipboardFormatAvailable(f_excl) != 0 {
        return true;
    }
    let f_ignore = reg_format("Clipboard Viewer Ignore");
    if f_ignore != 0 && IsClipboardFormatAvailable(f_ignore) != 0 {
        return true;
    }
    for name in ["CanIncludeClipboardHistory", "CanIncludeInClipboardHistory"] {
        let f = reg_format(name);
        if f != 0 && IsClipboardFormatAvailable(f) != 0 {
            match read_format_bytes(f) {
                Some(b) if b.len() >= 4 => {
                    if u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0 {
                        return true;
                    }
                }
                _ => return true,
            }
        }
    }
    false
}

pub enum Captured {
    Files {
        paths: Vec<String>,
        body: String,
    },
    Image {
        uti: &'static str,
        data: Vec<u8>,
        rgba: image::RgbaImage,
    },
    Text(String),
}

/// 读取当前剪贴板并按「文件 > 图片 > 文本」判定类型，一次复制只返回一条
pub fn read_clipboard() -> Option<Captured> {
    if !open_clipboard() {
        return None;
    }
    let mut files: Option<Vec<String>> = None;
    let mut text: Option<String> = None;
    let mut candidates: Vec<(&'static str, Vec<u8>)> = Vec::new();
    unsafe {
        if !should_exclude() {
            if IsClipboardFormatAvailable(CF_HDROP) != 0 {
                files = read_files();
            }
            if files.is_none() {
                let formats: [(&str, &'static str, bool); 4] = [
                    ("PNG", "PNG", false),
                    ("JFIF", "JPEG", false),
                    ("", "DIBV5", true),
                    ("", "DIB", true),
                ];
                for (name, uti, is_dib) in formats {
                    let fmt = if is_dib {
                        if uti == "DIBV5" {
                            CF_DIBV5
                        } else {
                            CF_DIB
                        }
                    } else {
                        reg_format(name)
                    };
                    if fmt != 0 && IsClipboardFormatAvailable(fmt) != 0 {
                        if let Some(b) = read_format_bytes(fmt) {
                            if !b.is_empty() {
                                candidates.push((uti, b));
                            }
                        }
                    }
                }
                if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
                    text = read_text();
                }
            }
        }
    }
    unsafe {
        CloseClipboard();
    }

    if let Some(paths) = files {
        let body = paths.join("\n");
        return Some(Captured::Files { paths, body });
    }
    for (uti, data) in candidates {
        if let Some(rgba) = images::decode_to_rgba(&data, uti) {
            return Some(Captured::Image {
                uti,
                data,
                rgba,
            });
        }
    }
    if let Some(t) = text {
        return Some(Captured::Text(t));
    }
    None
}

unsafe fn set_data(fmt: u32, bytes: &[u8]) -> bool {
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
    if h.is_null() {
        return false;
    }
    let p = GlobalLock(h);
    if p.is_null() {
        GlobalFree(h);
        return false;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
    }
    GlobalUnlock(h);
    if SetClipboardData(fmt, h).is_null() {
        GlobalFree(h);
        return false;
    }
    true
}

fn with_clipboard_write(f: impl FnOnce() -> bool) -> bool {
    if !open_clipboard() {
        return false;
    }
    unsafe {
        EmptyClipboard();
    }
    let ok = f();
    unsafe {
        CloseClipboard();
    }
    if ok {
        capture::mark_self_write();
    }
    ok
}

pub fn write_text(s: &str) -> bool {
    let mut units: Vec<u16> = s.encode_utf16().collect();
    units.push(0);
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for u in units {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    with_clipboard_write(|| unsafe { set_data(CF_UNICODETEXT, &bytes) })
}

pub fn write_files(paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut units: Vec<u16> = Vec::new();
    for p in paths {
        units.extend(p.encode_utf16());
        units.push(0);
    }
    units.push(0);
    let mut buf = Vec::with_capacity(20 + units.len() * 2);
    buf.extend_from_slice(&20u32.to_le_bytes()); // DROPFILES.pFiles
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    buf.extend_from_slice(&0i32.to_le_bytes()); // fNC
    buf.extend_from_slice(&1i32.to_le_bytes()); // fWide
    for u in units {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    with_clipboard_write(|| unsafe { set_data(CF_HDROP, &buf) })
}

/// 写回图片：保留原始格式（PNG / JFIF），同时附带 CF_DIBV5 与 CF_DIB 兼容只认 DIB 的程序
pub fn write_image(item: &Item) -> bool {
    let uti = item.uti.as_deref().unwrap_or("");
    let Some(data) = item.data.as_deref() else {
        return false;
    };
    if data.is_empty() {
        return false;
    }
    let rgba = images::decode_to_rgba(data, uti);
    with_clipboard_write(|| {
        let mut ok = false;
        unsafe {
            match uti {
                "PNG" => {
                    let f = reg_format("PNG");
                    if f != 0 && set_data(f, data) {
                        ok = true;
                    }
                }
                "JPEG" => {
                    let f = reg_format("JFIF");
                    if f != 0 && set_data(f, data) {
                        ok = true;
                    }
                }
                _ => {}
            }
            if let Some(img) = &rgba {
                let dib5 = images::build_dibv5(img);
                let dib = images::build_dib(img);
                if set_data(CF_DIBV5, &dib5) {
                    ok = true;
                }
                if set_data(CF_DIB, &dib) {
                    ok = true;
                }
            } else if !ok {
                match uti {
                    "DIB" => {
                        if set_data(CF_DIB, data) {
                            ok = true;
                        }
                    }
                    "DIBV5" => {
                        if set_data(CF_DIBV5, data) {
                            ok = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        ok
    })
}

pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

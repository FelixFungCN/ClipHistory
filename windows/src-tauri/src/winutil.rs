#![cfg(windows)]

use core::ffi::c_void;
use core::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
    IsWindow, SetForegroundWindow,
};

#[derive(Clone, Debug)]
pub struct Foreground {
    pub hwnd: isize,
    pub pid: u32,
    pub name: String,
    /// exe 完整路径，对应 Mac 版 src_bundle 的定位用途
    pub bundle: Option<String>,
}

pub fn current_pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

pub fn foreground_hwnd() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

pub fn foreground_info() -> Option<Foreground> {
    let hwnd = foreground_hwnd();
    if hwnd == 0 {
        return None;
    }
    info_for_hwnd(hwnd)
}

pub fn info_for_hwnd(hwnd: isize) -> Option<Foreground> {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd as HWND, &mut pid);
    }
    if pid == 0 {
        return None;
    }
    let (name, bundle) = process_identity(pid)?;
    Some(Foreground {
        hwnd,
        pid,
        name,
        bundle: Some(bundle),
    })
}

pub fn process_identity(pid: u32) -> Option<(String, String)> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let exe = std::path::Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());
        let name = file_description(&path)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| exe.clone());
        Some((name, path))
    }
}

/// exe FileDescription 优先，读不到时回退 exe 文件名
unsafe fn file_description(path: &str) -> Option<String> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dummy = 0u32;
    let size = GetFileVersionInfoSizeW(wide.as_ptr(), &mut dummy);
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr() as *mut c_void) == 0 {
        return None;
    }
    let sub: Vec<u16> = "\\VarFileInfo\\Translation"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut trans_ptr: *mut c_void = null_mut();
    let mut trans_len: u32 = 0;
    if VerQueryValueW(
        buf.as_ptr() as *const c_void,
        sub.as_ptr(),
        &mut trans_ptr,
        &mut trans_len,
    ) == 0
        || trans_ptr.is_null()
        || trans_len < 4
    {
        return None;
    }
    let count = (trans_len as usize) / 4;
    let trans = std::slice::from_raw_parts(trans_ptr as *const u16, count * 2);
    let lang = trans[0];
    let codepage = trans[1];
    let query = format!(
        "\\StringFileInfo\\{:04x}{:04x}\\FileDescription",
        lang, codepage
    );
    let q: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();
    let mut ptr: *mut c_void = null_mut();
    let mut len: u32 = 0;
    if VerQueryValueW(
        buf.as_ptr() as *const c_void,
        q.as_ptr(),
        &mut ptr,
        &mut len,
    ) == 0
        || ptr.is_null()
        || len == 0
    {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr as *const u16, len as usize);
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let s = String::from_utf16_lossy(&slice[..end]).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub fn class_name(hwnd: isize) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd as HWND, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

/// 返回 (left, top, right, bottom) 像素坐标
pub fn work_area_for_hwnd(hwnd: isize) -> (i32, i32, i32, i32) {
    let hmon = unsafe { MonitorFromWindow(hwnd as HWND, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    if unsafe { GetMonitorInfoW(hmon, &mut mi) } != 0 {
        (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
    } else {
        (0, 0, 1280, 720)
    }
}

/// 返回包含指定点的显示器工作区；点不在任何屏幕内时回退主显示器
pub fn work_area_for_point(x: i32, y: i32) -> (i32, i32, i32, i32) {
    let pt = POINT { x, y };
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    if unsafe { GetMonitorInfoW(hmon, &mut mi) } != 0 {
        (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
    } else {
        (0, 0, 1280, 720)
    }
}

pub fn cursor_pos() -> (i32, i32) {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

pub fn window_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(hwnd as HWND, &mut r) } != 0 {
        Some((r.left, r.top, r.right, r.bottom))
    } else {
        None
    }
}

pub fn is_window(hwnd: isize) -> bool {
    unsafe { IsWindow(hwnd as HWND) != 0 }
}

pub fn set_foreground(hwnd: isize) {
    unsafe {
        SetForegroundWindow(hwnd as HWND);
    }
}

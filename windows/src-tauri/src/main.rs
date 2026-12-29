#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod config;
mod db;
mod images;

#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod hotkey;
#[cfg(windows)]
mod panel;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod state;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod winutil;

#[cfg(not(windows))]
fn main() {
    eprintln!("ClipHistory for Windows 只能在 Windows 上运行");
}

#[cfg(windows)]
use state::{AppState, PanelState};
#[cfg(windows)]
use std::sync::atomic::AtomicU64;
#[cfg(windows)]
use std::sync::Mutex;
#[cfg(windows)]
use std::time::Duration;
#[cfg(windows)]
use tauri::{AppHandle, Manager, WindowEvent};
#[cfg(windows)]
use tauri_plugin_autostart::ManagerExt;

#[cfg(windows)]
fn cleanup_now(app: &AppHandle) {
    let days = {
        let st = app.state::<AppState>();
        let c = st.config.lock().unwrap();
        c.retention_days
    };
    let st = app.state::<AppState>();
    let n = st.db.cleanup_binary(days);
    if n > 0 {
        panel::notify_changed(app);
    }
}

#[cfg(windows)]
fn main() {
    let cfg = config::Config::load();
    let db = match db::Db::open(&config::db_path()) {
        Ok(d) => d,
        Err(e) => {
            let _ = config::ensure_data_dir();
            let _ = std::fs::write(
                config::data_dir().join("error.log"),
                format!("db open failed: {e}\n"),
            );
            eprintln!("ClipHistory: db open failed: {e}");
            std::process::exit(1);
        }
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            panel::show(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        panel::toggle(app);
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            panel::panel_message,
            panel::panel_ack,
            settings::get_settings,
            settings::set_autostart,
            settings::set_retention,
            settings::reset_font_scale,
            settings::set_hotkey,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            app.manage(AppState {
                config: Mutex::new(cfg.clone()),
                db,
                panel: Mutex::new(PanelState::new()),
                generation: AtomicU64::new(0),
                tray_autostart: Mutex::new(None),
            });

            // 与注册表 Run 项的实际状态对齐
            let actual = app.autolaunch().is_enabled().unwrap_or(cfg.autostart);
            if actual != cfg.autostart {
                let st = app.state::<AppState>();
                let mut c = st.config.lock().unwrap();
                c.autostart = actual;
                let _ = c.save();
            }

            panel::create_panel(&handle)?;
            if let Err(e) = hotkey::register_current(&handle) {
                eprintln!("ClipHistory: hotkey register failed: {e}");
            }
            tray::build(&handle)?;
            cleanup_now(&handle);

            let h2 = handle.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(24 * 60 * 60));
                cleanup_now(&h2);
            });
            capture::start(handle.clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            let app = window.app_handle();
            match window.label() {
                "panel" => match event {
                    WindowEvent::Focused(focused) => {
                        panel::on_focus_changed(app, *focused);
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        panel::hide(app, false);
                    }
                    _ => {}
                },
                "settings" => {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running ClipHistory");
}

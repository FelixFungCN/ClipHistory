use crate::panel;
use crate::settings;
use crate::state::AppState;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let autostart_on = {
        let st = app.state::<AppState>();
        let c = st.config.lock().unwrap();
        c.autostart
    };
    let settings_item = MenuItem::with_id(app, "settings", "设置…", true, None::<&str>)?;
    let autostart_item =
        CheckMenuItem::with_id(app, "autostart", "开机自启", true, autostart_on, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&settings_item, &autostart_item, &sep, &quit_item])?;
    {
        let st = app.state::<AppState>();
        *st.tray_autostart.lock().unwrap() = Some(autostart_item.clone());
    }
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("ClipHistory")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                panel::tray_click(tray.app_handle());
            }
        })
        .on_menu_event(|app, event| match event.id.as_ref() {
            "settings" => settings::open_settings(app),
            "autostart" => {
                let cur = {
                    let st = app.state::<AppState>();
                    let c = st.config.lock().unwrap();
                    c.autostart
                };
                let _ = settings::apply_autostart(app, !cur);
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        });
    let icon = app.default_window_icon().cloned().or_else(|| {
        tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png")).ok()
    });
    if let Some(icon) = icon {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

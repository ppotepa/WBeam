use eframe::egui::{Context, ViewportCommand};
use std::io;
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
use winreg::{
    enums::{HKEY_CURRENT_USER, KEY_SET_VALUE},
    RegKey,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const ENTRY: &str = "WayBeamDesktop";

fn command() -> io::Result<String> {
    let path = std::env::current_exe()?;
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("Invalid executable path"))?;
    Ok(format!("\"{path}\""))
}

pub fn enabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN)
        .and_then(|key| key.get_value::<String, _>(ENTRY))
        .is_ok_and(|value| command().is_ok_and(|current| current == value))
}

pub fn set_enabled(value: bool) -> io::Result<()> {
    let hive = RegKey::predef(HKEY_CURRENT_USER);
    if value {
        let (key, _) = hive.create_subkey(RUN)?;
        key.set_value(ENTRY, &command()?)
    } else if enabled() {
        hive.open_subkey_with_flags(RUN, KEY_SET_VALUE)?
            .delete_value(ENTRY)
    } else {
        Ok(())
    }
}

fn show(ctx: &Context) {
    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(ViewportCommand::Focus);
    ctx.request_repaint();
}

pub fn create(ctx: &Context) -> Result<TrayIcon, Box<dyn std::error::Error>> {
    let png = eframe::icon_data::from_png_bytes(include_bytes!(
        "../../desktop-tauri/src-tauri/icons/icon.png"
    ))?;
    let icon = Icon::from_rgba(png.rgba, png.width, png.height)?;
    let menu = Menu::new();
    let open = MenuItem::new(format!("Show {}", crate::app_name()), true, None);
    let quit = MenuItem::new("Quit panel", true, None);
    menu.append_items(&[&open, &quit])?;
    let open_id = open.id().clone();
    let quit_id = quit.id().clone();
    let icon = TrayIconBuilder::new()
        .with_tooltip(crate::app_name())
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    let panel = ctx.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if event.id == open_id {
            show(&panel);
        } else if event.id == quit_id {
            crate::diagnostics::record("tray quit requested");
            panel.send_viewport_cmd(ViewportCommand::Close);
            panel.request_repaint();
        }
    }));
    let panel = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            show(&panel);
        }
    }));
    Ok(icon)
}

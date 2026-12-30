#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod adb;
mod diagnostics;
mod host;
mod panel;
mod prefs;
mod touch;
#[cfg(windows)]
mod tray;

#[rustfmt::skip]
#[path = "../../../../host/rust/crates/wbeamd-core/src/domain/device_name.rs"]
mod device_name;

#[rustfmt::skip]
#[path = "../../../../host/rust/crates/wbeamd-core/src/infra/windows_profile.rs"]
mod windows_profile;

use eframe::egui;
use std::{ffi::OsStr, io, path::PathBuf, process::Command};
use windows_profile::WindowsProfile;

fn preview() -> bool {
    WindowsProfile::current() == WindowsProfile::Preview
}

fn app_name() -> &'static str {
    if preview() {
        "WayBeam Preview"
    } else {
        "WayBeam"
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    WindowsProfile::from_env()?;
    diagnostics::initialize();
    let result = run();
    match &result {
        Ok(()) => diagnostics::record("window loop ended normally"),
        Err(error) => diagnostics::record(&format!("window loop failed: {error}")),
    }
    result.map_err(Into::into)
}

fn run() -> eframe::Result {
    let mut opened = false;
    let result = run_with_renderer(eframe::Renderer::Glow, &mut opened);
    // Glutin also reports runtime errors. Never open another panel after
    // workers, the tray or an input session could already have started.
    #[cfg(windows)]
    if let Err(error @ (eframe::Error::OpenGL(_)
        | eframe::Error::Glutin(_)
        | eframe::Error::NoGlutinConfigs(..))) = &result
    {
        if !opened {
            diagnostics::record(&format!(
                "OpenGL unavailable ({error}), retrying with Direct3D 12"
            ));
            return run_with_renderer(eframe::Renderer::Wgpu, &mut opened);
        }
    }
    result
}

fn run_with_renderer(renderer: eframe::Renderer, opened: &mut bool) -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../../desktop-tauri/src-tauri/icons/icon.png"
    ))
    .expect("WayBeam icon");
    let viewport = egui::ViewportBuilder::default()
        .with_icon(icon)
        .with_inner_size([480.0, 545.0])
        .with_min_inner_size([340.0, 330.0]);
    eframe::run_native(
        if preview() {
            "WayBeam Preview"
        } else {
            "WayBeam Desktop"
        },
        eframe::NativeOptions {
            viewport,
            renderer,
            ..Default::default()
        },
        Box::new(|cc| {
            *opened = true;
            let panel = panel::Panel::open(&cc.egui_ctx);
            diagnostics::record("panel initialized");
            Ok(Box::new(panel))
        }),
    )
}

fn exe_dir() -> io::Result<PathBuf> {
    std::env::current_exe()?
        .parent()
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("Could not find the WayBeam executable directory."))
}

fn background_command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

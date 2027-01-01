//! Dual-mode standalone entry point for `Luma.exe` (pure native Rust, zero WebView2).
//!
//! - `Luma.exe --engine`: runs ONLY the D3D11 wallpaper daemon.
//! - `Luma.exe`: ensures the daemon is running, then launches the native `eframe`/`egui` UI.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod color_picker;
mod discover;
mod icons;
mod ipc_client;
mod storage;
mod thumbs;

use std::sync::Arc;
use std::time::Duration;

use eframe::egui;

fn load_viewport_icon() -> Option<Arc<egui::IconData>> {
    let bytes = include_bytes!("../../ui/src-tauri/icons/32x32.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(Arc::new(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }))
}

fn main() {
    // 1. Engine daemon mode: zero GUI / OpenGL initialization.
    if std::env::args().any(|arg| arg == "--engine") {
        if let Err(err) = luma_engine::run_engine(None) {
            eprintln!("[ENGINE] Fatal error: {err:#}");
            std::process::exit(1);
        }
        return;
    }

    // 2. Normal UI launch: ensure background daemon is running.
    if !ipc_client::is_engine_running() {
        let _ = ipc_client::spawn_engine();
        std::thread::sleep(Duration::from_millis(150));
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_decorations(false)
        .with_inner_size([1060.0, 680.0])
        .with_min_inner_size([860.0, 540.0])
        .with_title("Luma");

    if let Some(icon) = load_viewport_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        "Luma",
        options,
        Box::new(|cc| Ok(Box::new(app::LumaApp::new(cc)))),
    ) {
        eprintln!("[UI] Fatal eframe error: {err}");
        std::process::exit(1);
    }
}

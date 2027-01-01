//! Standalone `luma-ui` Tauri v2 backend. Exits completely when the window closes.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod catalog;
mod ipc_client;
mod storage;

use std::path::Path;

use shared::{
    CatalogItem, EngineCommand, EngineConfig, LibraryItem, ShaderConfig, WallpaperConfig,
};

const IMAGE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
const VIDEO_EXTENSIONS: [&str; 4] = ["mp4", "webm", "mkv", "mov"];

fn is_image_extension(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn is_supported_media(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let lower = e.to_ascii_lowercase();
            IMAGE_EXTENSIONS.contains(&lower.as_str()) || VIDEO_EXTENSIONS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

#[tauri::command]
fn get_config() -> EngineConfig {
    storage::load_config()
}

#[tauri::command]
fn get_library() -> Vec<LibraryItem> {
    storage::load_library()
}

#[tauri::command]
fn add_local_wallpaper(path: String) -> Result<Vec<LibraryItem>, String> {
    if !is_supported_media(&path) {
        return Err("Unsupported file format. Use MP4, WebM, MKV, MOV, PNG, JPG, JPEG, or WebP.".to_string());
    }

    let mut items = storage::load_library();
    if items.iter().any(|i| i.path.eq_ignore_ascii_case(&path)) {
        return Ok(items);
    }

    let id = format!(
        "local-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );

    items.insert(
        0,
        LibraryItem {
            id,
            title: storage::derive_title_from_path(&path),
            path,
            source: "local".to_string(),
            author: Some("Local File".to_string()),
            resolution: None,
            thumbnail_url: None,
        },
    );

    storage::save_library(&items)?;
    Ok(items)
}

#[tauri::command]
fn remove_library_item(id: String) -> Result<Vec<LibraryItem>, String> {
    let mut items = storage::load_library();
    items.retain(|i| i.id != id);
    storage::save_library(&items)?;
    Ok(items)
}

#[tauri::command]
fn set_wallpaper(path: String) -> Result<(), String> {
    if !is_supported_media(&path) {
        return Err("Unsupported file format".to_string());
    }

    let mut cfg = storage::load_config();
    cfg.wallpaper = if is_image_extension(&path) {
        WallpaperConfig::Image { path: path.clone() }
    } else {
        WallpaperConfig::Video { path: path.clone() }
    };
    storage::save_config(&cfg)?;

    ipc_client::send_command(&EngineCommand::SetWallpaper { path })
}

#[tauri::command]
fn set_shader(config: ShaderConfig) -> Result<(), String> {
    let mut cfg = storage::load_config();
    cfg.wallpaper = WallpaperConfig::Shader(config.clone());
    storage::save_config(&cfg)?;

    ipc_client::send_command(&EngineCommand::SetShader(config))
}

#[tauri::command]
fn toggle_pause(paused: bool) -> Result<(), String> {
    let cmd = if paused {
        EngineCommand::Pause
    } else {
        EngineCommand::Resume
    };
    ipc_client::send_command(&cmd)
}

#[tauri::command]
fn set_muted(muted: bool) -> Result<(), String> {
    let mut cfg = storage::load_config();
    cfg.muted = muted;
    storage::save_config(&cfg)?;

    if ipc_client::is_engine_running() {
        ipc_client::send_command(&EngineCommand::SetMuted(muted))?;
    }
    Ok(())
}

#[tauri::command]
fn set_start_with_windows(enabled: bool) -> Result<(), String> {
    storage::set_windows_autostart(enabled)?;
    let mut cfg = storage::load_config();
    cfg.start_with_windows = enabled;
    storage::save_config(&cfg)?;
    Ok(())
}

#[tauri::command]
fn set_catalog_url(url: Option<String>) -> Result<(), String> {
    let mut cfg = storage::load_config();
    cfg.catalog_url = url.filter(|u| !u.trim().is_empty());
    storage::save_config(&cfg)?;
    Ok(())
}

#[tauri::command]
fn get_engine_status() -> Result<bool, String> {
    Ok(ipc_client::is_engine_running())
}

#[tauri::command]
fn start_engine() -> Result<(), String> {
    if ipc_client::is_engine_running() {
        return Ok(());
    }
    ipc_client::spawn_engine()
}

#[tauri::command]
async fn fetch_catalog(url: Option<String>) -> Result<Vec<CatalogItem>, String> {
    let effective_url = url.or_else(|| storage::load_config().catalog_url);
    catalog::fetch_catalog(effective_url).await
}

#[tauri::command]
async fn download_and_apply_catalog_item(item: CatalogItem) -> Result<LibraryItem, String> {
    let saved_path = catalog::download_and_verify(&item).await?;

    let mut items = storage::load_library();
    let lib_item = LibraryItem {
        id: item.id.clone(),
        title: item.title.clone(),
        path: saved_path.clone(),
        source: "catalog".to_string(),
        author: Some(item.author.clone()),
        resolution: Some(item.resolution.clone()),
        thumbnail_url: if item.thumbnail_url.is_empty() {
            None
        } else {
            Some(item.thumbnail_url.clone())
        },
    };

    if let Some(existing) = items.iter_mut().find(|i| i.id == item.id) {
        *existing = lib_item.clone();
    } else {
        items.insert(0, lib_item.clone());
    }
    storage::save_library(&items)?;

    set_wallpaper(saved_path)?;
    Ok(lib_item)
}

fn main() {
    // Dual-mode entry point: when invoked with `--engine`, run ONLY the native D3D11 daemon
    // with zero Tauri / WebView2 initialization overhead.
    if std::env::args().any(|arg| arg == "--engine") {
        if let Err(err) = luma_engine::run_engine(None) {
            eprintln!("[ENGINE] Fatal error: {err:#}");
            std::process::exit(1);
        }
        return;
    }

    // Normal UI launch: ensure the background engine daemon is running.
    if !ipc_client::is_engine_running() {
        let _ = ipc_client::spawn_engine();
        std::thread::sleep(std::time::Duration::from_millis(150));
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            get_config,
            get_library,
            add_local_wallpaper,
            remove_library_item,
            set_wallpaper,
            set_shader,
            toggle_pause,
            set_muted,
            set_start_with_windows,
            set_catalog_url,
            get_engine_status,
            start_engine,
            fetch_catalog,
            download_and_apply_catalog_item,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Luma");
}

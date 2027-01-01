//! Persistence for `%APPDATA%\Luma\config.json`, `library.json`, and Windows autostart.

use std::fs;
use std::path::Path;
use std::process::Command;

use luma_shared::{
    app_data_dir, config_path, downloads_dir, library_path, wallpapers_dir, EngineConfig,
    LibraryItem,
};

pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "webm", "mkv", "mov"];
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp"];

pub fn is_image_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn is_supported_media(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let ext = e.to_ascii_lowercase();
            VIDEO_EXTENSIONS.contains(&ext.as_str()) || IMAGE_EXTENSIONS.contains(&ext.as_str())
        })
        .unwrap_or(false)
}

pub fn ensure_dirs() -> Result<(), String> {
    fs::create_dir_all(app_data_dir())
        .map_err(|e| format!("Failed to create Luma directory: {e}"))?;
    fs::create_dir_all(wallpapers_dir())
        .map_err(|e| format!("Failed to create wallpapers directory: {e}"))?;
    fs::create_dir_all(downloads_dir())
        .map_err(|e| format!("Failed to create downloads directory: {e}"))?;
    fs::create_dir_all(app_data_dir().join("thumbs"))
        .map_err(|e| format!("Failed to create thumbs directory: {e}"))?;
    Ok(())
}

pub fn load_config() -> EngineConfig {
    let Ok(raw) = fs::read_to_string(config_path()) else {
        return EngineConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_config(config: &EngineConfig) -> Result<(), String> {
    ensure_dirs()?;
    let json = serde_json::to_string_pretty(config)
        .map_err(|e| format!("Failed to serialize config: {e}"))?;
    fs::write(config_path(), json).map_err(|e| format!("Failed to write config.json: {e}"))
}

pub fn load_library() -> Vec<LibraryItem> {
    let Ok(raw) = fs::read_to_string(library_path()) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_library(items: &[LibraryItem]) -> Result<(), String> {
    ensure_dirs()?;
    let json = serde_json::to_string_pretty(items)
        .map_err(|e| format!("Failed to serialize library: {e}"))?;
    fs::write(library_path(), json).map_err(|e| format!("Failed to write library.json: {e}"))
}

pub fn derive_title_from_path(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.replace(['_', '-'], " "))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Untitled Wallpaper".to_string())
}

/// Registers or removes `"<path_to_Luma.exe>" --engine` under `HKCU\...\Run`.
pub fn set_windows_autostart(enabled: bool) -> Result<(), String> {
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "LumaEngine";

    if enabled {
        let exe_path = std::env::current_exe()
            .map_err(|e| format!("Failed to resolve Luma.exe path: {e}"))?;
        let quoted = format!("\"{}\" --engine", exe_path.display());

        let status = Command::new("reg")
            .args([
                "add",
                RUN_KEY,
                "/v",
                VALUE_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &quoted,
                "/f",
            ])
            .status()
            .map_err(|e| format!("Failed to run reg.exe: {e}"))?;

        if !status.success() {
            return Err("Failed to add Windows startup registry entry".to_string());
        }
    } else {
        let _ = Command::new("reg")
            .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
            .status();
    }

    Ok(())
}

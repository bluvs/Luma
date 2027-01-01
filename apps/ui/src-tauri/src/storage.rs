//! Persistence for `%APPDATA%\Luma\config.json` and `%APPDATA%\Luma\library.json`.

use std::fs;
use std::path::Path;
use std::process::Command;

use shared::{app_data_dir, config_path, library_path, wallpapers_dir, EngineConfig, LibraryItem};

fn ensure_dirs() -> Result<(), String> {
    fs::create_dir_all(app_data_dir())
        .map_err(|e| format!("Failed to create Luma config directory: {e}"))?;
    fs::create_dir_all(wallpapers_dir())
        .map_err(|e| format!("Failed to create Luma wallpapers directory: {e}"))?;
    Ok(())
}

pub fn load_config() -> EngineConfig {
    let path = config_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return EngineConfig::default();
    };
    serde_json::from_str::<EngineConfig>(&raw).unwrap_or_default()
}

pub fn save_config(config: &EngineConfig) -> Result<(), String> {
    ensure_dirs()?;
    let json = serde_json::to_string_pretty(config)
        .map_err(|e| format!("Failed to serialize config: {e}"))?;
    fs::write(config_path(), json).map_err(|e| format!("Failed to write config.json: {e}"))
}

pub fn load_library() -> Vec<LibraryItem> {
    let path = library_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<LibraryItem>>(&raw).unwrap_or_default()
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

/// Registers or removes `LumaEngine` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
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
            .map_err(|e| format!("Failed to invoke reg.exe: {e}"))?;

        if !status.success() {
            return Err("Failed to add Windows startup registry entry".to_string());
        }
    } else {
        // Ignore non-zero exit if the value was already absent.
        let _ = Command::new("reg")
            .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
            .status();
    }

    Ok(())
}

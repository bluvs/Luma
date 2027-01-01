//! Shared IPC message types, catalog/library schemas, shader configs, and path helpers for Luma.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Default named-pipe path for IPC between controller/UI and `luma-engine`.
pub const IPC_PIPE_NAME: &str = r"\\.\pipe\luma-engine-ipc";

/// Returns `%APPDATA%\Luma` on Windows (or falls back to current directory if unset).
pub fn app_data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Luma")
}

/// Path to `%APPDATA%\Luma\config.json`.
pub fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

/// Path to `%APPDATA%\Luma\library.json`.
pub fn library_path() -> PathBuf {
    app_data_dir().join("library.json")
}

/// Path to `%APPDATA%\Luma\wallpapers`.
pub fn wallpapers_dir() -> PathBuf {
    app_data_dir().join("wallpapers")
}

/// Path to `%APPDATA%\Luma\downloads` (GitHub Discover downloads).
pub fn downloads_dir() -> PathBuf {
    app_data_dir().join("downloads")
}

/// Metadata describing an attached physical display monitor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DisplayInfo {
    pub id: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub is_primary: bool,
}

/// Built-in procedural D3D11 HLSL shader presets.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShaderKind {
    FlutedLight,
    FrostedGlass,
}

impl Default for ShaderKind {
    fn default() -> Self {
        Self::FlutedLight
    }
}

/// Live-customizable parameters for built-in procedural HLSL shaders.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ShaderConfig {
    pub kind: ShaderKind,
    /// Primary ambient RGB color in `[0.0, 1.0]`.
    pub color1: [f32; 3],
    /// Secondary ambient RGB color in `[0.0, 1.0]`.
    pub color2: [f32; 3],
    /// Animation speed multiplier (default `1.0`).
    pub speed: f32,
    /// Rib count for `FlutedLight` (default `110.0`) or blur/spread factor for `FrostedGlass`.
    pub density: f32,
}

impl Default for ShaderConfig {
    fn default() -> Self {
        Self {
            kind: ShaderKind::FlutedLight,
            color1: [0.38, 0.44, 0.56],
            color2: [0.22, 0.24, 0.30],
            speed: 1.0,
            density: 110.0,
        }
    }
}

/// Default engine configuration persisted in `%APPDATA%\Luma\config.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EngineConfig {
    /// Target monitor identifier (legacy). Prefer `target_display`.
    pub monitor_id: Option<String>,
    /// Target display index (`None` = span all displays).
    pub target_display: Option<usize>,
    /// Whether playback automatically pauses when a maximized or fullscreen window covers the desktop.
    pub auto_pause: bool,
    /// Whether custom video wallpaper audio is muted (default `true` = zero WASAPI overhead).
    pub video_muted: bool,
    /// Master volume for custom video wallpapers (`0.0..=1.0`, default `0.5`).
    pub video_volume: f32,
    /// Legacy alias kept for compatibility.
    pub volume: f32,
    /// Legacy alias kept for compatibility.
    pub muted: bool,
    /// Whether Luma engine should launch on Windows sign-in.
    pub start_with_windows: bool,
    /// Optional remote `catalog.json` URL for the Discover tab.
    pub catalog_url: Option<String>,
    /// Active wallpaper configuration (video file, static image, or procedural shader).
    pub wallpaper: WallpaperConfig,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            monitor_id: None,
            target_display: None,
            auto_pause: true,
            video_muted: true,
            video_volume: 0.5,
            volume: 0.5,
            muted: true,
            start_with_windows: false,
            catalog_url: None,
            wallpaper: WallpaperConfig::default(),
        }
    }
}

/// Active wallpaper source specification.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WallpaperConfig {
    /// Built-in animated dark monochrome pulse fallback.
    Pulse,
    /// Local video file path rendered via hardware-accelerated Media Foundation / D3D11.
    Video { path: String },
    /// Local static image path (`.png`, `.jpg`, `.jpeg`, `.webp`).
    Image { path: String },
    /// Built-in real-time procedural HLSL shader.
    Shader(ShaderConfig),
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self::Shader(ShaderConfig::default())
    }
}

/// Entry stored in `%APPDATA%\Luma\library.json` (local imported or downloaded catalog wallpaper).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub path: String,
    /// `"local"` or `"catalog"` / `"github"`.
    pub source: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
}

/// Remote or local mock catalog entry matching the Discover schema.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogItem {
    pub id: String,
    pub title: String,
    pub author: String,
    pub thumbnail_url: String,
    pub video_url: String,
    pub sha256: String,
    pub resolution: String,
}

/// Commands sent from a controller/UI to `luma-engine` over the Named Pipe IPC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum EngineCommand {
    SetWallpaper { path: String },
    SetShader(ShaderConfig),
    SetAudio { muted: bool, volume: f32 },
    SetDisplay(Option<usize>),
    Pause,
    Resume,
    SetMuted(bool),
    Shutdown,
}

/// Responses sent from `luma-engine` back to a controller/UI over the Named Pipe IPC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", content = "message", rename_all = "snake_case")]
pub enum EngineResponse {
    Ok,
    Error(String),
}

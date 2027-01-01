# Luma

Lightweight, native Windows wallpaper engine written in Rust using Win32 API, Direct3D 11, and `egui`. Zero Electron, zero WebView2.

## Features

- **Multi-Process Single Binary (`--daemon` / `--ui`)**: Closing the window (`X`) terminates the UI process completely and frees 100% of UI memory while the background daemon stays active in the system tray.
- **Zero-Idle Occlusion Detection**: Uses `EnumWindows` and DWM checks to pause rendering and video decoding (`0%` CPU, `0 MB/s` disk) whenever any maximized or fullscreen window covers the desktop.
- **Multiple Wallpaper Types**: Supports static images, hardware-accelerated MP4 videos (Windows Media Foundation), and built-in HLSL shaders.
- **Interactive D3D11 Effects Overlay**:
  - Renders on top of static, video, and shader wallpapers with minimal overhead (~1-3 MB RAM).
  - **Snow**: Configurable intensity, fall speed, wind drift, and flake size.
  - **Bottom Accumulation**: Snow piles up naturally above the taskbar with configurable max height and a clear button.
  - **Interactive Click**: Clicking the snowdrift on the desktop shakes and disperses snow particles without global hooks.
  - Automatically pauses alongside the wallpaper when the desktop is occluded.
- **Library, Discover & Onboarding**: Manage local wallpapers, download curated wallpapers in the Discover tab, and get started with a built-in first-run tutorial.
- **Portable**: Single standalone `Luma.exe` with persisted settings in `%APPDATA%\Luma\` and optional Windows autostart.

## Performance Benchmarks

Measured on Windows 10/11 with the UI window closed (background daemon only):

| Mode | RAM | CPU | Disk |
| --- | --- | --- | --- |
| Built-in HLSL shader | ~4.5 MB | ~0% | 0 MB/s |
| Static image | ~7 MB | 0% | 0 MB/s |
| Static image + Snow effect | ~8-10 MB | ~0.2% | 0 MB/s |
| 1080p MP4 video (active) | ~85 MB | ~0.4% | ~1.5-2 MB/s |
| Any mode (desktop occluded) | - | 0% | 0 MB/s |

> Video playback RAM reflects native Windows Media Foundation decoder buffers and D3D11 surfaces.

## Usage & CLI Flags

- `Luma.exe` - Starts the background daemon (if not already running) and opens the UI.
- `Luma.exe --daemon` - Runs only the headless wallpaper engine, system tray icon, and Named Pipe IPC server.
- `Luma.exe --ui` - Opens the `egui` interface connected to the running daemon.
- `Luma.exe --autostart` - Starts only the background daemon silently on Windows boot.

## Building from Source

### Prerequisites

- Windows 10/11
- Rust toolchain (MSVC)

### Build

```bash
cargo build --release --bin Luma

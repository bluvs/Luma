# Luma

Lightweight, native Windows wallpaper, effects, and desktop widget engine written in Rust using Win32 API, Direct3D 11, Direct2D/DirectWrite, and `egui`. Zero Electron, zero WebView2.

## Features

- **Multi-Process Single Binary (`--daemon` / `--ui`)**: Closing the window (`X`) terminates the UI process completely and frees 100% of UI memory while the background daemon stays active in the system tray over Named Pipe IPC.
- **Zero-Idle Occlusion Detection**: Uses `EnumWindows` and DWM checks to automatically pause rendering, video decoding, effects, and widget polling (`0%` CPU, `0 MB/s` disk) whenever a maximized or fullscreen window covers the desktop.
- **Wallpapers**: Supports static images, hardware-accelerated MP4 videos (Windows Media Foundation), and built-in HLSL shaders.
- **Interactive D3D11 Effects Overlay**:
  - Renders on top of static, video, and shader wallpapers with minimal overhead (~1-3 MB RAM).
  - **Snow**: Configurable intensity, fall speed, wind drift, and flake size.
  - **Bottom Accumulation**: Snow piles up naturally above the taskbar with configurable max height and a quick clear button.
  - **Interactive Click**: Clicking the snowdrift on the desktop shakes and disperses snow particles without invasive global hooks.
- **Native Direct2D / DirectWrite Widgets**:
  - **8 Built-in Widgets**: Clock, System Stats (CPU / RAM / GPU VRAM), Now Playing (Windows SMTC), Network Speed, Storage, Quick Note, Countdown, and Weather (Open-Meteo, no API key required).
  - **Interactive Layout Canvas**: Drag-and-drop 16:9 desktop preview with snap-to-grid and center guides, syncing live to the desktop.
  - **Full Visual Customization**: Custom text, accent, background, and border colors, opacity, corner radius, padding, text shadows, alignment, bundled `Cinzel` font alongside native Windows fonts, tabular figures (`tnum`) to prevent width jitter, and 1-click style presets (`Minimal`, `Frosted Dark`, `Monochrome Terminal`, `Pure Light`).
  - **Smart Wake-Ups**: On static wallpapers without animated effects, the engine redraws only when widget data changes instead of running a 60 FPS loop.
- **Discover & Onboarding**: Browse and download curated `Animated` and `Static` wallpapers in the Discover tab (with a `Presets` section planned for one-click wallpaper + effect + widget bundles), plus a built-in first-run tutorial.
- **Portable**: Single standalone `Luma.exe` with persisted JSON settings in `%APPDATA%\Luma\` and optional Windows autostart.

## Performance Benchmarks

Measured on Windows 10/11 with the UI window closed (background daemon only):

| Mode | RAM | CPU | Disk |
| --- | --- | --- | --- |
| Built-in HLSL shader | ~4.5 MB | ~0% | 0 MB/s |
| Static image | ~7 MB | 0% | 0 MB/s |
| Static image + Snow effect | ~8-10 MB | ~0.2% | 0 MB/s |
| Static image + Widgets | ~10-13 MB | ~0% | 0 MB/s |
| 1080p MP4 video (active) | ~85 MB | ~0.4% | ~1.5-2 MB/s |
| Any mode (desktop occluded) | - | 0% | 0 MB/s |

> Video playback RAM reflects native Windows Media Foundation decoder buffers and D3D11 surfaces.

## Usage & CLI Flags

- `Luma.exe` - Starts the background daemon (if not already running) and opens the UI.
- `Luma.exe --daemon` - Runs only the headless engine, system tray icon, and Named Pipe IPC server.
- `Luma.exe --ui` - Opens the `egui` interface connected to the running daemon.
- `Luma.exe --autostart` - Starts only the background daemon silently on Windows boot.

## Building from Source

### Prerequisites

- Windows 10/11
- Rust toolchain (MSVC)

### Build

```bash
cargo build --release --bin Luma

# Luma

Lightweight, native Windows wallpaper engine written in Rust. Built for minimal RAM/CPU footprint with a monochrome UI and zero webview/Electron overhead.

## Features

- **Low resource usage** — native Rust engine and `egui` interface; closing the UI window leaves only the background engine running.
- **Standalone portable binary** — single `.exe` with embedded assets and no installer required.
- **Discover tab** — browse and download wallpapers directly from [bluvs/luma-wallpapers](https://github.com/bluvs/luma-wallpapers) with local thumbnail caching.
- **Custom styling** — built-in color customization and clean monochrome interface.

## Download

Grab the latest standalone build from the [Releases](../../releases) page, extract (if zipped), and run `Luma.exe`.

## Build from Source

### Prerequisites

- Windows 10 / 11 (x64)
- [Rust](https://rustup.rs/) (stable toolchain)
- Visual Studio C++ Build Tools (MSVC)

### Compile

```bash
git clone [https://github.com/bluvs/Luma.git](https://github.com/bluvs/Luma.git)
cd Luma
cargo build --release --bin Luma

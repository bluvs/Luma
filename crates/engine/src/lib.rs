//! `luma-engine`: Ultra-lightweight Windows live wallpaper daemon library.

mod audio;
mod desktop;
mod ipc;
mod pause_monitor;
mod renderer;
mod shaders;
mod tray;
mod video;

pub use crate::desktop::enumerate_displays;

use std::ffi::c_void;
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::thread;

use anyhow::{Context, Result};
use luma_shared::{config_path, EngineConfig, ShaderConfig, WallpaperConfig};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT,
};
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PostThreadMessageW, TranslateMessage, MSG, WM_QUIT,
};

use crate::desktop::{bounds_for_display, reposition_hwnd_to_bounds, DesktopWindow};
use crate::ipc::{IpcServer, RenderCommand};
use crate::pause_monitor::{PauseMonitor, PauseState};
use crate::renderer::Renderer;
use crate::tray::TrayIcon;
use crate::video::{is_image_path, MediaFoundationGuard, VideoPlayer};

const SINGLE_INSTANCE_MUTEX_NAME: PCWSTR = w!(r"Global\LumaEngineMutex");

struct ShutdownContext {
    main_thread_id: u32,
    pause_state: Arc<PauseState>,
}

static SHUTDOWN_CONTEXT: OnceLock<ShutdownContext> = OnceLock::new();

/// RAII guard for the named single-instance Win32 mutex.
struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// Acquires `Global\LumaEngineMutex`. Returns `Ok(None)` if another instance is already running.
    fn acquire() -> Result<Option<Self>> {
        let handle = unsafe { CreateMutexW(None, false, SINGLE_INSTANCE_MUTEX_NAME) }
            .context("Failed to create single-instance mutex")?;

        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }

        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = HANDLE::default();
        }
    }
}

/// Asks the Windows memory manager to trim unused resident pages from our working set.
pub(crate) fn trim_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Runs the background wallpaper engine daemon (zero Tauri / WebView2 overhead).
pub fn run_engine(initial_wallpaper: Option<String>) -> Result<()> {
    // 1. Enforce PerMonitorV2 DPI awareness before any window/monitor query.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("Failed to set PerMonitorV2 DPI awareness context")?;
    }

    // 2. Enforce single instance via named global mutex.
    let Some(_instance_guard) = SingleInstanceGuard::acquire()? else {
        #[cfg(debug_assertions)]
        println!("[ENGINE] Another instance is already running. Exiting.");
        return Ok(());
    };

    // Restore the saved wallpaper (video, static image, or shader) from `%APPDATA%\Luma\config.json`
    // unless an explicit wallpaper path was provided.
    let saved_config = load_saved_config();
    let initial_wallpaper_cfg = if let Some(path) = initial_wallpaper {
        if is_image_path(&path) {
            WallpaperConfig::Image { path }
        } else {
            WallpaperConfig::Video { path }
        }
    } else {
        saved_config.wallpaper
    };
    let initial_muted = saved_config.video_muted;
    let initial_volume = saved_config.video_volume.clamp(0.0, 1.0);
    let initial_display = saved_config.target_display;

    // 3. Shared pause/shutdown gate and console signal handler (Ctrl+C / close).
    let pause_state = PauseState::new();
    let main_thread_id = unsafe { GetCurrentThreadId() };
    let _ = SHUTDOWN_CONTEXT.set(ShutdownContext {
        main_thread_id,
        pause_state: Arc::clone(&pause_state),
    });

    unsafe {
        let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), true);
    }

    // 4. Inject borderless click-through window behind desktop icons sized to target display(s).
    let initial_bounds = bounds_for_display(initial_display)?;
    let desktop_window = DesktopWindow::create_for_bounds(initial_bounds)?;
    let hwnd_raw = desktop_window.raw_hwnd();
    let parent_hwnd_raw = desktop_window.raw_parent_hwnd();
    let bounds = desktop_window.bounds();

    // 5. Channel for IPC -> render thread commands.
    let (render_tx, render_rx) = mpsc::channel::<RenderCommand>();

    // 6. Spawn dedicated render thread owning D3D11/DXGI, shaders, and lazy Media Foundation player.
    let render_state = Arc::clone(&pause_state);
    let render_thread = thread::Builder::new()
        .name("luma-render".to_string())
        .spawn(move || -> Result<()> {
            let hwnd = HWND(hwnd_raw as *mut c_void);
            let mut renderer = Renderer::new(hwnd, bounds.width, bounds.height)?;
            // Initialize COM/MF & VideoPlayer lazily so shader/image mode avoids ~60-90 MB MF overhead.
            let mut mf_guard: Option<MediaFoundationGuard> = None;
            let mut video: Option<VideoPlayer> = None;
            let mut muted = initial_muted;
            let mut volume = initial_volume;
            let mut mode = ActiveMode::Shader;
            let mut static_drawn = false;

            let ensure_video = |mf: &mut Option<MediaFoundationGuard>,
                                v: &mut Option<VideoPlayer>,
                                renderer: &Renderer,
                                muted: bool,
                                volume: f32|
             -> Result<()> {
                if mf.is_none() {
                    *mf = Some(MediaFoundationGuard::init()?);
                }
                if v.is_none() {
                    let mut player = VideoPlayer::new(renderer.device())?;
                    player.set_audio(muted, volume);
                    *v = Some(player);
                }
                Ok(())
            };

            let release_video = |mf: &mut Option<MediaFoundationGuard>,
                                 v: &mut Option<VideoPlayer>,
                                 renderer: &Renderer| {
                if let Some(mut player) = v.take() {
                    player.stop();
                    drop(player);
                }
                if mf.take().is_some() {
                    renderer.flush_pipeline_state();
                }
            };

            // Restore initial wallpaper mode.
            match initial_wallpaper_cfg {
                WallpaperConfig::Video { path } if !path.trim().is_empty() => {
                    if let Err(err) =
                        ensure_video(&mut mf_guard, &mut video, &renderer, muted, volume)
                    {
                        eprintln!("[VIDEO] Failed to init Media Foundation: {err:#}");
                    } else if let Some(player) = video.as_mut() {
                        if let Err(err) = player.load(renderer.device(), &path) {
                            eprintln!("[VIDEO] Failed to load startup video '{path}': {err:#}");
                            release_video(&mut mf_guard, &mut video, &renderer);
                        } else {
                            mode = ActiveMode::Video;
                        }
                    }
                }
                WallpaperConfig::Image { path } if !path.trim().is_empty() => {
                    if let Err(err) = renderer.load_static_image(&path) {
                        eprintln!("[IMAGE] Failed to load startup image '{path}': {err:#}");
                    } else {
                        mode = ActiveMode::StaticImage;
                        static_drawn = false;
                    }
                }
                WallpaperConfig::Shader(cfg) => {
                    renderer.set_shader_config(cfg);
                    mode = ActiveMode::Shader;
                }
                _ => {
                    renderer.set_shader_config(ShaderConfig::default());
                    mode = ActiveMode::Shader;
                }
            }

            // Trim shader compiler / startup pages immediately.
            renderer.flush_pipeline_state();
            trim_working_set();

            loop {
                let seen_seq = render_state.command_seq();

                // Drain any pending IPC commands before rendering or blocking.
                while let Ok(cmd) = render_rx.try_recv() {
                    match cmd {
                        RenderCommand::SetWallpaper(path) => {
                            if is_image_path(&path) {
                                release_video(&mut mf_guard, &mut video, &renderer);
                                renderer.clear_static_image();
                                match renderer.load_static_image(&path) {
                                    Ok(()) => {
                                        mode = ActiveMode::StaticImage;
                                        static_drawn = false;
                                    }
                                    Err(err) => {
                                        eprintln!("[IMAGE] Failed to load '{path}': {err:#}");
                                    }
                                }
                                trim_working_set();
                            } else {
                                renderer.clear_static_image();
                                if let Err(err) =
                                    ensure_video(&mut mf_guard, &mut video, &renderer, muted, volume)
                                {
                                    eprintln!("[VIDEO] Failed to init Media Foundation: {err:#}");
                                } else if let Some(player) = video.as_mut() {
                                    match player.load(renderer.device(), &path) {
                                        Ok(()) => {
                                            mode = ActiveMode::Video;
                                        }
                                        Err(err) => {
                                            eprintln!("[VIDEO] Failed to load '{path}': {err:#}");
                                        }
                                    }
                                }
                                trim_working_set();
                            }
                        }
                        RenderCommand::SetShader(cfg) => {
                            release_video(&mut mf_guard, &mut video, &renderer);
                            renderer.clear_static_image();
                            renderer.set_shader_config(cfg);
                            mode = ActiveMode::Shader;
                            static_drawn = false;
                            trim_working_set();
                        }
                        RenderCommand::SetAudio {
                            muted: new_muted,
                            volume: new_volume,
                        } => {
                            muted = new_muted;
                            volume = new_volume.clamp(0.0, 1.0);
                            if let Some(player) = video.as_mut() {
                                player.set_audio(muted, volume);
                            }
                        }
                        RenderCommand::SetDisplay(target) => {
                            if let Ok(new_bounds) = bounds_for_display(target) {
                                let parent = HWND(parent_hwnd_raw as *mut c_void);
                                if let Err(err) =
                                    reposition_hwnd_to_bounds(hwnd, parent, new_bounds)
                                {
                                    eprintln!("[DISPLAY] Failed to reposition surface: {err:#}");
                                }
                                if let Err(err) = renderer.resize(new_bounds.width, new_bounds.height)
                                {
                                    eprintln!("[DISPLAY] Failed to resize swapchain: {err:#}");
                                }
                                if mode == ActiveMode::StaticImage {
                                    static_drawn = false;
                                }
                                trim_working_set();
                            }
                        }
                    }
                }

                if render_state.is_shutdown() {
                    break;
                }

                if render_state.is_paused() {
                    if let Some(player) = video.as_mut() {
                        player.pause();
                    }
                    if mode == ActiveMode::Shader {
                        if let Err(err) = renderer.render_shader_frame() {
                            eprintln!("[SHADER] Preview frame render failed: {err:#}");
                        }
                    }
                    if !render_state.wait_while_idle(false, seen_seq) {
                        break;
                    }
                    if render_state.command_seq() != seen_seq {
                        continue;
                    }
                    if mode == ActiveMode::Video {
                        if let Some(player) = video.as_mut() {
                            player.play();
                        }
                    }
                }

                match mode {
                    ActiveMode::Video => {
                        if let Some(player) = video.as_mut() {
                            if let Some(wait) = player.time_until_next_frame() {
                                if !render_state.wait_timeout_or_command(wait, seen_seq) {
                                    break;
                                }
                                continue;
                            }
                            match player.decode_next_frame(renderer.device(), renderer.context()) {
                                Ok(true) => {
                                    renderer.render_video_frame(player)?;
                                }
                                Ok(false) => {}
                                Err(err) => {
                                    eprintln!("[VIDEO] Hardware decode error: {err:#}");
                                    player.advance_frame_clock();
                                }
                            }
                            player.pump_audio();
                        }
                    }
                    ActiveMode::StaticImage => {
                        if !static_drawn {
                            renderer.render_static_image_once()?;
                            static_drawn = true;
                            trim_working_set();
                        }
                        if !render_state.wait_while_idle(true, seen_seq) {
                            break;
                        }
                    }
                    ActiveMode::Shader => {
                        renderer.render_shader_frame()?;
                    }
                }
            }

            release_video(&mut mf_guard, &mut video, &renderer);
            renderer.flush_pipeline_state();
            drop(renderer);
            Ok(())
        })
        .context("Failed to spawn render thread")?;

    // 7. Install event-driven auto-pause hooks and system tray icon on message-loop thread.
    let pause_monitor = PauseMonitor::install(Arc::clone(&pause_state))?;
    let tray_icon = TrayIcon::create(Arc::clone(&pause_state))?;

    // 8. Start Named Pipe IPC server.
    let ipc_server = IpcServer::start(Arc::clone(&pause_state), main_thread_id, render_tx)?;

    #[cfg(debug_assertions)]
    println!(
        "[ENGINE] Started ({}x{} at {},{})",
        bounds.width, bounds.height, bounds.left, bounds.top
    );

    // 9. Run Win32 message loop until WM_QUIT / Ctrl+C / tray Exit / IPC Shutdown.
    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // 10. Clean shutdown order.
    ipc_server.stop();

    let render_result = render_thread
        .join()
        .map_err(|_| anyhow::anyhow!("Render thread panicked during shutdown"))?;

    drop(tray_icon);
    drop(pause_monitor);
    drop(desktop_window);

    #[cfg(debug_assertions)]
    println!("[ENGINE] Stopped cleanly");

    render_result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveMode {
    Video,
    StaticImage,
    Shader,
}

unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    if matches!(ctrl_type, CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT) {
        if let Some(ctx) = SHUTDOWN_CONTEXT.get() {
            ctx.pause_state.request_shutdown();
            let _ = PostThreadMessageW(ctx.main_thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        return BOOL(1);
    }

    BOOL(0)
}

fn load_saved_config() -> EngineConfig {
    let path = config_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return EngineConfig::default();
    };
    serde_json::from_str::<EngineConfig>(&raw).unwrap_or_default()
}

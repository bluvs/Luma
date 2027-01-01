//! Desktop wallpaper layer injection (`WorkerW` / `Progman` fallback) and Win32 host window.

use anyhow::{bail, Context, Result};
use luma_shared::DisplayInfo;
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, HBRUSH, HDC, HMONITOR,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, FindWindowExW, FindWindowW,
    GetWindowRect, PostQuitMessage, RegisterClassExW, SendMessageTimeoutW, SetParent, SetWindowPos,
    ShowWindow, SystemParametersInfoW, UnregisterClassW, HWND_TOP, SMTO_NORMAL, SPIF_SENDCHANGE,
    SPI_SETDESKWALLPAPER, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_SHOW, WM_CLOSE, WM_DESTROY, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

const WINDOW_CLASS_NAME: PCWSTR = w!("LumaEngineWallpaperWindow");
const WINDOW_TITLE: PCWSTR = w!("Luma Wallpaper Surface");
const PROGMAN_SPAWN_WORKERW_MSG: u32 = 0x052C;

/// Virtual-screen rectangle describing a target monitor.
#[derive(Debug, Clone, Copy)]
pub struct MonitorBounds {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// Target parent layer behind desktop icons.
#[derive(Debug, Clone, Copy)]
struct DesktopLayer {
    /// Window to attach our surface to (`WorkerW` or `Progman` fallback).
    parent: HWND,
    /// Optional sibling (`SHELLDLL_DefView`) we must stay behind when attached directly to `Progman`.
    insert_after: Option<HWND>,
}

/// RAII wrapper around the borderless, click-through child window injected behind desktop icons.
pub struct DesktopWindow {
    hwnd: HWND,
    hinstance: HINSTANCE,
    class_registered: bool,
    bounds: MonitorBounds,
}

impl DesktopWindow {
    /// Injects a wallpaper surface window behind desktop icons sized to the primary monitor.
    ///
    /// Designed around `MonitorBounds` so future multi-monitor support can create one surface
    /// per display without changing the injection pipeline.
    pub fn create_primary() -> Result<Self> {
        let bounds = primary_monitor_bounds()?;
        Self::create_for_bounds(bounds)
    }

    /// Injects a wallpaper surface window covering the specified virtual-screen monitor bounds.
    pub fn create_for_bounds(bounds: MonitorBounds) -> Result<Self> {
        let layer = locate_desktop_layer()?;

        let module = unsafe { GetModuleHandleW(None) }
            .context("Failed to retrieve current module handle")?;
        let hinstance = HINSTANCE(module.0);

        register_window_class(hinstance)?;

        // Compute coordinates relative to the chosen desktop parent window.
        let mut parent_rect = RECT::default();
        let (rel_x, rel_y) = if unsafe { GetWindowRect(layer.parent, &mut parent_rect) }.is_ok() {
            (bounds.left - parent_rect.left, bounds.top - parent_rect.top)
        } else {
            (bounds.left, bounds.top)
        };

        let ex_style = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW;
        let style = WS_POPUP | WS_VISIBLE;

        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                WINDOW_CLASS_NAME,
                WINDOW_TITLE,
                style,
                bounds.left,
                bounds.top,
                bounds.width as i32,
                bounds.height as i32,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .context("Failed to create Luma wallpaper surface window");

        let hwnd = match hwnd {
            Ok(hwnd) => hwnd,
            Err(err) => {
                unsafe {
                    let _ = UnregisterClassW(WINDOW_CLASS_NAME, Some(hinstance));
                }
                return Err(err);
            }
        };

        let window = Self {
            hwnd,
            hinstance,
            class_registered: true,
            bounds,
        };

        unsafe {
            SetParent(window.hwnd, Some(layer.parent))
                .context("Failed to attach wallpaper window to desktop layer")?;

            let z_order_target = layer.insert_after.unwrap_or(HWND_TOP);
            let mut flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            if layer.insert_after.is_none() {
                flags |= SWP_NOZORDER;
            }

            SetWindowPos(
                window.hwnd,
                Some(z_order_target),
                rel_x,
                rel_y,
                bounds.width as i32,
                bounds.height as i32,
                flags,
            )
            .context("Failed to position wallpaper window on desktop layer")?;

            // Re-apply dimensions if only Z-order needed updating.
            if layer.insert_after.is_some() {
                let _ = SetWindowPos(
                    window.hwnd,
                    Some(z_order_target),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }

            let _ = ShowWindow(window.hwnd, SW_SHOW);
        }

        Ok(window)
    }

    /// Returns the raw `HWND` value so it can be sent to the render thread safely.
    ///
    /// # Safety contract
    /// The caller must ensure the render thread finishes and releases any D3D/DXGI swap chain
    /// bound to this window before `DesktopWindow` is dropped.
    pub fn raw_hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Returns the pixel dimensions and origin of this surface.
    pub fn bounds(&self) -> MonitorBounds {
        self.bounds
    }

    /// Returns the raw parent `HWND` (`WorkerW` or `Progman`) so the render thread can
    /// reposition the surface cleanly on `SetDisplay`.
    pub fn raw_parent_hwnd(&self) -> isize {
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetParent(self.hwnd)
                .map(|h| h.0 as isize)
                .unwrap_or(0)
        }
    }
}

/// Repositions an attached wallpaper surface `HWND` to cover `bounds` mapped into `parent`'s coordinates.
pub fn reposition_hwnd_to_bounds(hwnd: HWND, parent: HWND, bounds: MonitorBounds) -> Result<()> {
    let mut parent_rect = RECT::default();
    let (rel_x, rel_y) = if !parent.0.is_null()
        && unsafe { GetWindowRect(parent, &mut parent_rect) }.is_ok()
    {
        (bounds.left - parent_rect.left, bounds.top - parent_rect.top)
    } else {
        (bounds.left, bounds.top)
    };

    unsafe {
        SetWindowPos(
            hwnd,
            None,
            rel_x,
            rel_y,
            bounds.width as i32,
            bounds.height as i32,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        )
        .context("Failed to reposition wallpaper window for target display")?;
    }

    Ok(())
}

/// Enumerates all active physical monitors using Win32 `EnumDisplayMonitors`.
pub fn enumerate_displays() -> Vec<DisplayInfo> {
    let mut displays: Vec<DisplayInfo> = Vec::new();
    let lparam = LPARAM(&mut displays as *mut Vec<DisplayInfo> as isize);

    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_monitors_proc), lparam);
    }

    // Place primary display first for clean, predictable indexing.
    displays.sort_by_key(|d| (!d.is_primary, d.x, d.y));
    for (idx, d) in displays.iter_mut().enumerate() {
        d.id = idx;
        d.name = if d.is_primary {
            format!("Display {} (Primary)", idx + 1)
        } else {
            format!("Display {}", idx + 1)
        };
    }

    displays
}

unsafe extern "system" fn enum_monitors_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<DisplayInfo>);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };

    if GetMonitorInfoW(hmonitor, &mut info).as_bool() {
        let rc = info.rcMonitor;
        let is_primary = (info.dwFlags & MONITORINFOF_PRIMARY) != 0;
        out.push(DisplayInfo {
            id: out.len(),
            name: String::new(),
            x: rc.left,
            y: rc.top,
            width: (rc.right - rc.left).max(1),
            height: (rc.bottom - rc.top).max(1),
            is_primary,
        });
    }

    BOOL(1)
}

/// Computes target `MonitorBounds` for either a specific display id or `None` (all displays union).
pub fn bounds_for_display(target: Option<usize>) -> Result<MonitorBounds> {
    let displays = enumerate_displays();
    if displays.is_empty() {
        return primary_monitor_bounds();
    }

    if let Some(id) = target {
        if let Some(d) = displays.iter().find(|d| d.id == id) {
            return Ok(MonitorBounds {
                left: d.x,
                top: d.y,
                width: d.width as u32,
                height: d.height as u32,
            });
        }
    }

    // `None` = union of all attached monitors (virtual desktop).
    let left = displays.iter().map(|d| d.x).min().unwrap_or(0);
    let top = displays.iter().map(|d| d.y).min().unwrap_or(0);
    let right = displays.iter().map(|d| d.x + d.width).max().unwrap_or(1920);
    let bottom = displays.iter().map(|d| d.y + d.height).max().unwrap_or(1080);

    Ok(MonitorBounds {
        left,
        top,
        width: (right - left).max(1) as u32,
        height: (bottom - top).max(1) as u32,
    })
}

impl Drop for DesktopWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }

            if self.class_registered {
                let _ = UnregisterClassW(WINDOW_CLASS_NAME, Some(self.hinstance));
                self.class_registered = false;
            }

            refresh_desktop_wallpaper();
        }
    }
}

/// Retrieves the pixel bounds of the primary display in DPI-aware coordinates.
pub fn primary_monitor_bounds() -> Result<MonitorBounds> {
    let hmonitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if hmonitor.is_invalid() {
        bail!("Failed to locate primary monitor");
    }

    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };

    if !unsafe { GetMonitorInfoW(hmonitor, &mut info) }.as_bool() {
        bail!("Failed to query primary monitor info");
    }

    let rc = info.rcMonitor;
    let width = (rc.right - rc.left).max(1) as u32;
    let height = (rc.bottom - rc.top).max(1) as u32;

    Ok(MonitorBounds {
        left: rc.left,
        top: rc.top,
        width,
        height,
    })
}

/// Sends `0x052C` to `Progman` and finds the target layer behind `SHELLDLL_DefView`.
///
/// On Windows 10 / older Windows 11 builds, this locates the spawned sibling `WorkerW`.
/// On Windows 11 24H2+ where the secondary `WorkerW` may not be created as a top-level
/// sibling, this falls back to attaching directly to `Progman` behind `SHELLDLL_DefView`.
fn locate_desktop_layer() -> Result<DesktopLayer> {
    let progman = unsafe { FindWindowW(w!("Progman"), None) }
        .context("Failed to locate Progman desktop window")?;

    // Trigger Windows to spawn the WorkerW layer behind desktop icons.
    let mut result: usize = 0;
    unsafe {
        let _ = SendMessageTimeoutW(
            progman,
            PROGMAN_SPAWN_WORKERW_MSG,
            WPARAM(0xD),
            LPARAM(0x1),
            SMTO_NORMAL,
            1000,
            Some(&mut result),
        );
    }

    let mut worker_w = HWND::default();
    let param = LPARAM(&mut worker_w as *mut HWND as isize);

    // Ignoring EnumWindows error result only if a callback deliberately stopped early.
    let _ = unsafe { EnumWindows(Some(find_worker_w_proc), param) };

    if !worker_w.0.is_null() {
        #[cfg(debug_assertions)]
        println!("[ENGINE] Attached target: WorkerW ({:?})", worker_w.0);

        return Ok(DesktopLayer {
            parent: worker_w,
            insert_after: None,
        });
    }

    // Windows 11 24H2+ fallback: attach directly to Progman behind SHELLDLL_DefView.
    let shell_def_view = unsafe { FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) }
        .ok()
        .filter(|h| !h.0.is_null());

    #[cfg(debug_assertions)]
    println!(
        "[ENGINE] Secondary WorkerW not found; using Progman fallback (Win11 24H2+ mode), SHELLDLL_DefView={:?}",
        shell_def_view
    );

    Ok(DesktopLayer {
        parent: progman,
        insert_after: shell_def_view,
    })
}

/// `EnumWindows` callback locating the `WorkerW` sibling directly behind `SHELLDLL_DefView`.
unsafe extern "system" fn find_worker_w_proc(top_handle: HWND, lparam: LPARAM) -> BOOL {
    let def_view = FindWindowExW(Some(top_handle), None, w!("SHELLDLL_DefView"), None);
    if let Ok(def_view_hwnd) = def_view {
        if !def_view_hwnd.0.is_null() {
            if let Ok(next_worker) =
                FindWindowExW(None, Some(top_handle), w!("WorkerW"), None)
            {
                if !next_worker.0.is_null() {
                    let out = lparam.0 as *mut HWND;
                    if !out.is_null() {
                        *out = next_worker;
                        return BOOL(0); // Stop enumeration once found.
                    }
                }
            }
        }
    }

    BOOL(1)
}

fn register_window_class(hinstance: HINSTANCE) -> Result<()> {
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: hinstance,
        lpszClassName: WINDOW_CLASS_NAME,
        hbrBackground: HBRUSH::default(),
        ..Default::default()
    };

    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        bail!("Failed to register Luma wallpaper window class");
    }

    Ok(())
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    match msg {
        WM_CLOSE => {
            PostQuitMessage(0);
            windows::Win32::Foundation::LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            windows::Win32::Foundation::LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Restores/repaints the original Windows desktop wallpaper after detaching our surface.
unsafe fn refresh_desktop_wallpaper() {
    let _ = SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, None, SPIF_SENDCHANGE);

    if let Ok(progman) = FindWindowW(w!("Progman"), None) {
        if !progman.0.is_null() {
            let _ = InvalidateRect(Some(progman), None, true);
        }
    }
}

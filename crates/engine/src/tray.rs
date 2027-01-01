//! Pure Win32 system tray icon (`Shell_NotifyIconW`) backed by a hidden message-only window.

use std::sync::{Arc, OnceLock};

use anyhow::{bail, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, GetCursorPos, LoadIconW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SetForegroundWindow, TrackPopupMenu, UnregisterClassW,
    HICON, HWND_MESSAGE, IDI_APPLICATION, LR_DEFAULTCOLOR, MF_SEPARATOR, MF_STRING,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_COMMAND, WM_CONTEXTMENU, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
};

use crate::pause_monitor::PauseState;

const TRAY_WINDOW_CLASS: PCWSTR = w!("LumaEngineTrayWindow");
const TRAY_ICON_ID: u32 = 1;
const WM_TRAY_ICON: u32 = WM_APP + 1;

const TRAY_ICON_LIGHT_PNG: &[u8] = include_bytes!("../../../assets/logo/tray-light-32.png");
const TRAY_ICON_DARK_PNG: &[u8] = include_bytes!("../../../assets/logo/tray-dark-32.png");

const IDM_OPEN_LUMA: usize = 1001;
const IDM_TOGGLE_PAUSE: usize = 1002;
const IDM_EXIT: usize = 1003;

struct TrayContext {
    pause_state: Arc<PauseState>,
}

static TRAY_CONTEXT: OnceLock<TrayContext> = OnceLock::new();

/// RAII wrapper around the Win32 notification-area icon and its hidden message-only window.
///
/// Calls `Shell_NotifyIconW(NIM_DELETE, ...)` on drop so no ghost icon lingers in the taskbar.
pub struct TrayIcon {
    hwnd: HWND,
    hinstance: HINSTANCE,
    nid: NOTIFYICONDATAW,
    custom_icon: Option<HICON>,
    icon_added: bool,
    class_registered: bool,
}

impl TrayIcon {
    /// Creates the hidden message-only window and registers the system tray icon.
    pub fn create(pause_state: Arc<PauseState>) -> Result<Self> {
        let _ = TRAY_CONTEXT.set(TrayContext { pause_state });

        let module = unsafe { GetModuleHandleW(None)? };
        let hinstance = HINSTANCE(module.0);

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_window_proc),
            hInstance: hinstance,
            lpszClassName: TRAY_WINDOW_CLASS,
            ..Default::default()
        };

        if unsafe { RegisterClassExW(&wc) } == 0 {
            bail!("Failed to register tray message window class");
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                TRAY_WINDOW_CLASS,
                w!("Luma Tray Window"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance),
                None,
            )
        };

        let hwnd = match hwnd {
            Ok(h) => h,
            Err(err) => {
                unsafe {
                    let _ = UnregisterClassW(TRAY_WINDOW_CLASS, Some(hinstance));
                }
                return Err(err.into());
            }
        };

        let (hicon, custom_icon) = match load_embedded_tray_icon() {
            Ok(icon) => (icon, Some(icon)),
            Err(_) => (unsafe { LoadIconW(None, IDI_APPLICATION) }?, None),
        };

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: hicon,
            ..Default::default()
        };

        let tooltip: Vec<u16> = "Luma Live Wallpaper Engine".encode_utf16().collect();
        let copy_len = tooltip.len().min(nid.szTip.len().saturating_sub(1));
        nid.szTip[..copy_len].copy_from_slice(&tooltip[..copy_len]);

        let mut tray = Self {
            hwnd,
            hinstance,
            nid,
            custom_icon,
            icon_added: false,
            class_registered: true,
        };

        if !unsafe { Shell_NotifyIconW(NIM_ADD, &tray.nid) }.as_bool() {
            bail!("Shell_NotifyIconW(NIM_ADD) failed");
        }
        tray.icon_added = true;

        Ok(tray)
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            if self.icon_added {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.nid);
                self.icon_added = false;
            }
            if let Some(icon) = self.custom_icon.take() {
                let _ = DestroyIcon(icon);
            }
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
            if self.class_registered {
                let _ = UnregisterClassW(TRAY_WINDOW_CLASS, Some(self.hinstance));
                self.class_registered = false;
            }
        }
    }
}

/// Detects whether Windows uses a light taskbar theme and creates the matching
/// transparent-background `HICON` from the embedded PNG bytes.
fn load_embedded_tray_icon() -> Result<HICON> {
    let png_bytes = if is_light_taskbar_theme() {
        TRAY_ICON_DARK_PNG
    } else {
        TRAY_ICON_LIGHT_PNG
    };

    let icon = unsafe {
        CreateIconFromResourceEx(png_bytes, true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR)
    }?;
    Ok(icon)
}

fn is_light_taskbar_theme() -> bool {
    let mut value: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;

    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };

    status.is_ok() && value == 1
}

unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_ICON => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_context_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                IDM_OPEN_LUMA => {
                    launch_ui();
                }
                IDM_TOGGLE_PAUSE => {
                    if let Some(ctx) = TRAY_CONTEXT.get() {
                        let _now_manual_paused = ctx.pause_state.toggle_manual_paused();
                        #[cfg(debug_assertions)]
                        println!(
                            "[TRAY] Manual pause {}",
                            if _now_manual_paused { "enabled" } else { "disabled" }
                        );
                    }
                }
                IDM_EXIT => {
                    if let Some(ctx) = TRAY_CONTEXT.get() {
                        ctx.pause_state.request_shutdown();
                    }
                    PostQuitMessage(0);
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };

    let pause_label = match TRAY_CONTEXT.get() {
        Some(ctx) if ctx.pause_state.is_manual_paused() => w!("Resume"),
        _ => w!("Pause"),
    };

    let _ = AppendMenuW(menu, MF_STRING, IDM_OPEN_LUMA, w!("Open Luma"));
    let _ = AppendMenuW(menu, MF_STRING, IDM_TOGGLE_PAUSE, pause_label);
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT, w!("Exit"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);

    // Required by Win32 so clicking outside the menu properly dismisses it.
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
        pt.x,
        pt.y,
        Some(0),
        hwnd,
        None,
    );
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

/// Spawns the standalone configurator UI (`Luma.exe` with no arguments).
fn launch_ui() {
    match std::env::current_exe() {
        Ok(exe_path) => {
            #[cfg(debug_assertions)]
            println!("[TRAY] Launching UI: {}", exe_path.display());

            if let Err(err) = std::process::Command::new(&exe_path).spawn() {
                eprintln!("[TRAY] Failed to launch '{}': {err}", exe_path.display());
            }
        }
        Err(err) => {
            eprintln!("[TRAY] Failed to resolve current executable path: {err}");
        }
    }
}

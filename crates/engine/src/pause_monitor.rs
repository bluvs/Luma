//! Event-driven auto-pause monitor using `SetWinEventHook` and `SHQueryUserNotificationState`.
//!
//! Combines automatic desktop occlusion detection (`auto_paused`) with manual pause state
//! (`manual_paused`) controlled by the system tray or IPC commands. When paused, the render
//! thread sleeps on a `Condvar` (0% CPU/GPU, zero polling).

use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, IsWindowVisible, IsZoomed,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, OBJID_WINDOW,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

static GLOBAL_PAUSE_STATE: OnceLock<Arc<PauseState>> = OnceLock::new();
static LAST_COVERED_CHECK: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
const COVERED_CHECK_INTERVAL: Duration = Duration::from_millis(250);

struct RenderGate {
    auto_paused: bool,
    manual_paused: bool,
    shutdown: bool,
    command_seq: u64,
}

impl RenderGate {
    fn is_paused(&self) -> bool {
        self.auto_paused || self.manual_paused
    }
}

/// Thread-safe synchronization gate shared between the Win32 message loop, tray, IPC, and render thread.
pub struct PauseState {
    gate: Mutex<RenderGate>,
    condvar: Condvar,
}

impl PauseState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            gate: Mutex::new(RenderGate {
                auto_paused: false,
                manual_paused: false,
                shutdown: false,
                command_seq: 0,
            }),
            condvar: Condvar::new(),
        })
    }

    /// Returns the current command sequence counter used to wake an idle render thread.
    pub fn command_seq(&self) -> u64 {
        match self.gate.lock() {
            Ok(g) => g.command_seq,
            Err(poisoned) => poisoned.into_inner().command_seq,
        }
    }

    /// Wakes the render thread (e.g., after sending an IPC command while idle on a static image).
    pub fn notify_command(&self) {
        let mut guard = match self.gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.command_seq = guard.command_seq.wrapping_add(1);
        self.condvar.notify_all();
    }

    /// Blocks the render thread while paused OR while displaying a static image until
    /// resumed, a new command arrives, or shutdown is requested (0% CPU/GPU).
    ///
    /// Returns `true` when the loop should continue, or `false` on shutdown.
    pub fn wait_while_idle(&self, idle_static: bool, last_seq: u64) -> bool {
        let guard = match self.gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let guard = match self.condvar.wait_while(guard, |state| {
            (state.is_paused() || idle_static) && !state.shutdown && state.command_seq == last_seq
        }) {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        !guard.shutdown
    }

    /// Returns `true` if either auto-pause or manual pause is currently active.
    pub fn is_paused(&self) -> bool {
        match self.gate.lock() {
            Ok(g) => g.is_paused(),
            Err(poisoned) => poisoned.into_inner().is_paused(),
        }
    }

    /// Returns `true` if manual pause is currently enabled.
    pub fn is_manual_paused(&self) -> bool {
        match self.gate.lock() {
            Ok(g) => g.manual_paused,
            Err(poisoned) => poisoned.into_inner().manual_paused,
        }
    }

    /// Blocks the calling render thread while paused without consuming CPU/GPU cycles.
    ///
    /// Returns `true` when rendering should continue, or `false` once shutdown is requested.
    #[allow(dead_code)]
    pub fn wait_while_paused(&self) -> bool {
        let guard = match self.gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let guard = match self
            .condvar
            .wait_while(guard, |state| state.is_paused() && !state.shutdown)
        {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        !guard.shutdown
    }

    /// Blocks the render thread until `timeout` expires OR a command/shutdown arrives.
    ///
    /// Used to pace video decoding cleanly to the video's native frame rate without polling.
    /// Returns `true` when the loop should continue, or `false` on shutdown.
    pub fn wait_timeout_or_command(&self, timeout: std::time::Duration, last_seq: u64) -> bool {
        let guard = match self.gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        if guard.shutdown || guard.is_paused() || guard.command_seq != last_seq {
            return !guard.shutdown;
        }

        let (guard, _) = match self.condvar.wait_timeout(guard, timeout) {
            Ok(res) => res,
            Err(poisoned) => poisoned.into_inner(),
        };

        !guard.shutdown
    }

    /// Returns `true` if a clean shutdown has been requested.
    pub fn is_shutdown(&self) -> bool {
        match self.gate.lock() {
            Ok(g) => g.shutdown,
            Err(poisoned) => poisoned.into_inner().shutdown,
        }
    }

    /// Updates the automatic occlusion pause state, logging effective transitions in debug builds.
    pub fn set_auto_paused(&self, auto_paused: bool) {
        let mut guard = match self.gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let was_paused = guard.is_paused();
        guard.auto_paused = auto_paused;
        let now_paused = guard.is_paused();
        Self::on_transition(was_paused, now_paused, &self.condvar);
    }

    /// Updates the manual user pause state (tray / IPC).
    pub fn set_manual_paused(&self, manual_paused: bool) {
        let mut guard = match self.gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let was_paused = guard.is_paused();
        guard.manual_paused = manual_paused;
        let now_paused = guard.is_paused();
        Self::on_transition(was_paused, now_paused, &self.condvar);
    }

    /// Toggles the manual pause state and returns the new manual pause value.
    pub fn toggle_manual_paused(&self) -> bool {
        let mut guard = match self.gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let was_paused = guard.is_paused();
        guard.manual_paused = !guard.manual_paused;
        let now_manual = guard.manual_paused;
        let now_paused = guard.is_paused();
        Self::on_transition(was_paused, now_paused, &self.condvar);
        now_manual
    }

    fn on_transition(was_paused: bool, now_paused: bool, condvar: &Condvar) {
        if was_paused == now_paused {
            return;
        }

        #[cfg(debug_assertions)]
        {
            if now_paused {
                println!("[ENGINE] Paused");
            } else {
                println!("[ENGINE] Resumed");
            }
        }

        if now_paused {
            crate::trim_working_set();
        } else {
            condvar.notify_all();
        }
    }

    /// Signals the render thread to exit immediately and wakes it if paused.
    pub fn request_shutdown(&self) {
        let mut guard = match self.gate.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        guard.shutdown = true;
        self.condvar.notify_all();
    }
}

/// Manages Win32 accessibility hooks that detect desktop occlusion.
///
/// Must be created and dropped on the thread running the Win32 message loop.
pub struct PauseMonitor {
    hooks: Vec<HWINEVENTHOOK>,
    state: Arc<PauseState>,
}

impl PauseMonitor {
    /// Installs `SetWinEventHook` listeners and performs an initial occlusion check.
    pub fn install(state: Arc<PauseState>) -> Result<Self> {
        let _ = GLOBAL_PAUSE_STATE.set(Arc::clone(&state));

        let events = [
            EVENT_SYSTEM_FOREGROUND,
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_SYSTEM_MINIMIZEEND,
        ];

        let mut hooks = Vec::with_capacity(events.len());
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;

        for event in events {
            let hook = unsafe {
                SetWinEventHook(event, event, None, Some(win_event_proc), 0, 0, flags)
            };

            if hook.is_invalid() {
                for existing in hooks {
                    unsafe {
                        let _ = UnhookWinEvent(existing);
                    }
                }
                bail!("SetWinEventHook failed for event 0x{event:04X}");
            }

            hooks.push(hook);
        }

        let monitor = Self { hooks, state };
        // Evaluate immediately so we start paused if the desktop is already covered.
        monitor.evaluate();
        Ok(monitor)
    }

    /// Evaluates whether the desktop is currently covered and updates `PauseState`.
    pub fn evaluate(&self) {
        let covered = is_desktop_covered();
        self.state.set_auto_paused(covered);
    }
}

impl Drop for PauseMonitor {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    // Location changes fire frequently for child controls; only inspect top-level foreground changes.
    if event == EVENT_OBJECT_LOCATIONCHANGE && id_object != OBJID_WINDOW.0 {
        return;
    }

    // Throttle GetForegroundWindow / fullscreen checks to at most once every 250ms.
    let now = Instant::now();
    let gate = LAST_COVERED_CHECK.get_or_init(|| Mutex::new(None));
    if let Ok(mut last) = gate.lock() {
        if let Some(prev) = *last {
            if now.duration_since(prev) < COVERED_CHECK_INTERVAL {
                return;
            }
        }
        *last = Some(now);
    }

    if event == EVENT_OBJECT_LOCATIONCHANGE {
        let fg = GetForegroundWindow();
        if hwnd != fg {
            return;
        }
    }

    if let Some(state) = GLOBAL_PAUSE_STATE.get() {
        state.set_auto_paused(is_desktop_covered());
    }
}

/// Returns `true` if a fullscreen/maximized application or busy notification state covers the desktop.
fn is_desktop_covered() -> bool {
    if let Ok(notification_state) = unsafe { SHQueryUserNotificationState() } {
        if notification_state == QUNS_RUNNING_D3D_FULL_SCREEN || notification_state == QUNS_BUSY {
            return true;
        }
    }

    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return false;
    }

    if !unsafe { IsWindowVisible(fg) }.as_bool() {
        return false;
    }

    if is_ignored_shell_window(fg) {
        return false;
    }

    if unsafe { IsZoomed(fg) }.as_bool() {
        return true;
    }

    is_window_covering_monitor(fg)
}

/// Ignores the desktop and taskbar shell windows (`Progman`, `WorkerW`, `Shell_TrayWnd`).
fn is_ignored_shell_window(hwnd: HWND) -> bool {
    let mut buffer = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if len <= 0 {
        return false;
    }

    let class_name = String::from_utf16_lossy(&buffer[..len as usize]);
    matches!(
        class_name.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd"
    )
}

/// Checks if the window's bounding rectangle spans the entire monitor it resides on.
fn is_window_covering_monitor(hwnd: HWND) -> bool {
    let mut window_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut window_rect) }.is_err() {
        return false;
    }

    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_invalid() {
        return false;
    }

    let mut monitor_info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };

    if !unsafe { GetMonitorInfoW(monitor, &mut monitor_info) }.as_bool() {
        return false;
    }

    let mr = monitor_info.rcMonitor;
    window_rect.left <= mr.left
        && window_rect.top <= mr.top
        && window_rect.right >= mr.right
        && window_rect.bottom >= mr.bottom
}

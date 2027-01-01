//! Named Pipe IPC server (`\\.\pipe\luma-engine-ipc`) using Win32 `CreateNamedPipeW`.
//!
//! Accepts newline-delimited JSON `EngineCommand` messages and responds with JSON `EngineResponse`.

use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result};
#[cfg(debug_assertions)]
use luma_shared::IPC_PIPE_NAME;
use luma_shared::{EngineCommand, EngineResponse, ShaderConfig};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};

use crate::pause_monitor::PauseState;
use crate::video::validate_wallpaper_path;

const PIPE_NAME_W: PCWSTR = w!(r"\\.\pipe\luma-engine-ipc");
const PIPE_BUFFER_SIZE: u32 = 4096;

/// Commands forwarded from the IPC thread to the render thread.
#[derive(Debug)]
pub enum RenderCommand {
    SetWallpaper(String),
    SetShader(ShaderConfig),
    SetAudio { muted: bool, volume: f32 },
    SetDisplay(Option<usize>),
}

/// Handle owning the background Named Pipe IPC server thread.
pub struct IpcServer {
    pause_state: Arc<PauseState>,
    handle: Option<JoinHandle<()>>,
}

impl IpcServer {
    /// Starts the Named Pipe listener on a dedicated background thread.
    pub fn start(
        pause_state: Arc<PauseState>,
        main_thread_id: u32,
        render_tx: Sender<RenderCommand>,
    ) -> Result<Self> {
        let server_state = Arc::clone(&pause_state);
        let handle = thread::Builder::new()
            .name("luma-ipc".to_string())
            .spawn(move || {
                run_ipc_loop(server_state, main_thread_id, render_tx);
            })
            .context("Failed to spawn IPC server thread")?;

        Ok(Self {
            pause_state,
            handle: Some(handle),
        })
    }

    /// Stops the IPC thread cleanly by nudging `ConnectNamedPipe` and joining.
    pub fn stop(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.pause_state.request_shutdown();
        nudge_pipe();

        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

fn run_ipc_loop(
    pause_state: Arc<PauseState>,
    main_thread_id: u32,
    render_tx: Sender<RenderCommand>,
) {
    #[cfg(debug_assertions)]
    println!("[IPC] Listening on {IPC_PIPE_NAME}");

    while !pause_state.is_shutdown() {
        let pipe = unsafe {
            CreateNamedPipeW(
                PIPE_NAME_W,
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                PIPE_BUFFER_SIZE,
                PIPE_BUFFER_SIZE,
                0,
                None,
            )
        };

        if pipe.is_invalid() {
            #[cfg(debug_assertions)]
            eprintln!("[IPC] CreateNamedPipeW failed: {:?}", unsafe {
                GetLastError()
            });
            break;
        }

        let connected = unsafe { ConnectNamedPipe(pipe, None) };
        let client_ok = connected.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;

        if client_ok && !pause_state.is_shutdown() {
            handle_client(pipe, &pause_state, main_thread_id, &render_tx);
        }

        unsafe {
            let _ = FlushFileBuffers(pipe);
            let _ = DisconnectNamedPipe(pipe);
            let _ = CloseHandle(pipe);
        }
    }
}

fn handle_client(
    pipe: HANDLE,
    pause_state: &Arc<PauseState>,
    main_thread_id: u32,
    render_tx: &Sender<RenderCommand>,
) {
    let mut accumulated = Vec::with_capacity(512);
    let mut buf = [0u8; 1024];

    loop {
        let mut bytes_read: u32 = 0;
        let read_res = unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut bytes_read), None) };

        if read_res.is_err() || bytes_read == 0 {
            break;
        }

        accumulated.extend_from_slice(&buf[..bytes_read as usize]);

        while let Some(newline_pos) = accumulated.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = accumulated.drain(..=newline_pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let response = process_line(trimmed, pause_state, main_thread_id, render_tx);
            let should_stop = matches!(response, EngineResponse::Ok)
                && pause_state.is_shutdown();

            if write_response(pipe, &response).is_err() || should_stop {
                return;
            }
        }
    }
}

fn process_line(
    line: &str,
    pause_state: &Arc<PauseState>,
    main_thread_id: u32,
    render_tx: &Sender<RenderCommand>,
) -> EngineResponse {
    let cmd: EngineCommand = match serde_json::from_str(line) {
        Ok(c) => c,
        Err(err) => return EngineResponse::Error(format!("Invalid JSON command: {err}")),
    };

    match cmd {
        EngineCommand::SetWallpaper { path } => {
            if let Err(err) = validate_wallpaper_path(&path) {
                return EngineResponse::Error(err.to_string());
            }
            if render_tx.send(RenderCommand::SetWallpaper(path)).is_err() {
                return EngineResponse::Error("Render thread is no longer running".to_string());
            }
            pause_state.notify_command();
            EngineResponse::Ok
        }
        EngineCommand::SetShader(config) => {
            println!("[IPC] Received SetShader: {:?}", config);
            if render_tx.send(RenderCommand::SetShader(config)).is_err() {
                return EngineResponse::Error("Render thread is no longer running".to_string());
            }
            pause_state.notify_command();
            EngineResponse::Ok
        }
        EngineCommand::Pause => {
            pause_state.set_manual_paused(true);
            EngineResponse::Ok
        }
        EngineCommand::Resume => {
            pause_state.set_manual_paused(false);
            EngineResponse::Ok
        }
        EngineCommand::SetAudio { muted, volume } => {
            if render_tx
                .send(RenderCommand::SetAudio { muted, volume })
                .is_err()
            {
                return EngineResponse::Error("Render thread is no longer running".to_string());
            }
            pause_state.notify_command();
            EngineResponse::Ok
        }
        EngineCommand::SetDisplay(display) => {
            if render_tx.send(RenderCommand::SetDisplay(display)).is_err() {
                return EngineResponse::Error("Render thread is no longer running".to_string());
            }
            pause_state.notify_command();
            EngineResponse::Ok
        }
        EngineCommand::SetMuted(muted) => {
            if render_tx
                .send(RenderCommand::SetAudio {
                    muted,
                    volume: 0.5,
                })
                .is_err()
            {
                return EngineResponse::Error("Render thread is no longer running".to_string());
            }
            pause_state.notify_command();
            EngineResponse::Ok
        }
        EngineCommand::Shutdown => {
            pause_state.request_shutdown();
            unsafe {
                let _ = PostThreadMessageW(main_thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            EngineResponse::Ok
        }
    }
}

fn write_response(pipe: HANDLE, response: &EngineResponse) -> Result<()> {
    let mut payload =
        serde_json::to_vec(response).context("Failed to serialize EngineResponse")?;
    payload.push(b'\n');

    let mut bytes_written: u32 = 0;
    unsafe {
        WriteFile(pipe, Some(&payload), Some(&mut bytes_written), None)
            .context("WriteFile to IPC pipe failed")?;
    }
    Ok(())
}

/// Opens and immediately closes the pipe to unblock a waiting `ConnectNamedPipe` during shutdown.
fn nudge_pipe() {
    if let Ok(handle) = unsafe {
        CreateFileW(
            PIPE_NAME_W,
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    } {
        if !handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

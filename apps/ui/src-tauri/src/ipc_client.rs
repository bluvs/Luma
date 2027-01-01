//! Windows Named Pipe IPC client communicating with `luma-engine` over `shared::IPC_PIPE_NAME`.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use shared::{EngineCommand, EngineResponse, IPC_PIPE_NAME};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    OPEN_EXISTING,
};

fn pipe_name_wide() -> Vec<u16> {
    OsStr::new(IPC_PIPE_NAME)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Checks if the `luma-engine` Named Pipe is currently reachable.
pub fn is_engine_running() -> bool {
    let wide = pipe_name_wide();
    let result = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    };

    if let Ok(handle) = result {
        if !handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return true;
        }
    }

    false
}

/// Sends a single newline-delimited JSON `EngineCommand` and reads the `EngineResponse`.
pub fn send_command(command: &EngineCommand) -> Result<(), String> {
    let wide = pipe_name_wide();
    let handle: HANDLE = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    }
    .map_err(|e| format!("Could not connect to luma-engine IPC pipe: {e}"))?;

    if handle.is_invalid() {
        return Err("Failed to open luma-engine IPC pipe".to_string());
    }

    let result = exchange_json(handle, command);

    unsafe {
        let _ = CloseHandle(handle);
    }

    result
}

fn exchange_json(handle: HANDLE, command: &EngineCommand) -> Result<(), String> {
    let mut payload =
        serde_json::to_vec(command).map_err(|e| format!("Failed to serialize command: {e}"))?;
    payload.push(b'\n');

    let mut written: u32 = 0;
    unsafe { WriteFile(handle, Some(&payload), Some(&mut written), None) }
        .map_err(|e| format!("Failed to write IPC command: {e}"))?;

    let mut response_bytes = Vec::with_capacity(256);
    let mut chunk = [0u8; 512];

    loop {
        let mut read: u32 = 0;
        unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut read), None) }
            .map_err(|e| format!("Failed to read IPC response: {e}"))?;

        if read == 0 {
            break;
        }
        response_bytes.extend_from_slice(&chunk[..read as usize]);
        if response_bytes.contains(&b'\n') {
            break;
        }
    }

    let text = String::from_utf8_lossy(&response_bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Empty response from luma-engine".to_string());
    }

    let response: EngineResponse = serde_json::from_str(trimmed)
        .map_err(|e| format!("Invalid IPC response '{trimmed}': {e}"))?;

    match response {
        EngineResponse::Ok => Ok(()),
        EngineResponse::Error(msg) => Err(msg),
    }
}

/// Launches the current `Luma.exe` binary in headless `--engine` mode with no console window.
pub fn spawn_engine() -> Result<(), String> {
    let exe_path = std::env::current_exe()
        .map_err(|e| format!("Failed to resolve current executable path: {e}"))?;

    Command::new(&exe_path)
        .arg("--engine")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to start '{} --engine': {e}", exe_path.display()))?;

    Ok(())
}

//! True D3D11 hardware-accelerated video decoding via `IMFSourceReader` + `IMFDXGIDeviceManager`.
//!
//! Keeps decoded video frames entirely in GPU memory:
//! - Creates `IMFDXGIDeviceManager` bound to the renderer's multithread-protected `ID3D11Device`.
//! - Passes `MF_SOURCE_READER_D3D_MANAGER` and `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS = 1`.
//! - Avoids `MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING` so Media Foundation never falls back to CPU RGB.
//! - Copies each decoded `IMFDXGIBuffer` NV12 slice GPU->GPU into a single reusable `NV12` texture
//!   backed by permanent `R8_UNORM` (Y) and `R8G8_UNORM` (UV) shader resource views.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use windows::core::{Interface, HSTRING};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaType, IMFSample, IMFSourceReader,
    MFAudioFormat_PCM, MFCreateAttributes, MFCreateDXGIDeviceManager, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFShutdown, MFStartup,
    MFVideoFormat_NV12, MFSTARTUP_NOSOCKET, MF_LOW_LATENCY, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_D3D_MANAGER,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::audio::WasapiOutput;

const VIDEO_EXTENSIONS: [&str; 4] = ["mp4", "webm", "mkv", "mov"];
const IMAGE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_micros(33_333); // 30 FPS fallback

/// Returns `true` if the path extension is a supported static image format.
pub fn is_image_path(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    IMAGE_EXTENSIONS.contains(&ext.as_str())
}

/// Returns `true` if the path extension is a supported video format.
pub fn is_video_path(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    VIDEO_EXTENSIONS.contains(&ext.as_str())
}

/// Validates that a wallpaper path exists on disk and uses an allowed video or image extension.
pub fn validate_wallpaper_path(path: &str) -> Result<()> {
    let p = Path::new(path);
    if !p.exists() {
        bail!("Wallpaper file does not exist: {path}");
    }
    if !p.is_file() {
        bail!("Wallpaper path is not a regular file: {path}");
    }
    if !is_video_path(path) && !is_image_path(path) {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default();
        bail!(
            "Unsupported extension '.{ext}'. Allowed videos: {}; images: {}",
            VIDEO_EXTENSIONS.join(", "),
            IMAGE_EXTENSIONS.join(", ")
        );
    }
    Ok(())
}

/// RAII guard initializing COM (MTA) and Media Foundation, shutting both down cleanly on drop.
pub struct MediaFoundationGuard {
    com_initialized: bool,
}

impl MediaFoundationGuard {
    pub fn init() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com_initialized = if hr == S_OK || hr == S_FALSE {
            true
        } else if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            hr.ok().context("CoInitializeEx(COINIT_MULTITHREADED) failed")?;
            true
        };

        if let Err(err) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) } {
            if com_initialized {
                unsafe { CoUninitialize() };
            }
            return Err(err).context("MFStartup failed");
        }

        Ok(Self { com_initialized })
    }
}

impl Drop for MediaFoundationGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            if self.com_initialized {
                CoUninitialize();
            }
        }
    }
}

struct GpuNv12Target {
    texture: ID3D11Texture2D,
    y_srv: ID3D11ShaderResourceView,
    uv_srv: ID3D11ShaderResourceView,
    alloc_width: u32,
    alloc_height: u32,
    visible_width: u32,
    visible_height: u32,
}

/// Owns a hardware-accelerated `IMFSourceReader`, ONE pre-allocated GPU NV12 texture/SRV pair,
/// and an optional lazy WASAPI audio output stream (only active when `!muted`).
pub struct VideoPlayer {
    dxgi_manager: IMFDXGIDeviceManager,
    reader: Option<IMFSourceReader>,
    nv12_target: Option<GpuNv12Target>,
    wasapi: Option<WasapiOutput>,
    audio_muted: bool,
    audio_volume: f32,
    audio_available: bool,
    frame_interval: Duration,
    next_frame_at: Instant,
    has_frame: bool,
}

impl VideoPlayer {
    /// Creates an `IMFDXGIDeviceManager` bound to the existing multithread-protected D3D11 device.
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let mut reset_token: u32 = 0;
        let mut dxgi_manager: Option<IMFDXGIDeviceManager> = None;
        unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_manager) }
            .context("MFCreateDXGIDeviceManager failed")?;

        let dxgi_manager = dxgi_manager
            .context("MFCreateDXGIDeviceManager returned null manager")?;

        unsafe { dxgi_manager.ResetDevice(device, reset_token) }
            .context("IMFDXGIDeviceManager::ResetDevice failed")?;

        Ok(Self {
            dxgi_manager,
            reader: None,
            nv12_target: None,
            wasapi: None,
            audio_muted: true,
            audio_volume: 0.5,
            audio_available: false,
            frame_interval: DEFAULT_FRAME_INTERVAL,
            next_frame_at: Instant::now(),
            has_frame: false,
        })
    }

    /// Opens a local video file for true D3D11 hardware NV12 decoding.
    pub fn load(&mut self, device: &ID3D11Device, path: &str) -> Result<()> {
        validate_wallpaper_path(path)?;
        self.stop();

        let mut attributes = None;
        unsafe { MFCreateAttributes(&mut attributes, 4) }
            .context("MFCreateAttributes failed")?;
        let attributes =
            attributes.context("MFCreateAttributes returned null attributes")?;

        unsafe {
            attributes
                .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &self.dxgi_manager)
                .context("Failed to set MF_SOURCE_READER_D3D_MANAGER")?;
            attributes
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                .context("Failed to set MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS")?;
            // Enable GPU-accelerated advanced video processing while preserving DXGI NV12 output.
            let _ = attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1);
            // Prevent the decoder from queuing excessive lookahead frames internally.
            let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
        }

        let url = HSTRING::from(path);
        let reader = unsafe { MFCreateSourceReaderFromURL(&url, &attributes) }
            .with_context(|| format!("MFCreateSourceReaderFromURL failed for '{path}'"))?;

        // Decode video stream only (keeps audio threads/WASAPI completely off by default).
        unsafe {
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            reader
                .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
                .context("Failed to select first video stream")?;
        }

        // Request NV12 output so frames stay on GPU (no CPU software RGB conversion).
        let output_type: IMFMediaType =
            unsafe { MFCreateMediaType() }.context("MFCreateMediaType failed")?;
        unsafe {
            output_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .context("Failed to set MF_MT_MAJOR_TYPE")?;
            output_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .context("Failed to set MF_MT_SUBTYPE = NV12")?;
            reader
                .SetCurrentMediaType(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    None,
                    &output_type,
                )
                .context("Failed to configure NV12 hardware output type")?;
        }

        // Read actual decoded frame dimensions and native frame rate for exact pacing.
        let current_type = unsafe {
            reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
        }
        .context("Failed to query current video media type")?;

        let (width, height) = read_packed_u32_pair(&current_type, &MF_MT_FRAME_SIZE)
            .unwrap_or((1920, 1080));
        let frame_interval = read_packed_u32_pair(&current_type, &MF_MT_FRAME_RATE)
            .and_then(|(num, den)| {
                if num > 0 && den > 0 {
                    let secs = den as f64 / num as f64;
                    Some(Duration::from_secs_f64(secs.clamp(1.0 / 120.0, 1.0 / 10.0)))
                } else {
                    None
                }
            })
            .unwrap_or(DEFAULT_FRAME_INTERVAL);

        self.nv12_target = Some(create_gpu_nv12_target(device, width, height)?);
        self.reader = Some(reader);
        self.frame_interval = frame_interval;
        self.next_frame_at = Instant::now();
        self.has_frame = false;
        self.audio_available = false;
        self.configure_audio_stream();

        #[cfg(debug_assertions)]
        println!(
            "[VIDEO] Hardware NV12 ready: '{path}' ({width}x{height}, {:.1} FPS)",
            1.0 / frame_interval.as_secs_f64()
        );

        Ok(())
    }

    /// Stops playback and immediately releases `IMFSourceReader`, WASAPI, and GPU NV12 texture/SRVs.
    pub fn stop(&mut self) {
        self.wasapi = None;
        self.audio_available = false;
        self.reader = None;
        self.nv12_target = None;
        self.has_frame = false;
    }

    pub fn pause(&mut self) {
        // Release WASAPI immediately on pause (0 MB / 0% CPU while paused).
        self.wasapi = None;
    }

    pub fn play(&mut self) {
        // Reset pacing baseline so we don't burst-decode after resuming from pause.
        self.next_frame_at = Instant::now();
        if !self.audio_muted && self.reader.is_some() {
            self.configure_audio_stream();
        }
    }

    pub fn set_audio(&mut self, muted: bool, volume: f32) {
        let was_muted = self.audio_muted;
        self.audio_muted = muted;
        self.audio_volume = volume.clamp(0.0, 1.0);
        if muted {
            self.wasapi = None;
            if let Some(reader) = self.reader.as_ref() {
                unsafe {
                    let _ = reader
                        .SetStreamSelection(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, false);
                }
            }
            self.audio_available = false;
        } else if was_muted && self.reader.is_some() {
            self.configure_audio_stream();
        }
    }

    /// Enables or disables the audio stream and initializes WASAPI only when unmuted.
    fn configure_audio_stream(&mut self) {
        self.wasapi = None;
        self.audio_available = false;

        let Some(reader) = self.reader.as_ref() else {
            return;
        };

        if self.audio_muted {
            unsafe {
                let _ =
                    reader.SetStreamSelection(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, false);
            }
            return;
        }

        let sel = unsafe {
            reader.SetStreamSelection(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, true)
        };
        if sel.is_err() {
            return;
        }

        let Ok(audio_type) = (unsafe { MFCreateMediaType() }) else {
            return;
        };
        let cfg_res = unsafe {
            audio_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .and_then(|()| audio_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM))
                .and_then(|()| audio_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16))
                .and_then(|()| {
                    reader.SetCurrentMediaType(
                        MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                        None,
                        &audio_type,
                    )
                })
        };
        if cfg_res.is_err() {
            unsafe {
                let _ =
                    reader.SetStreamSelection(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, false);
            }
            return;
        }

        let Ok(cur) = (unsafe {
            reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
        }) else {
            return;
        };

        let sample_rate = unsafe { cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(48_000);
        let channels = unsafe { cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(2) as u16;
        let bits = unsafe { cur.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE) }.unwrap_or(16) as u16;

        if let Ok(output) = WasapiOutput::new(sample_rate, channels.max(1), bits.max(8)) {
            self.wasapi = Some(output);
            self.audio_available = true;
        }
    }

    /// Reads and feeds decoded PCM audio samples into WASAPI when unmuted.
    ///
    /// Drains up to 4 samples per video frame so faster-rate audio packets (e.g. ~43–47 AAC/s)
    /// do not pile up inside Media Foundation's internal queue behind a 30 FPS video stream.
    pub fn pump_audio(&self) {
        if self.audio_muted || !self.audio_available {
            return;
        }
        let (Some(reader), Some(wasapi)) = (self.reader.as_ref(), self.wasapi.as_ref()) else {
            return;
        };

        for _ in 0..4 {
            let mut flags: u32 = 0;
            let mut ts: i64 = 0;
            let mut sample: Option<IMFSample> = None;
            if unsafe {
                reader.ReadSample(
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )
            }
            .is_err()
            {
                break;
            }

            let Some(sample) = sample else {
                break;
            };
            if let Ok(buf) = unsafe { sample.ConvertToContiguousBuffer() } {
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut len: u32 = 0;
                if unsafe { buf.Lock(&mut ptr, None, Some(&mut len)) }.is_ok()
                    && !ptr.is_null()
                    && len > 0
                {
                    let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
                    wasapi.write_pcm16(slice, self.audio_volume);
                    unsafe {
                        let _ = buf.Unlock();
                    }
                }
            }
        }
    }

    /// Advances the native frame pacing clock (used to avoid tight error spin loops).
    pub fn advance_frame_clock(&mut self) {
        let now = Instant::now();
        let next = self.next_frame_at + self.frame_interval;
        self.next_frame_at = if next < now {
            now + self.frame_interval
        } else {
            next
        };
    }

    /// Returns `Some(duration)` if the render thread should wait before decoding the next frame.
    pub fn time_until_next_frame(&self) -> Option<Duration> {
        let now = Instant::now();
        if self.next_frame_at > now {
            Some(self.next_frame_at - now)
        } else {
            None
        }
    }

    /// Decodes the next hardware video sample and copies its visible region in-place into the
    /// single pre-allocated GPU `NV12` texture (zero per-frame texture/SRV/heap allocations).
    ///
    /// Returns `Ok(true)` if a new frame was copied, or `Ok(false)` if unchanged.
    pub fn decode_next_frame(
        &mut self,
        _device: &ID3D11Device,
        context: &ID3D11DeviceContext,
    ) -> Result<bool> {
        let Some(reader) = self.reader.as_ref() else {
            return Ok(false);
        };

        let mut flags: u32 = 0;
        let mut timestamp: i64 = 0;
        let mut sample: Option<IMFSample> = None;

        unsafe {
            reader
                .ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .context("IMFSourceReader::ReadSample failed")?;
        }

        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            // Flush queued decoder samples before looping back to timestamp 0 so memory stays flat.
            let zero = PROPVARIANT::from(0i64);
            unsafe {
                let _ = reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32);
                let _ = reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &zero);
            }
            self.next_frame_at = Instant::now();
            return Ok(false);
        }

        let Some(sample) = sample else {
            self.next_frame_at = Instant::now() + self.frame_interval;
            return Ok(false);
        };

        let buffer = unsafe { sample.GetBufferByIndex(0) }
            .context("IMFSample::GetBufferByIndex(0) failed")?;
        let dxgi_buffer: IMFDXGIBuffer = buffer
            .cast()
            .context("Sample buffer is not GPU IMFDXGIBuffer (software decoder fallback?)")?;

        let subresource_index = unsafe { dxgi_buffer.GetSubresourceIndex() }
            .context("IMFDXGIBuffer::GetSubresourceIndex failed")?;

        let mut src_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        unsafe {
            dxgi_buffer
                .GetResource(&ID3D11Texture2D::IID, &mut src_ptr)
                .context("IMFDXGIBuffer::GetResource(ID3D11Texture2D) failed")?;
        }
        if src_ptr.is_null() {
            return Ok(false);
        }
        let src_texture = unsafe { ID3D11Texture2D::from_raw(src_ptr) };

        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src_texture.GetDesc(&mut src_desc) };

        if let Some(target) = self.nv12_target.as_ref() {
            // Copy ONLY the visible frame region in-place into the pre-allocated NV12 texture.
            // Zero per-frame texture, SRV, or heap allocations.
            let copy_w = src_desc.Width.min(target.alloc_width);
            let copy_h = src_desc.Height.min(target.alloc_height);
            let src_box = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: copy_w,
                bottom: copy_h,
                back: 1,
            };

            unsafe {
                context.CopySubresourceRegion(
                    &target.texture,
                    0,
                    0,
                    0,
                    0,
                    &src_texture,
                    subresource_index,
                    Some(&src_box),
                );
            }
            self.has_frame = true;
        }

        // Explicitly drop all COM handles for this frame immediately.
        drop(src_texture);
        drop(dxgi_buffer);
        drop(buffer);
        drop(sample);

        // Advance native frame pacing clock (prevent drift / runaway catch-up).
        self.advance_frame_clock();

        Ok(true)
    }

    /// Returns the permanent NV12 Y & UV shader resource views and visible source dimensions.
    pub fn nv12_srvs(
        &self,
    ) -> Option<(&ID3D11ShaderResourceView, &ID3D11ShaderResourceView, u32, u32)> {
        if !self.has_frame {
            return None;
        }
        self.nv12_target
            .as_ref()
            .map(|t| (&t.y_srv, &t.uv_srv, t.visible_width, t.visible_height))
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_packed_u32_pair(
    media_type: &IMFMediaType,
    key: &windows::core::GUID,
) -> Option<(u32, u32)> {
    let packed = unsafe { media_type.GetUINT64(key) }.ok()?;
    let hi = (packed >> 32) as u32;
    let lo = (packed & 0xFFFF_FFFF) as u32;
    Some((hi, lo))
}

fn create_gpu_nv12_target(
    device: &ID3D11Device,
    visible_width: u32,
    visible_height: u32,
) -> Result<GpuNv12Target> {
    // Allocate macroblock-aligned even dimensions once (e.g., 1920x1080 -> 1920x1088)
    // so hardware decoders never trigger mid-playback reallocations.
    let alloc_width = (visible_width.max(2) + 15) & !15;
    let alloc_height = (visible_height.max(2) + 15) & !15;

    let tex_desc = D3D11_TEXTURE2D_DESC {
        Width: alloc_width,
        Height: alloc_height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };

    let mut texture: Option<ID3D11Texture2D> = None;
    unsafe {
        device
            .CreateTexture2D(&tex_desc, None, Some(&mut texture))
            .context("CreateTexture2D (NV12) failed")?;
    }
    let texture = texture.context("CreateTexture2D (NV12) returned null")?;

    let y_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8_UNORM,
        ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
            },
        },
    };

    let uv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8_UNORM,
        ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
            },
        },
    };

    let mut y_srv = None;
    let mut uv_srv = None;
    unsafe {
        device
            .CreateShaderResourceView(&texture, Some(&y_desc), Some(&mut y_srv))
            .context("CreateShaderResourceView (NV12 Y plane) failed")?;
        device
            .CreateShaderResourceView(&texture, Some(&uv_desc), Some(&mut uv_srv))
            .context("CreateShaderResourceView (NV12 UV plane) failed")?;
    }

    Ok(GpuNv12Target {
        texture,
        y_srv: y_srv.context("Null NV12 Y SRV")?,
        uv_srv: uv_srv.context("Null NV12 UV SRV")?,
        alloc_width,
        alloc_height,
        visible_width: visible_width.max(2),
        visible_height: visible_height.max(2),
    })
}

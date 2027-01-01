//! Lightweight lazy Windows WASAPI shared-mode PCM audio output.
//!
//! Only initialized when `video_muted == false` and a video is actively playing.
//! Dropped immediately on mute, pause, or wallpaper switch (0 MB RAM / 0% CPU when unused).

use anyhow::{Context, Result};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX, WAVE_FORMAT_PCM,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

/// Owns a WASAPI shared-mode render stream scaled by software volume.
pub struct WasapiOutput {
    render_client: IAudioRenderClient,
    audio_client: IAudioClient,
    buffer_frame_count: u32,
    channels: u16,
    bits_per_sample: u16,
}

impl WasapiOutput {
    /// Initializes a shared-mode WASAPI stream matching the decoded PCM format.
    pub fn new(sample_rate: u32, channels: u16, bits_per_sample: u16) -> Result<Self> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .context("Failed to create IMMDeviceEnumerator")?;

        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .context("Failed to locate default audio output endpoint")?;

        let audio_client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .context("Failed to activate IAudioClient")?;

        let block_align = channels * (bits_per_sample / 8);
        let avg_bytes_per_sec = sample_rate * block_align as u32;

        let wave_fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: bits_per_sample,
            cbSize: 0,
        };

        // 200ms shared-mode ring buffer with automatic OS sample-rate conversion.
        let buffer_duration_100ns = 2_000_000_i64;
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

        unsafe {
            audio_client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    buffer_duration_100ns,
                    0,
                    &wave_fmt,
                    None,
                )
                .context("IAudioClient::Initialize failed")?;
        }

        let buffer_frame_count = unsafe { audio_client.GetBufferSize() }
            .context("IAudioClient::GetBufferSize failed")?;

        let render_client: IAudioRenderClient = unsafe { audio_client.GetService() }
            .context("Failed to acquire IAudioRenderClient")?;

        unsafe {
            audio_client
                .Start()
                .context("IAudioClient::Start failed")?;
        }

        Ok(Self {
            render_client,
            audio_client,
            buffer_frame_count,
            channels,
            bits_per_sample,
        })
    }

    /// Writes decoded 16-bit signed PCM bytes into the WASAPI buffer, scaled by `volume` (`0.0..=1.0`).
    pub fn write_pcm16(&self, pcm_bytes: &[u8], volume: f32) {
        let bytes_per_sample = (self.bits_per_sample / 8) as usize;
        let frame_bytes = self.channels as usize * bytes_per_sample;
        if frame_bytes == 0 || pcm_bytes.is_empty() {
            return;
        }

        let padding = unsafe { self.audio_client.GetCurrentPadding() }.unwrap_or(0);
        let available_frames = self.buffer_frame_count.saturating_sub(padding) as usize;
        let incoming_frames = pcm_bytes.len() / frame_bytes;
        let frames_to_write = incoming_frames.min(available_frames);
        if frames_to_write == 0 {
            return;
        }

        let Ok(dst_ptr) = (unsafe { self.render_client.GetBuffer(frames_to_write as u32) }) else {
            return;
        };
        if dst_ptr.is_null() {
            return;
        }

        let vol = volume.clamp(0.0, 1.0);
        let total_samples = frames_to_write * self.channels as usize;

        if self.bits_per_sample == 16 {
            let src_i16 = unsafe {
                std::slice::from_raw_parts(pcm_bytes.as_ptr() as *const i16, total_samples)
            };
            let dst_i16 =
                unsafe { std::slice::from_raw_parts_mut(dst_ptr as *mut i16, total_samples) };
            if (vol - 1.0).abs() < 0.001 {
                dst_i16.copy_from_slice(src_i16);
            } else {
                for (d, s) in dst_i16.iter_mut().zip(src_i16.iter()) {
                    *d = (*s as f32 * vol).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                }
            }
        } else {
            let copy_len = frames_to_write * frame_bytes;
            unsafe {
                std::ptr::copy_nonoverlapping(pcm_bytes.as_ptr(), dst_ptr, copy_len);
            }
        }

        unsafe {
            let _ = self.render_client.ReleaseBuffer(frames_to_write as u32, 0);
        }
    }
}

impl Drop for WasapiOutput {
    fn drop(&mut self) {
        unsafe {
            let _ = self.audio_client.Stop();
            let _ = self.audio_client.Reset();
        }
    }
}

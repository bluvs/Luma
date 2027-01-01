//! One-shot background video thumbnail extractor using Media Foundation (`IMFSourceReader`).
//!
//! Decodes a single frame at ~0.5s on a background thread, downscales to 320px width,
//! caches it as `%APPDATA%\Luma\thumbs\<hash>.png`, and shuts down Media Foundation immediately.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use image::{DynamicImage, RgbaImage};
use luma_shared::app_data_dir;
use windows::core::{GUID, HSTRING};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFMediaType, IMFSample, IMFSourceReader, MFCreateAttributes,
    MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video, MFShutdown, MFStartup,
    MFVideoFormat_RGB32, MFSTARTUP_NOSOCKET, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

pub fn thumbs_dir() -> PathBuf {
    app_data_dir().join("thumbs")
}

/// Stable FNV-1a 64-bit hash of a video path used as the cached thumbnail filename.
pub fn cache_path_for(video_path: &str) -> PathBuf {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in video_path.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    thumbs_dir().join(format!("{hash:016x}.png"))
}

pub struct ThumbnailWorker {
    req_tx: Sender<String>,
    done_rx: Receiver<(String, Option<PathBuf>)>,
    in_flight: HashSet<String>,
}

impl ThumbnailWorker {
    pub fn spawn() -> Self {
        let (req_tx, req_rx) = mpsc::channel::<String>();
        let (done_tx, done_rx) = mpsc::channel::<(String, Option<PathBuf>)>();

        thread::Builder::new()
            .name("luma-thumb".to_string())
            .spawn(move || {
                while let Ok(video_path) = req_rx.recv() {
                    let cached = cache_path_for(&video_path);
                    let result = if cached.is_file() {
                        Some(cached)
                    } else {
                        extract_video_thumbnail(&video_path, &cached).ok().map(|()| cached)
                    };
                    if done_tx.send((video_path, result)).is_err() {
                        break;
                    }
                }
            })
            .ok();

        Self {
            req_tx,
            done_rx,
            in_flight: HashSet::new(),
        }
    }

    pub fn request(&mut self, video_path: &str) {
        if self.in_flight.contains(video_path) {
            return;
        }
        let cached = cache_path_for(video_path);
        if cached.is_file() {
            return;
        }
        self.in_flight.insert(video_path.to_string());
        let _ = self.req_tx.send(video_path.to_string());
    }

    pub fn poll_completed(&mut self) -> Vec<(String, Option<PathBuf>)> {
        let mut out = Vec::new();
        while let Ok(item) = self.done_rx.try_recv() {
            self.in_flight.remove(&item.0);
            out.push(item);
        }
        out
    }
}

fn extract_video_thumbnail(video_path: &str, out_path: &PathBuf) -> Result<(), ()> {
    let dir = thumbs_dir();
    fs::create_dir_all(&dir).map_err(|_| ())?;

    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let com_init = if hr == S_OK || hr == S_FALSE {
        true
    } else if hr == RPC_E_CHANGED_MODE {
        false
    } else {
        return Err(());
    };

    let res = (|| -> Result<(), ()> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(|_| ())?;

        let inner_res = decode_single_frame(video_path, out_path);
        unsafe {
            let _ = MFShutdown();
        }
        inner_res
    })();

    if com_init {
        unsafe { CoUninitialize() };
    }
    res
}

fn decode_single_frame(video_path: &str, out_path: &PathBuf) -> Result<(), ()> {
    let mut attrs = None;
    unsafe { MFCreateAttributes(&mut attrs, 1) }.map_err(|_| ())?;
    let attrs = attrs.ok_or(())?;
    unsafe {
        let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
    }

    let url = HSTRING::from(video_path);
    let reader: IMFSourceReader =
        unsafe { MFCreateSourceReaderFromURL(&url, &attrs) }.map_err(|_| ())?;

    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        reader
            .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
            .map_err(|_| ())?;
    }

    let media_type: IMFMediaType = unsafe { MFCreateMediaType() }.map_err(|_| ())?;
    unsafe {
        media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|_| ())?;
        media_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|_| ())?;
        reader
            .SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                None,
                &media_type,
            )
            .map_err(|_| ())?;
    }

    let cur_type = unsafe {
        reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
    }
    .map_err(|_| ())?;

    let packed = unsafe { cur_type.GetUINT64(&MF_MT_FRAME_SIZE) }.map_err(|_| ())?;
    let width = (packed >> 32) as u32;
    let height = (packed & 0xFFFF_FFFF) as u32;
    if width == 0 || height == 0 {
        return Err(());
    }

    // Seek to ~0.5s for a more representative thumbnail frame (best-effort).
    let half_sec = PROPVARIANT::from(5_000_000_i64);
    unsafe {
        let _ = reader.SetCurrentPosition(&GUID::zeroed(), &half_sec);
    }

    // Read a few frames to skip initial black frames if present.
    let mut best_rgba: Option<Vec<u8>> = None;
    for _ in 0..5 {
        let mut flags: u32 = 0;
        let mut ts: i64 = 0;
        let mut sample: Option<IMFSample> = None;
        if unsafe {
            reader.ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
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
        let Some(sample) = sample else { continue };
        let Ok(buf): Result<IMFMediaBuffer, _> = (unsafe { sample.ConvertToContiguousBuffer() })
        else {
            continue;
        };

        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len: u32 = 0;
        if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_err() || ptr.is_null() {
            continue;
        }

        let expected = (width * height * 4) as usize;
        let actual = (cur_len as usize).min(expected);
        let mut rgba = vec![0u8; expected];
        let mut luma_sum: u64 = 0;
        let src = unsafe { std::slice::from_raw_parts(ptr, actual) };
        let pixel_count = actual / 4;
        for i in 0..pixel_count {
            let b = src[i * 4];
            let g = src[i * 4 + 1];
            let r = src[i * 4 + 2];
            rgba[i * 4] = r;
            rgba[i * 4 + 1] = g;
            rgba[i * 4 + 2] = b;
            rgba[i * 4 + 3] = 255;
            if i % 64 == 0 {
                luma_sum += r as u64 + g as u64 + b as u64;
            }
        }
        unsafe {
            let _ = buf.Unlock();
        }

        let avg = if pixel_count >= 64 {
            luma_sum / ((pixel_count / 64) as u64 * 3)
        } else {
            255
        };
        best_rgba = Some(rgba);
        if avg > 14 {
            break;
        }
    }

    let rgba = best_rgba.ok_or(())?;
    let img = RgbaImage::from_raw(width, height, rgba).ok_or(())?;
    let thumb = DynamicImage::ImageRgba8(img).thumbnail(320, 180);
    thumb.save(out_path).map_err(|_| ())
}

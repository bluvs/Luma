//! Lightweight GitHub-backed Discover catalog fetcher & downloader using `ureq`.
//!
//! Runs strictly on a background `std::thread` communicating via `std::sync::mpsc`
//! (zero Tokio / reqwest runtime bloat).

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use eframe::egui;
use image::imageops::FilterType;
use luma_shared::{app_data_dir, downloads_dir};
use serde::Deserialize;

/// Raw GitHub manifest URL for the official Luma wallpaper catalog.
pub const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/bluvs/luma-wallpapers/main/manifest.json";

const ALLOWED_MEDIA_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "mp4", "webm"];
const PREVIEW_WORKERS: usize = 4;

#[derive(Debug, Clone)]
pub struct DiscoverEntry {
    pub id: String,
    pub title: String,
    pub filename: String,
    pub download_url: String,
    pub thumb_url: Option<String>,
    pub is_video: bool,
}

pub enum DiscoverEvent {
    CatalogLoaded(Result<Vec<DiscoverEntry>, String>),
    PreviewLoaded { id: String, rgba: Vec<u8>, width: u32, height: u32 },
    DownloadFinished { id: String, title: String, result: Result<PathBuf, String> },
}

enum DiscoverReq {
    FetchCatalog,
    FetchPreview { id: String, url: String },
    Download { entry: DiscoverEntry },
}

#[derive(Deserialize)]
struct ManifestItem {
    id: String,
    title: String,
    kind: String,
    url: String,
    #[serde(default)]
    thumb: Option<String>,
}

fn is_https_url(url: &str) -> bool {
    url.trim().starts_with("https://")
}

/// Strictly sanitizes a remote filename to `[a-zA-Z0-9._-]` and strips all path separators
/// to prevent path traversal when saving to `%APPDATA%\Luma\downloads\`.
pub fn sanitize_filename(raw: &str) -> Option<String> {
    let base = Path::new(raw).file_name()?.to_str()?;
    let clean: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_' || *c == '-')
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        return None;
    }
    Some(clean)
}

pub fn local_download_path(filename: &str) -> Option<PathBuf> {
    let safe = sanitize_filename(filename)?;
    Some(downloads_dir().join(safe))
}

fn thumb_cache_path(id: &str) -> Option<PathBuf> {
    let safe_id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if safe_id.is_empty() {
        return None;
    }
    Some(app_data_dir().join("thumbs").join(format!("{safe_id}.jpg")))
}

fn notify_ctx(slot: &Arc<Mutex<Option<egui::Context>>>) {
    if let Ok(guard) = slot.lock() {
        if let Some(ctx) = guard.as_ref() {
            ctx.request_repaint();
        }
    }
}

pub struct DiscoverWorker {
    tx: Sender<DiscoverReq>,
    preview_tx: Sender<(String, String)>,
    rx: Receiver<DiscoverEvent>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
}

impl DiscoverWorker {
    pub fn spawn() -> Self {
        let (req_tx, req_rx) = mpsc::channel::<DiscoverReq>();
        let (preview_tx, preview_rx) = mpsc::channel::<(String, String)>();
        let (ev_tx, ev_rx) = mpsc::channel::<DiscoverEvent>();
        let ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));

        // Single shared HTTP agent (keep-alive + connection pooling) cloned across worker threads.
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(8))
            .timeout_read(Duration::from_secs(20))
            .user_agent("Luma-Wallpaper-Engine")
            .build();

        // Main worker thread: catalog manifest fetches & full wallpaper downloads.
        let main_agent = agent.clone();
        let main_ev_tx = ev_tx.clone();
        let main_ctx_slot = Arc::clone(&ctx_slot);
        thread::Builder::new()
            .name("luma-discover".to_string())
            .spawn(move || {
                while let Ok(req) = req_rx.recv() {
                    match req {
                        DiscoverReq::FetchCatalog => {
                            let res = fetch_manifest_catalog(&main_agent, MANIFEST_URL);
                            if main_ev_tx.send(DiscoverEvent::CatalogLoaded(res)).is_err() {
                                break;
                            }
                            notify_ctx(&main_ctx_slot);
                        }
                        DiscoverReq::FetchPreview { id, url } => {
                            if let Ok((rgba, width, height)) =
                                load_or_fetch_preview(&main_agent, &id, &url)
                            {
                                let _ = main_ev_tx.send(DiscoverEvent::PreviewLoaded {
                                    id,
                                    rgba,
                                    width,
                                    height,
                                });
                                notify_ctx(&main_ctx_slot);
                            }
                        }
                        DiscoverReq::Download { entry } => {
                            let result = download_entry(&main_agent, &entry);
                            if main_ev_tx
                                .send(DiscoverEvent::DownloadFinished {
                                    id: entry.id,
                                    title: entry.title,
                                    result,
                                })
                                .is_err()
                            {
                                break;
                            }
                            notify_ctx(&main_ctx_slot);
                        }
                    }
                }
            })
            .ok();

        // Parallel thumbnail worker pool (up to 4 threads), never blocked by downloads.
        let shared_preview_rx = Arc::new(Mutex::new(preview_rx));
        for worker_idx in 0..PREVIEW_WORKERS {
            let worker_rx = Arc::clone(&shared_preview_rx);
            let worker_ev_tx = ev_tx.clone();
            let worker_ctx_slot = Arc::clone(&ctx_slot);
            let worker_agent = agent.clone();
            thread::Builder::new()
                .name(format!("luma-disc-thumb-{worker_idx}"))
                .spawn(move || loop {
                    let job = {
                        let Ok(rx) = worker_rx.lock() else {
                            break;
                        };
                        rx.recv().ok()
                    };
                    let Some((id, url)) = job else {
                        break;
                    };
                    if let Ok((rgba, width, height)) =
                        load_or_fetch_preview(&worker_agent, &id, &url)
                    {
                        if worker_ev_tx
                            .send(DiscoverEvent::PreviewLoaded {
                                id,
                                rgba,
                                width,
                                height,
                            })
                            .is_err()
                        {
                            break;
                        }
                        notify_ctx(&worker_ctx_slot);
                    }
                })
                .ok();
        }

        Self {
            tx: req_tx,
            preview_tx,
            rx: ev_rx,
            ctx_slot,
        }
    }

    pub fn set_context(&self, ctx: egui::Context) {
        if let Ok(mut guard) = self.ctx_slot.lock() {
            if guard.is_none() {
                *guard = Some(ctx);
            }
        }
    }

    pub fn fetch_catalog(&self) {
        let _ = self.tx.send(DiscoverReq::FetchCatalog);
    }

    pub fn fetch_preview(&self, id: String, url: String) {
        if self.preview_tx.send((id.clone(), url.clone())).is_err() {
            let _ = self.tx.send(DiscoverReq::FetchPreview { id, url });
        }
    }

    pub fn download(&self, entry: DiscoverEntry) {
        let _ = self.tx.send(DiscoverReq::Download { entry });
    }

    pub fn poll(&self) -> Vec<DiscoverEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

fn fetch_manifest_catalog(
    agent: &ureq::Agent,
    manifest_url: &str,
) -> Result<Vec<DiscoverEntry>, String> {
    if !is_https_url(manifest_url) {
        return Err("Catalog URL must use HTTPS".to_string());
    }

    let resp = agent
        .get(manifest_url)
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => {
                "Catalog manifest is not available yet (404).".to_string()
            }
            other => format!("Unable to reach catalog: {other}"),
        })?;

    let items: Vec<ManifestItem> = resp
        .into_json()
        .map_err(|e| format!("Invalid manifest JSON: {e}"))?;

    let mut entries = Vec::new();
    for item in items {
        let url = item.url.trim().to_string();
        if !is_https_url(&url) {
            continue;
        }

        let is_video = match item.kind.to_ascii_lowercase().as_str() {
            "video" => true,
            "image" => false,
            _ => continue,
        };

        // Derive and strictly sanitize local filename from the URL path (fallback to `<id>.<ext>`).
        let url_no_query = url.split('?').next().unwrap_or(&url);
        let candidate_name = Path::new(url_no_query)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| if is_video { "wallpaper.mp4" } else { "wallpaper.png" });
        let Some(safe_name) = sanitize_filename(candidate_name) else {
            continue;
        };

        let ext = Path::new(&safe_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !ALLOWED_MEDIA_EXTS.contains(&ext.as_str()) {
            continue;
        }

        let safe_id: String = item
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if safe_id.is_empty() {
            continue;
        }

        let thumb_url = item
            .thumb
            .map(|t| t.trim().to_string())
            .filter(|t| is_https_url(t))
            .or_else(|| if !is_video { Some(url.clone()) } else { None });

        entries.push(DiscoverEntry {
            id: safe_id,
            title: item.title,
            filename: safe_name,
            download_url: url,
            thumb_url,
            is_video,
        });
    }

    Ok(entries)
}

/// Loads a cached `320px` JPEG thumbnail from `%APPDATA%\Luma\thumbs\<id>.jpg` if present;
/// otherwise fetches over the shared HTTP agent, downscales with `FilterType::Triangle`,
/// and persists it to disk.
fn load_or_fetch_preview(
    agent: &ureq::Agent,
    id: &str,
    url: &str,
) -> Result<(Vec<u8>, u32, u32), String> {
    let cache_path = thumb_cache_path(id);

    if let Some(ref path) = cache_path {
        if path.is_file() {
            if let Ok(img) = image::open(path) {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                if w > 0 && h > 0 {
                    return Ok((rgba.into_raw(), w, h));
                }
            }
        }
    }

    if !is_https_url(url) {
        return Err("Preview URL must use HTTPS".to_string());
    }

    let resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("Preview fetch failed: {e}"))?;

    let mut bytes = Vec::with_capacity(64 * 1024);
    resp.into_reader()
        .take(12 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Preview read failed: {e}"))?;

    let img = image::load_from_memory(&bytes).map_err(|e| format!("Preview decode failed: {e}"))?;
    let resized = img.resize(320, 180, FilterType::Triangle);

    if let Some(ref path) = cache_path {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let temp = path.with_extension("jpg.part");
        if resized
            .to_rgb8()
            .save_with_format(&temp, image::ImageFormat::Jpeg)
            .is_ok()
        {
            if path.exists() {
                let _ = fs::remove_file(path);
            }
            let _ = fs::rename(&temp, path);
        }
    }

    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((rgba.into_raw(), w, h))
}

fn download_entry(agent: &ureq::Agent, entry: &DiscoverEntry) -> Result<PathBuf, String> {
    if !is_https_url(&entry.download_url) {
        return Err("Only HTTPS wallpaper downloads are allowed".to_string());
    }
    let dest = local_download_path(&entry.filename)
        .ok_or_else(|| "Invalid download filename".to_string())?;
    if dest.is_file() {
        return Ok(dest);
    }

    let dir = downloads_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create downloads directory: {e}"))?;

    let temp = dir.join(format!("{}.part", entry.filename));
    let resp = agent
        .get(&entry.download_url)
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;

    let mut reader = resp.into_reader();
    let mut file = File::create(&temp).map_err(|e| format!("Failed to create temp file: {e}"))?;
    std::io::copy(&mut reader, &mut file)
        .map_err(|e| format!("Failed to write download: {e}"))?;
    file.flush()
        .map_err(|e| format!("Failed to flush download: {e}"))?;
    drop(file);

    if dest.exists() {
        let _ = fs::remove_file(&dest);
    }
    fs::rename(&temp, &dest).map_err(|e| format!("Failed to finalize download: {e}"))?;
    Ok(dest)
}

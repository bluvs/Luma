//! Remote `catalog.json` fetcher (with local mock fallback) and SHA-256 verified video downloader.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use shared::{wallpapers_dir, CatalogItem};

const MOCK_CATALOG_JSON: &str = include_str!("../../catalog.mock.json");

/// Fetches a remote `catalog.json` if configured and reachable, otherwise falls back
/// to the bundled local mock catalog so the Discover tab works offline immediately.
pub async fn fetch_catalog(url: Option<String>) -> Result<Vec<CatalogItem>, String> {
    if let Some(target_url) = url.filter(|u| !u.trim().is_empty()) {
        if let Ok(resp) = reqwest::get(&target_url).await {
            if resp.status().is_success() {
                if let Ok(items) = resp.json::<Vec<CatalogItem>>().await {
                    return Ok(items);
                }
            }
        }
    }

    serde_json::from_str::<Vec<CatalogItem>>(MOCK_CATALOG_JSON)
        .map_err(|e| format!("Failed to parse bundled mock catalog: {e}"))
}

/// Downloads a catalog video to `%APPDATA%\Luma\wallpapers\<id>.mp4`, verifies its
/// SHA-256 digest before atomically moving it into place, and returns the saved path.
pub async fn download_and_verify(item: &CatalogItem) -> Result<String, String> {
    if item.video_url.trim().is_empty() {
        return Err("Catalog item has no downloadable video URL".to_string());
    }
    if item.sha256.trim().is_empty() {
        return Err("Catalog item is missing a SHA-256 checksum".to_string());
    }

    // Sanitize id for safe filename usage.
    let safe_id: String = item
        .id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe_id.is_empty() {
        return Err("Catalog item id is invalid".to_string());
    }

    let dir = wallpapers_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create wallpapers directory: {e}"))?;

    let final_path: PathBuf = dir.join(format!("{safe_id}.mp4"));
    let temp_path: PathBuf = dir.join(format!("{safe_id}.download.tmp"));

    let mut response = reqwest::get(&item.video_url)
        .await
        .map_err(|e| format!("Download failed: {e}"))?;

    if !response.status().is_success() {
        return Err(format!("Download returned HTTP {}", response.status()));
    }

    let mut file = File::create(&temp_path)
        .map_err(|e| format!("Failed to create temp download file: {e}"))?;
    let mut hasher = Sha256::new();

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("Error reading download stream: {e}"))?
    {
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| format!("Failed to write download chunk: {e}"))?;
    }

    file.flush()
        .map_err(|e| format!("Failed to flush downloaded file: {e}"))?;
    drop(file);

    let digest = hasher.finalize();
    let actual_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let expected_hex = item.sha256.trim().to_ascii_lowercase();

    if actual_hex != expected_hex {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "SHA-256 mismatch for '{}' (expected {expected_hex}, got {actual_hex})",
            item.id
        ));
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&temp_path, &final_path)
        .map_err(|e| format!("Failed to finalize downloaded video: {e}"))?;

    Ok(final_path.to_string_lossy().to_string())
}

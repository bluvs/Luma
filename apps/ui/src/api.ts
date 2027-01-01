import { invoke } from "@tauri-apps/api/core";
import type { CatalogItem, EngineConfig, LibraryItem, ShaderConfig } from "./types";

export const api = {
  getConfig: () => invoke<EngineConfig>("get_config"),
  getLibrary: () => invoke<LibraryItem[]>("get_library"),
  addLocalWallpaper: (path: string) =>
    invoke<LibraryItem[]>("add_local_wallpaper", { path }),
  removeLibraryItem: (id: string) =>
    invoke<LibraryItem[]>("remove_library_item", { id }),
  setWallpaper: (path: string) => invoke<void>("set_wallpaper", { path }),
  setShader: (config: ShaderConfig) => invoke<void>("set_shader", { config }),
  togglePause: (paused: boolean) => invoke<void>("toggle_pause", { paused }),
  setMuted: (muted: boolean) => invoke<void>("set_muted", { muted }),
  setStartWithWindows: (enabled: boolean) =>
    invoke<void>("set_start_with_windows", { enabled }),
  setCatalogUrl: (url: string | null) =>
    invoke<void>("set_catalog_url", { url }),
  getEngineStatus: () => invoke<boolean>("get_engine_status"),
  startEngine: () => invoke<void>("start_engine"),
  fetchCatalog: (url?: string | null) =>
    invoke<CatalogItem[]>("fetch_catalog", { url: url ?? null }),
  downloadAndApplyCatalogItem: (item: CatalogItem) =>
    invoke<LibraryItem>("download_and_apply_catalog_item", { item }),
};

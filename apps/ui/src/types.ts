export type ShaderKind = "fluted_light" | "frosted_glass";

export interface ShaderConfig {
  kind: ShaderKind;
  color1: [number, number, number];
  color2: [number, number, number];
  speed: number;
  density: number;
}

export type WallpaperConfig =
  | { type: "pulse" }
  | { type: "video"; path: string }
  | { type: "image"; path: string }
  | ({ type: "shader" } & ShaderConfig);

export interface EngineConfig {
  monitor_id: string | null;
  auto_pause: boolean;
  volume: number;
  muted: boolean;
  start_with_windows: boolean;
  catalog_url: string | null;
  wallpaper: WallpaperConfig;
}

export interface LibraryItem {
  id: string;
  title: string;
  path: string;
  source: "local" | "catalog" | string;
  author?: string | null;
  resolution?: string | null;
  thumbnail_url?: string | null;
}

export interface CatalogItem {
  id: string;
  title: string;
  author: string;
  thumbnail_url: string;
  video_url: string;
  sha256: string;
  resolution: string;
}

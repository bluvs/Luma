import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Check,
  Compass,
  Download,
  Film,
  FolderOpen,
  Image as ImageIcon,
  Minus,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Search,
  Settings,
  SlidersHorizontal,
  Square,
  Trash2,
  Upload,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { api } from "./api";
import { ColorPicker } from "./ColorPicker";
import type { CatalogItem, EngineConfig, LibraryItem, ShaderConfig, ShaderKind } from "./types";

type Tab = "library" | "discover" | "settings";

const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp"]);
const SUPPORTED_EXTS = new Set(["mp4", "webm", "mkv", "mov", "png", "jpg", "jpeg", "webp"]);

function getExt(path: string): string {
  const idx = path.lastIndexOf(".");
  return idx >= 0 ? path.slice(idx + 1).toLowerCase() : "";
}

function isImagePath(path: string): boolean {
  return IMAGE_EXTS.has(getExt(path));
}

function rgbCss([r, g, b]: [number, number, number], alpha = 1): string {
  return `rgba(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)}, ${alpha})`;
}

interface ShaderPreset {
  name: string;
  color1: [number, number, number];
  color2: [number, number, number];
}

const SHADER_PRESETS: ShaderPreset[] = [
  { name: "Silver", color1: [0.85, 0.87, 0.92], color2: [0.34, 0.36, 0.42] },
  { name: "Graphite", color1: [0.42, 0.50, 0.66], color2: [0.22, 0.25, 0.34] },
  { name: "Warm Stone", color1: [0.76, 0.66, 0.56], color2: [0.32, 0.26, 0.22] },
  { name: "Indigo", color1: [0.38, 0.46, 0.86], color2: [0.18, 0.22, 0.46] },
  { name: "Fog Sage", color1: [0.42, 0.64, 0.54], color2: [0.18, 0.28, 0.24] },
];

const DEFAULT_SHADER_CONFIGS: Record<ShaderKind, ShaderConfig> = {
  fluted_light: {
    kind: "fluted_light",
    color1: [0.85, 0.87, 0.92],
    color2: [0.34, 0.36, 0.42],
    speed: 1.0,
    density: 110,
  },
  frosted_glass: {
    kind: "frosted_glass",
    color1: [0.42, 0.50, 0.66],
    color2: [0.22, 0.25, 0.34],
    speed: 1.0,
    density: 95,
  },
};

export default function App() {
  const [tab, setTab] = useState<Tab>("library");
  const [search, setSearch] = useState("");
  const [config, setConfig] = useState<EngineConfig | null>(null);
  const [library, setLibrary] = useState<LibraryItem[]>([]);
  const [catalog, setCatalog] = useState<CatalogItem[]>([]);
  const [catalogUrlInput, setCatalogUrlInput] = useState("");
  const [engineRunning, setEngineRunning] = useState(false);
  const [isPaused, setIsPaused] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [loadingCatalog, setLoadingCatalog] = useState(false);
  const [isDragging, setIsDragging] = useState(false);
  const [bgActive, setBgActive] = useState(true);
  const [customizeOpenFor, setCustomizeOpenFor] = useState<ShaderKind | null>(null);
  const [shaderDrafts, setShaderDrafts] = useState<Record<ShaderKind, ShaderConfig>>(
    DEFAULT_SHADER_CONFIGS
  );
  const [toast, setToast] = useState<{ kind: "info" | "error"; text: string } | null>(null);

  const shaderDebounceRef = useRef<number | null>(null);
  const dockRef = useRef<HTMLElement | null>(null);
  const dockBtnRefs = useRef<Record<Tab, HTMLButtonElement | null>>({
    library: null,
    discover: null,
    settings: null,
  });
  const [indicator, setIndicator] = useState<{ y: number; h: number }>({ y: 0, h: 56 });
  const appWindow = useMemo(() => getCurrentWindow(), []);

  useLayoutEffect(() => {
    const updateIndicator = () => {
      const btn = dockBtnRefs.current[tab];
      if (!btn) return;
      setIndicator({ y: btn.offsetTop, h: btn.offsetHeight });
    };
    updateIndicator();

    const dock = dockRef.current;
    if (!dock) return;
    const ro = new ResizeObserver(updateIndicator);
    ro.observe(dock);
    return () => ro.disconnect();
  }, [tab]);

  const notify = useCallback((text: string, kind: "info" | "error" = "info") => {
    setToast({ text, kind });
  }, []);

  useEffect(() => {
    if (!toast) return;
    const t = window.setTimeout(() => setToast(null), 3500);
    return () => window.clearTimeout(t);
  }, [toast]);

  // Pause animated fluted background when window loses focus or is hidden
  useEffect(() => {
    const update = () => {
      setBgActive(!document.hidden && document.hasFocus());
    };
    window.addEventListener("focus", update);
    window.addEventListener("blur", update);
    document.addEventListener("visibilitychange", update);
    update();
    return () => {
      window.removeEventListener("focus", update);
      window.removeEventListener("blur", update);
      document.removeEventListener("visibilitychange", update);
    };
  }, []);

  const activeFilePath =
    config?.wallpaper.type === "video" || config?.wallpaper.type === "image"
      ? config.wallpaper.path
      : null;

  const activeShaderKind: ShaderKind | null =
    config?.wallpaper.type === "shader" ? config.wallpaper.kind : null;

  const refreshState = useCallback(async () => {
    try {
      const [cfg, lib, running] = await Promise.all([
        api.getConfig(),
        api.getLibrary(),
        api.getEngineStatus(),
      ]);
      setConfig(cfg);
      if (cfg.wallpaper.type === "shader") {
        const { type: _, ...shaderCfg } = cfg.wallpaper;
        setShaderDrafts((prev) => ({ ...prev, [shaderCfg.kind]: shaderCfg }));
      }
      setCatalogUrlInput(cfg.catalog_url ?? "");
      setLibrary(lib);
      setEngineRunning(running);
    } catch (err) {
      notify(String(err), "error");
    }
  }, [notify]);

  const loadCatalog = useCallback(
    async (url?: string | null) => {
      setLoadingCatalog(true);
      try {
        const items = await api.fetchCatalog(url);
        setCatalog(items);
      } catch (err) {
        notify(String(err), "error");
      } finally {
        setLoadingCatalog(false);
      }
    },
    [notify]
  );

  useEffect(() => {
    void refreshState();
    void loadCatalog();
    const interval = window.setInterval(async () => {
      try {
        setEngineRunning(await api.getEngineStatus());
      } catch {
        setEngineRunning(false);
      }
    }, 3000);
    return () => window.clearInterval(interval);
  }, [refreshState, loadCatalog]);

  // Tauri v2 native Drag & Drop listener
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    appWindow
      .onDragDropEvent(async (event) => {
        if (event.payload.type === "enter" || event.payload.type === "over") {
          setIsDragging(true);
        } else if (event.payload.type === "leave") {
          setIsDragging(false);
        } else if (event.payload.type === "drop") {
          setIsDragging(false);
          const paths = event.payload.paths;
          let added = 0;
          let latestLib: LibraryItem[] | null = null;
          for (const p of paths) {
            if (!SUPPORTED_EXTS.has(getExt(p))) continue;
            try {
              latestLib = await api.addLocalWallpaper(p);
              added++;
            } catch (err) {
              notify(String(err), "error");
            }
          }
          if (latestLib) {
            setLibrary(latestLib);
          }
          if (added > 0) {
            notify(`Added ${added} wallpaper${added === 1 ? "" : "s"} to library`);
            setTab("library");
          } else if (paths.length > 0) {
            notify("No supported video or image files found", "error");
          }
        }
      })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});

    return () => {
      if (unlisten) unlisten();
    };
  }, [appWindow, notify]);

  const handleAddWallpaper = async () => {
    try {
      const selected = await open({
        multiple: false,
        title: "Add Wallpaper",
        filters: [
          {
            name: "Media (Video & Image)",
            extensions: ["mp4", "webm", "mkv", "mov", "png", "jpg", "jpeg", "webp"],
          },
          { name: "Video", extensions: ["mp4", "webm", "mkv", "mov"] },
          { name: "Image", extensions: ["png", "jpg", "jpeg", "webp"] },
        ],
      });
      if (!selected || typeof selected !== "string") return;
      const updated = await api.addLocalWallpaper(selected);
      setLibrary(updated);
      notify("Added wallpaper to library");
    } catch (err) {
      notify(String(err), "error");
    }
  };

  const handleApplyWallpaper = async (path: string, id: string) => {
    setBusyId(id);
    try {
      await api.setWallpaper(path);
      setConfig((prev) =>
        prev
          ? {
              ...prev,
              wallpaper: isImagePath(path)
                ? { type: "image", path }
                : { type: "video", path },
            }
          : prev
      );
      setIsPaused(false);
      setEngineRunning(true);
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setBusyId(null);
    }
  };

  const applyShaderImmediate = useCallback(
    async (next: ShaderConfig) => {
      setShaderDrafts((prev) => ({ ...prev, [next.kind]: next }));
      setConfig((prev) =>
        prev ? { ...prev, wallpaper: { type: "shader", ...next } } : prev
      );
      try {
        await api.setShader(next);
        setIsPaused(false);
        setEngineRunning(true);
      } catch (err) {
        notify(String(err), "error");
      }
    },
    [notify]
  );

  // Debounced live shader updates (~30ms)
  const updateShaderLive = useCallback((next: ShaderConfig) => {
    setShaderDrafts((prev) => ({ ...prev, [next.kind]: next }));
    setConfig((prev) =>
      prev ? { ...prev, wallpaper: { type: "shader", ...next } } : prev
    );

    if (shaderDebounceRef.current !== null) {
      window.clearTimeout(shaderDebounceRef.current);
    }
    shaderDebounceRef.current = window.setTimeout(() => {
      shaderDebounceRef.current = null;
      void api.setShader(next).catch(() => {});
    }, 30);
  }, []);

  const handleSelectShader = (kind: ShaderKind) => {
    void applyShaderImmediate(shaderDrafts[kind]);
  };

  const handleRemoveItem = async (id: string) => {
    try {
      const updated = await api.removeLibraryItem(id);
      setLibrary(updated);
    } catch (err) {
      notify(String(err), "error");
    }
  };

  const handleDownloadCatalog = async (item: CatalogItem) => {
    if (!item.video_url) {
      notify("Mock item has no remote URL — configure a catalog.json URL in Settings", "error");
      return;
    }
    setBusyId(item.id);
    try {
      const saved = await api.downloadAndApplyCatalogItem(item);
      setLibrary((prev) => [saved, ...prev.filter((i) => i.id !== saved.id)]);
      setConfig((prev) =>
        prev ? { ...prev, wallpaper: { type: "video", path: saved.path } } : prev
      );
      setIsPaused(false);
      setEngineRunning(true);
      notify(`Downloaded & applied "${item.title}"`);
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setBusyId(null);
    }
  };

  const handleTogglePause = async () => {
    const next = !isPaused;
    try {
      await api.togglePause(next);
      setIsPaused(next);
    } catch (err) {
      notify(String(err), "error");
    }
  };

  const handleStartEngine = async () => {
    try {
      await api.startEngine();
      window.setTimeout(async () => {
        try {
          setEngineRunning(await api.getEngineStatus());
        } catch {
          // ignore
        }
      }, 600);
      notify("Starting Luma engine...");
    } catch (err) {
      notify(String(err), "error");
    }
  };

  const handleToggleMute = async () => {
    if (!config) return;
    const next = !config.muted;
    try {
      await api.setMuted(next);
      setConfig({ ...config, muted: next });
    } catch (err) {
      notify(String(err), "error");
    }
  };

  const handleToggleAutostart = async () => {
    if (!config) return;
    const next = !config.start_with_windows;
    try {
      await api.setStartWithWindows(next);
      setConfig({ ...config, start_with_windows: next });
    } catch (err) {
      notify(String(err), "error");
    }
  };

  const handleSaveCatalogUrl = async () => {
    const trimmed = catalogUrlInput.trim() || null;
    try {
      await api.setCatalogUrl(trimmed);
      setConfig((prev) => (prev ? { ...prev, catalog_url: trimmed } : prev));
      await loadCatalog(trimmed);
      notify("Catalog URL updated");
    } catch (err) {
      notify(String(err), "error");
    }
  };

  const query = search.trim().toLowerCase();

  const filteredLibrary = useMemo(
    () =>
      library.filter(
        (i) =>
          !query ||
          i.title.toLowerCase().includes(query) ||
          (i.author ?? "").toLowerCase().includes(query)
      ),
    [library, query]
  );

  const filteredCatalog = useMemo(
    () =>
      catalog.filter(
        (i) =>
          !query ||
          i.title.toLowerCase().includes(query) ||
          i.author.toLowerCase().includes(query)
      ),
    [catalog, query]
  );

  const editingShader = customizeOpenFor ? shaderDrafts[customizeOpenFor] : null;

  return (
    <div
      className={`luma-fluted-bg relative flex h-screen w-screen overflow-hidden text-zinc-100 select-none ${
        bgActive ? "" : "luma-bg-paused"
      }`}
    >
      {/* Animated White Fluted-Light Background */}
      <div className="pointer-events-none fixed inset-0 z-0 overflow-hidden" aria-hidden="true">
        <div className="luma-blob-a absolute left-[6%] top-[4%] h-[78%] w-[68%] rounded-full" />
        <div className="luma-blob-b absolute right-[6%] bottom-[4%] h-[72%] w-[62%] rounded-full" />
        <div className="luma-fluted-ribs absolute inset-0" />
      </div>

      {/* Floating Liquid Glass Vertical Dock */}
      <aside
        ref={dockRef}
        className="liquid-glass-dock relative z-20 m-3 flex w-[84px] shrink-0 flex-col items-center rounded-[20px] py-4 gap-2"
      >
        {/* Single sliding Liquid Glass active indicator */}
        <span
          aria-hidden="true"
          className="luma-nav-indicator pointer-events-none absolute left-1/2 top-0 w-16 -translate-x-1/2 rounded-2xl"
          style={{
            height: `${indicator.h}px`,
            transform: `translate(-50%, ${indicator.y}px)`,
          }}
        />

        <div
          data-tauri-drag-region
          className="relative z-10 mb-4 flex flex-col items-center gap-1.5 text-white"
        >
          <svg
            xmlns="http://www.w3.org/2000/svg"
            viewBox="0 0 256 256"
            fill="currentColor"
            className="h-6 w-6 shrink-0 pointer-events-none"
            aria-hidden="true"
          >
            <path d="M82.02 216.8A100 100 0 1 1 216.8 82.02A10 10 0 0 1 209.77 96.44A142 142 0 0 0 96.44 209.77A10 10 0 0 1 82.02 216.8Z" />
            <path d="M115.59 216.35A122 122 0 0 1 216.35 115.59A10 10 0 0 1 227.96 125.18A100 100 0 0 1 125.18 227.96A10 10 0 0 1 115.59 216.35Z" />
          </svg>
          <span className="text-[11px] font-semibold tracking-wide text-white/90 pointer-events-none">
            Luma
          </span>
        </div>

        <DockButton
          refFn={(el) => {
            dockBtnRefs.current.library = el;
          }}
          active={tab === "library"}
          icon={<Film className="h-[18px] w-[18px]" />}
          label="Library"
          onClick={() => setTab("library")}
        />
        <DockButton
          refFn={(el) => {
            dockBtnRefs.current.discover = el;
          }}
          active={tab === "discover"}
          icon={<Compass className="h-[18px] w-[18px]" />}
          label="Discover"
          onClick={() => setTab("discover")}
        />
        <div className="mt-auto">
          <DockButton
            refFn={(el) => {
              dockBtnRefs.current.settings = el;
            }}
            active={tab === "settings"}
            icon={<Settings className="h-[18px] w-[18px]" />}
            label="Settings"
            onClick={() => setTab("settings")}
          />
        </div>
      </aside>

      {/* Main Column */}
      <div className="relative z-10 flex min-w-0 flex-1 flex-col overflow-hidden">
        {/* Frameless Custom Titlebar */}
        <header
          data-tauri-drag-region
          className="flex h-16 shrink-0 items-center justify-between gap-3 px-4 pt-2"
        >
          <div className="relative w-full max-w-sm">
            <Search className="pointer-events-none absolute left-3.5 top-1/2 h-4 w-4 -translate-y-1/2 text-zinc-400" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder={
                tab === "discover" ? "Search catalog..." : "Search wallpapers..."
              }
              className="liquid-glass-surface h-10 w-full rounded-2xl pl-10 pr-4 text-sm text-zinc-100 placeholder:text-zinc-500 focus:border-white/25 focus:outline-none"
            />
          </div>

          <div data-tauri-drag-region className="flex flex-1 items-center justify-end gap-2">
            {engineRunning ? (
              <span className="liquid-glass-surface inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-xs text-zinc-200">
                <span className="h-1.5 w-1.5 rounded-full bg-white" />
                Active
              </span>
            ) : (
              <button
                onClick={handleStartEngine}
                className="inline-flex h-8 items-center gap-1.5 rounded-full bg-white px-3.5 text-xs font-medium text-black transition hover:bg-zinc-200"
              >
                <Play className="h-3 w-3" />
                Start Engine
              </button>
            )}

            <button
              onClick={handleTogglePause}
              disabled={!engineRunning}
              className="liquid-glass-surface inline-flex h-8 items-center gap-1.5 rounded-full px-3.5 text-xs font-medium text-zinc-100 transition hover:bg-white/10 disabled:opacity-40"
            >
              {isPaused ? (
                <>
                  <Play className="h-3 w-3" />
                  Resume
                </>
              ) : (
                <>
                  <Pause className="h-3 w-3" />
                  Pause
                </>
              )}
            </button>

            {/* Minimal Monochrome Window Controls */}
            <div className="ml-1 flex items-center gap-0.5 rounded-full liquid-glass-surface p-0.5">
              <button
                onClick={() => appWindow.minimize()}
                aria-label="Minimize"
                className="flex h-7 w-8 items-center justify-center rounded-full text-zinc-400 transition hover:bg-white/10 hover:text-white"
              >
                <Minus className="h-3.5 w-3.5" />
              </button>
              <button
                onClick={() => appWindow.toggleMaximize()}
                aria-label="Maximize"
                className="flex h-7 w-8 items-center justify-center rounded-full text-zinc-400 transition hover:bg-white/10 hover:text-white"
              >
                <Square className="h-2.5 w-2.5" />
              </button>
              <button
                onClick={() => appWindow.close()}
                aria-label="Close"
                className="flex h-7 w-8 items-center justify-center rounded-full text-zinc-400 transition hover:bg-white/15 hover:text-white"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>
        </header>

        {/* Scrollable Content — keep tabs mounted to avoid recreating video decoders */}
        <main className="flex-1 overflow-y-auto overflow-x-hidden px-4 pb-6 pt-3">
          <section
            className={`mx-auto max-w-6xl space-y-7 ${
              tab === "library" ? "luma-view-enter" : "hidden"
            }`}
          >
              <div className="flex items-center justify-between">
                <div>
                  <h1 className="text-xl font-medium tracking-tight text-white">Library</h1>
                  <p className="text-xs text-zinc-400">
                    Optical shaders, static images, and hardware-decoded videos
                  </p>
                </div>
                <button
                  onClick={handleAddWallpaper}
                  className="inline-flex h-9 items-center gap-1.5 rounded-full bg-white px-4 text-xs font-medium text-black transition hover:bg-zinc-200"
                >
                  <Plus className="h-3.5 w-3.5" />
                  Add Wallpaper
                </button>
              </div>

              {/* Built-in Shaders */}
              <div className="space-y-3">
                <h2 className="text-[11px] font-medium uppercase tracking-wider text-zinc-400">
                  Built-in Shaders
                </h2>
                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
                  <ShaderCard
                    title="Fluted Light"
                    subtitle="Cylindrical glass lens refraction"
                    active={activeShaderKind === "fluted_light"}
                    config={shaderDrafts.fluted_light}
                    onClick={() => handleSelectShader("fluted_light")}
                    onCustomize={() => setCustomizeOpenFor("fluted_light")}
                  />
                  <ShaderCard
                    title="Frosted Glass"
                    subtitle="Diffused ambient light + film grain"
                    active={activeShaderKind === "frosted_glass"}
                    config={shaderDrafts.frosted_glass}
                    onClick={() => handleSelectShader("frosted_glass")}
                    onCustomize={() => setCustomizeOpenFor("frosted_glass")}
                  />
                </div>
              </div>

              {/* User Media Library */}
              <div className="space-y-3">
                <h2 className="text-[11px] font-medium uppercase tracking-wider text-zinc-400">
                  Your Media
                </h2>

                {filteredLibrary.length === 0 ? (
                  <div className="liquid-glass-surface flex flex-col items-center justify-center rounded-2xl border-dashed px-6 py-14 text-center">
                    <FolderOpen className="mb-3 h-7 w-7 text-zinc-400" />
                    <p className="text-sm font-medium text-zinc-200">No local wallpapers yet</p>
                    <p className="mt-1 text-xs text-zinc-400">
                      Drag &amp; drop an MP4, WebM, MKV, MOV, PNG, JPG, or WebP file here, or click &ldquo;Add Wallpaper&rdquo;.
                    </p>
                  </div>
                ) : (
                  <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
                    {filteredLibrary.map((item) => {
                      const isActive =
                        activeFilePath !== null &&
                        activeFilePath.toLowerCase() === item.path.toLowerCase();
                      return (
                        <MediaCard
                          key={item.id}
                          item={item}
                          isActive={isActive}
                          busy={busyId === item.id}
                          onApply={() => handleApplyWallpaper(item.path, item.id)}
                          onDelete={() => handleRemoveItem(item.id)}
                        />
                      );
                    })}
                  </div>
                )}
              </div>
            </section>

          <section
            className={`mx-auto max-w-6xl space-y-5 ${
              tab === "discover" ? "luma-view-enter" : "hidden"
            }`}
          >
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h1 className="text-xl font-medium tracking-tight text-white">Discover</h1>
                  <p className="text-xs text-zinc-400">
                    Curated catalog wallpapers with SHA-256 verification
                  </p>
                </div>
                <button
                  onClick={() => loadCatalog(config?.catalog_url)}
                  disabled={loadingCatalog}
                  className="liquid-glass-surface inline-flex h-9 items-center gap-1.5 rounded-full px-4 text-xs font-medium text-zinc-100 transition hover:bg-white/10 disabled:opacity-50"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${loadingCatalog ? "animate-spin" : ""}`}
                  />
                  Refresh
                </button>
              </div>

              <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
                {filteredCatalog.map((item) => (
                  <div
                    key={item.id}
                    className="liquid-glass-surface group overflow-hidden rounded-2xl transition hover:border-white/20"
                  >
                    <div className="relative aspect-video w-full bg-black/50 flex items-center justify-center overflow-hidden">
                      {item.thumbnail_url ? (
                        <img
                          src={item.thumbnail_url}
                          alt={item.title}
                          className="h-full w-full object-cover"
                        />
                      ) : (
                        <Compass className="h-8 w-8 text-zinc-600" />
                      )}

                      <div className="absolute inset-0 flex items-center justify-center bg-black/55 opacity-0 transition group-hover:opacity-100">
                        <button
                          disabled={busyId === item.id}
                          onClick={() => handleDownloadCatalog(item)}
                          className="inline-flex h-9 items-center gap-1.5 rounded-full bg-white px-4 text-xs font-medium text-black transition hover:bg-zinc-200 disabled:opacity-50"
                        >
                          <Download className="h-3.5 w-3.5" />
                          {busyId === item.id ? "Downloading..." : "Download & Apply"}
                        </button>
                      </div>
                    </div>

                    <div className="flex items-center justify-between px-4 py-3">
                      <div className="min-w-0">
                        <p className="truncate text-sm font-medium text-zinc-100">{item.title}</p>
                        <p className="truncate text-xs text-zinc-400">{item.author}</p>
                      </div>
                      <span className="shrink-0 rounded-full border border-white/10 bg-white/[0.06] px-2 py-0.5 text-[11px] text-zinc-300">
                        {item.resolution}
                      </span>
                    </div>
                  </div>
                ))}
              </div>
            </section>

          <section
            className={`mx-auto max-w-2xl space-y-5 ${
              tab === "settings" ? "luma-view-enter" : "hidden"
            }`}
          >
              <div>
                <h1 className="text-xl font-medium tracking-tight text-white">Settings</h1>
                <p className="text-xs text-zinc-400">
                  Preferences persisted to %APPDATA%\Luma\config.json
                </p>
              </div>

              <div className="liquid-glass-surface divide-y divide-white/[0.08] overflow-hidden rounded-2xl">
                <div className="flex items-center justify-between px-5 py-4">
                  <div>
                    <p className="text-sm font-medium text-zinc-100">Background Engine</p>
                    <p className="text-xs text-zinc-400">
                      Native D3D11 daemon (Luma.exe --engine)
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className="rounded-full border border-white/10 bg-white/[0.06] px-3 py-1 text-xs text-zinc-200">
                      {engineRunning ? "Running" : "Stopped"}
                    </span>
                    {!engineRunning && (
                      <button
                        onClick={handleStartEngine}
                        className="rounded-full bg-white px-3.5 py-1 text-xs font-medium text-black transition hover:bg-zinc-200"
                      >
                        Start
                      </button>
                    )}
                  </div>
                </div>

                <div className="flex items-center justify-between px-5 py-4">
                  <div className="flex items-center gap-3">
                    {config?.muted ? (
                      <VolumeX className="h-4 w-4 text-zinc-400" />
                    ) : (
                      <Volume2 className="h-4 w-4 text-white" />
                    )}
                    <div>
                      <p className="text-sm font-medium text-zinc-100">Mute Wallpaper Audio</p>
                      <p className="text-xs text-zinc-400">
                        Keep video playback silent by default
                      </p>
                    </div>
                  </div>
                  <GlassSwitch
                    checked={config?.muted ?? true}
                    onChange={handleToggleMute}
                  />
                </div>

                <div className="flex items-center justify-between px-5 py-4">
                  <div>
                    <p className="text-sm font-medium text-zinc-100">Start with Windows</p>
                    <p className="text-xs text-zinc-400">
                      Launch only the lightweight daemon on sign-in
                    </p>
                  </div>
                  <GlassSwitch
                    checked={config?.start_with_windows ?? false}
                    onChange={handleToggleAutostart}
                  />
                </div>

                <div className="space-y-2 px-5 py-4">
                  <p className="text-sm font-medium text-zinc-100">Catalog URL</p>
                  <p className="text-xs text-zinc-400">
                    Optional remote catalog.json endpoint (falls back to offline mock)
                  </p>
                  <div className="flex gap-2 pt-1">
                    <input
                      type="url"
                      value={catalogUrlInput}
                      onChange={(e) => setCatalogUrlInput(e.target.value)}
                      placeholder="https://example.com/catalog.json"
                      className="h-9 flex-1 rounded-xl border border-white/10 bg-black/35 px-3.5 text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-white/25 focus:outline-none"
                    />
                    <button
                      onClick={handleSaveCatalogUrl}
                      className="h-9 rounded-full bg-white px-4 text-xs font-medium text-black transition hover:bg-zinc-200"
                    >
                      Save
                    </button>
                  </div>
                </div>
              </div>
            </section>
        </main>
      </div>

      {/* On-Demand Liquid Glass Shader Customization Drawer */}
      {editingShader && (
        <div
          className="fixed inset-0 z-40 flex justify-end bg-black/45"
          onClick={() => setCustomizeOpenFor(null)}
        >
          <aside
            onClick={(e) => e.stopPropagation()}
            className="liquid-glass-drawer m-3 flex w-[340px] max-w-[calc(100vw-24px)] flex-col overflow-y-auto overflow-x-hidden rounded-[22px] p-5 gap-5"
          >
            <div className="flex items-center justify-between">
              <div className="flex items-center gap-2">
                <SlidersHorizontal className="h-4 w-4 text-zinc-300" />
                <h2 className="text-sm font-semibold text-white">
                  {editingShader.kind === "fluted_light"
                    ? "Fluted Light"
                    : "Frosted Glass"}
                </h2>
              </div>
              <button
                onClick={() => setCustomizeOpenFor(null)}
                aria-label="Close customization"
                className="flex h-7 w-7 items-center justify-center rounded-full bg-white/10 text-zinc-300 transition hover:bg-white/20 hover:text-white"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>

            {/* Curated presets */}
            <div className="space-y-2">
              <p className="text-[11px] font-medium uppercase tracking-wider text-zinc-400">
                Presets
              </p>
              <div className="flex flex-wrap gap-1.5">
                {SHADER_PRESETS.map((preset) => (
                  <button
                    key={preset.name}
                    onClick={() =>
                      updateShaderLive({
                        ...editingShader,
                        color1: preset.color1,
                        color2: preset.color2,
                      })
                    }
                    className="inline-flex h-7 items-center gap-1.5 rounded-full border border-white/10 bg-white/[0.06] px-2.5 text-[11px] text-zinc-200 transition hover:bg-white/15"
                  >
                    <span
                      className="h-2.5 w-2.5 rounded-full border border-white/20"
                      style={{ backgroundColor: rgbCss(preset.color1) }}
                    />
                    {preset.name}
                  </button>
                ))}
              </div>
            </div>

            {/* Sliders */}
            <div className="space-y-3">
              <div className="space-y-2 rounded-2xl border border-white/10 bg-white/[0.04] p-3">
                <div className="flex items-center justify-between text-xs">
                  <span className="text-zinc-300">Speed</span>
                  <span className="font-mono text-[11px] text-zinc-400">
                    {editingShader.speed.toFixed(1)}×
                  </span>
                </div>
                <input
                  type="range"
                  min={0.1}
                  max={3.0}
                  step={0.1}
                  value={editingShader.speed}
                  onChange={(e) =>
                    updateShaderLive({
                      ...editingShader,
                      speed: parseFloat(e.target.value),
                    })
                  }
                  className="m3-slider w-full"
                />
              </div>

              <div className="space-y-2 rounded-2xl border border-white/10 bg-white/[0.04] p-3">
                <div className="flex items-center justify-between text-xs">
                  <span className="text-zinc-300">
                    {editingShader.kind === "fluted_light"
                      ? "Rib Density"
                      : "Blur Spread"}
                  </span>
                  <span className="font-mono text-[11px] text-zinc-400">
                    {Math.round(editingShader.density)}
                  </span>
                </div>
                <input
                  type="range"
                  min={editingShader.kind === "fluted_light" ? 60 : 20}
                  max={editingShader.kind === "fluted_light" ? 200 : 160}
                  step={2}
                  value={editingShader.density}
                  onChange={(e) =>
                    updateShaderLive({
                      ...editingShader,
                      density: parseFloat(e.target.value),
                    })
                  }
                  className="m3-slider w-full"
                />
              </div>
            </div>

            {/* 100% Custom Color Pickers */}
            <ColorPicker
              label="Color 1"
              value={editingShader.color1}
              onChange={(color1) => updateShaderLive({ ...editingShader, color1 })}
            />
            <ColorPicker
              label="Color 2"
              value={editingShader.color2}
              onChange={(color2) => updateShaderLive({ ...editingShader, color2 })}
            />

            <button
              onClick={() => applyShaderImmediate(editingShader)}
              className="mt-auto h-10 w-full shrink-0 rounded-full bg-white text-xs font-semibold text-black transition hover:bg-zinc-200"
            >
              Apply to Desktop
            </button>
          </aside>
        </div>
      )}

      {/* Drag & Drop Overlay */}
      {isDragging && (
        <div className="pointer-events-none fixed inset-0 z-50 flex items-center justify-center bg-black/70">
          <div className="liquid-glass-drawer flex flex-col items-center gap-2 rounded-3xl px-12 py-10 text-center">
            <Upload className="h-8 w-8 text-white" />
            <p className="text-base font-medium text-white">Drop to add wallpaper</p>
            <p className="text-xs text-zinc-400">
              MP4, WebM, MKV, MOV, PNG, JPG, WebP
            </p>
          </div>
        </div>
      )}

      {/* Subtle Liquid Glass Snackbar */}
      {toast && (
        <div
          className={`fixed bottom-5 right-5 z-50 rounded-2xl px-4 py-2.5 text-xs font-medium liquid-glass-drawer ${
            toast.kind === "error" ? "border-white/30 text-white" : "text-zinc-100"
          }`}
        >
          {toast.text}
        </div>
      )}
    </div>
  );
}

function ShaderCard({
  title,
  subtitle,
  active,
  config,
  onClick,
  onCustomize,
}: {
  title: string;
  subtitle: string;
  active: boolean;
  config: ShaderConfig;
  onClick: () => void;
  onCustomize: () => void;
}) {
  const isFluted = config.kind === "fluted_light";

  return (
    <div
      role="button"
      tabIndex={0}
      onClick={onClick}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onClick();
        }
      }}
      className={`liquid-glass-surface group cursor-pointer overflow-hidden rounded-2xl text-left transition ${
        active ? "border-white/30 bg-white/[0.08]" : "hover:border-white/20"
      }`}
    >
      <div className="relative aspect-video w-full overflow-hidden bg-[#040406]">
        {isFluted ? (
          <>
            <div
              className="luma-card-blob-a absolute inset-[-18%]"
              style={{
                background: `radial-gradient(ellipse 40% 66% at 44% 48%, ${rgbCss(config.color1, 0.78)} 0%, ${rgbCss(config.color1, 0.28)} 35%, transparent 72%)`,
              }}
            />
            <div
              className="luma-card-blob-b absolute inset-[-18%]"
              style={{
                background: `radial-gradient(ellipse 38% 62% at 58% 54%, ${rgbCss(config.color2, 0.72)} 0%, ${rgbCss(config.color2, 0.24)} 38%, transparent 72%)`,
              }}
            />
            <div className="luma-fluted-ribs absolute inset-0" />
          </>
        ) : (
          <div
            className="luma-card-blob-a absolute inset-[-12%]"
            style={{
              background: `radial-gradient(circle at 32% 40%, ${rgbCss(config.color1, 0.65)} 0%, ${rgbCss(config.color1, 0.18)} 36%, transparent 68%), radial-gradient(circle at 70% 62%, ${rgbCss(config.color2, 0.6)} 0%, ${rgbCss(config.color2, 0.16)} 36%, transparent 68%)`,
            }}
          />
        )}

        {active && (
          <span className="absolute left-3 top-3 inline-flex items-center gap-1 rounded-full bg-white px-2.5 py-1 text-[11px] font-medium text-black shadow-sm">
            <Check className="h-3 w-3" />
            Active
          </span>
        )}

        {/* On-demand customize button (stops click propagation so it doesn't re-apply) */}
        <button
          onClick={(e) => {
            e.stopPropagation();
            onCustomize();
          }}
          aria-label={`Customize ${title}`}
          title={`Customize ${title}`}
          className="absolute right-3 top-3 flex h-8 w-8 items-center justify-center rounded-full border border-white/15 bg-black/65 text-zinc-200 transition hover:bg-white/20 hover:text-white"
        >
          <SlidersHorizontal className="h-3.5 w-3.5" />
        </button>
      </div>

      <div className="flex items-center justify-between px-4 py-3">
        <div className="min-w-0">
          <p className="truncate text-sm font-medium text-zinc-100">{title}</p>
          <p className="truncate text-xs text-zinc-400">{subtitle}</p>
        </div>
        <span className="shrink-0 rounded-full border border-white/10 bg-white/[0.06] px-2 py-0.5 text-[11px] text-zinc-300">
          Shader
        </span>
      </div>
    </div>
  );
}

function MediaCard({
  item,
  isActive,
  busy,
  onApply,
  onDelete,
}: {
  item: LibraryItem;
  isActive: boolean;
  busy: boolean;
  onApply: () => void;
  onDelete: () => void;
}) {
  const [hovered, setHovered] = useState(false);
  const isImage = isImagePath(item.path);
  const mediaSrc = useMemo(() => convertFileSrc(item.path), [item.path]);

  return (
    <div
      role="button"
      tabIndex={0}
      onClick={() => {
        if (!busy) onApply();
      }}
      onKeyDown={(e) => {
        if ((e.key === "Enter" || e.key === " ") && !busy) {
          e.preventDefault();
          onApply();
        }
      }}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      className={`liquid-glass-surface group relative cursor-pointer overflow-hidden rounded-2xl text-left transition ${
        isActive ? "border-white/30 bg-white/[0.08]" : "hover:border-white/20"
      }`}
    >
      <div className="relative aspect-video w-full bg-black/50 overflow-hidden flex items-center justify-center">
        {isImage ? (
          <img
            src={mediaSrc}
            alt={item.title}
            className="h-full w-full object-cover"
          />
        ) : hovered ? (
          <video
            src={mediaSrc}
            autoPlay
            muted
            loop
            playsInline
            className="h-full w-full object-cover"
          />
        ) : item.thumbnail_url ? (
          <img
            src={item.thumbnail_url}
            alt={item.title}
            className="h-full w-full object-cover"
          />
        ) : (
          <Film className="h-7 w-7 text-zinc-600" />
        )}

        {isActive && (
          <span className="absolute left-3 top-3 inline-flex items-center gap-1 rounded-full bg-white px-2.5 py-1 text-[11px] font-medium text-black shadow-sm">
            <Check className="h-3 w-3" />
            Active
          </span>
        )}

        <div className="pointer-events-none absolute inset-0 bg-white/0 transition group-hover:bg-white/[0.06]" />
        <button
          onClick={(e) => {
            e.stopPropagation();
            onDelete();
          }}
          aria-label="Remove wallpaper"
          className="absolute right-3 top-3 inline-flex h-8 w-8 items-center justify-center rounded-full border border-white/15 bg-black/65 text-zinc-200 opacity-0 transition hover:bg-white/20 hover:text-white group-hover:opacity-100"
        >
          <Trash2 className="h-3.5 w-3.5" />
        </button>
      </div>

      <div className="flex items-center justify-between px-4 py-3">
        <div className="min-w-0">
          <p className="truncate text-sm font-medium text-zinc-100">{item.title}</p>
          <p className="truncate text-xs text-zinc-400">
            {item.author ?? item.source}
          </p>
        </div>
        <span className="inline-flex shrink-0 items-center gap-1 rounded-full border border-white/10 bg-white/[0.06] px-2 py-0.5 text-[11px] text-zinc-300">
          {isImage ? (
            <>
              <ImageIcon className="h-3 w-3" />
              Image
            </>
          ) : (
            item.resolution ?? "Video"
          )}
        </span>
      </div>
    </div>
  );
}

function DockButton({
  refFn,
  active,
  icon,
  label,
  onClick,
}: {
  refFn: (el: HTMLButtonElement | null) => void;
  active: boolean;
  icon: React.ReactNode;
  label: string;
  onClick: () => void;
}) {
  return (
    <button
      ref={refFn}
      onClick={onClick}
      className={`relative z-10 flex w-16 flex-col items-center gap-1 rounded-2xl px-1 py-2.5 text-[10px] font-medium transition-colors ${
        active
          ? "text-white"
          : "text-zinc-400 hover:text-zinc-100"
      }`}
    >
      {icon}
      <span>{label}</span>
    </button>
  );
}

function GlassSwitch({
  checked,
  onChange,
}: {
  checked: boolean;
  onChange: () => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      onClick={onChange}
      className={`relative h-7 w-12 rounded-full border transition ${
        checked
          ? "border-white bg-white"
          : "border-white/20 bg-white/[0.08]"
      }`}
    >
      <span
        className={`absolute top-1/2 -translate-y-1/2 rounded-full transition-all ${
          checked
            ? "left-[26px] h-4 w-4 bg-black"
            : "left-1.5 h-3.5 w-3.5 bg-zinc-400"
        }`}
      />
    </button>
  );
}

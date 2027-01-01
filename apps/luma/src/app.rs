//! Native `eframe` / `egui` UI for Luma (`glow` backend, ultra-low RAM, zero WebView2).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, FontData, FontDefinitions, FontFamily,
    FontId, Id, LayerId, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Vec2, ViewportCommand,
};
use egui_phosphor::regular as phosphor;
use luma_shared::{
    DisplayInfo, EngineCommand, EngineConfig, LibraryItem, ShaderConfig, ShaderKind,
    WallpaperConfig,
};

use crate::color_picker::{rgb_to_color32, rgb_to_hex, show_color_picker};
use crate::discover::{local_download_path, DiscoverEntry, DiscoverEvent, DiscoverWorker};
use crate::icons;
use crate::ipc_client;
use crate::storage;
use crate::thumbs::{cache_path_for, ThumbnailWorker};

const BG_COLOR: Color32 = Color32::from_rgb(8, 8, 10); // #08080A
const DOCK_BG: Color32 = Color32::from_rgb(11, 11, 14); // #0B0B0E
const CARD_BG: Color32 = Color32::from_rgba_premultiplied(14, 14, 18, 224); // ~rgba(16,16,20,0.88)
const CARD_PREVIEW_BG: Color32 = Color32::from_rgb(5, 5, 7); // #050507
const BORDER_SUBTLE: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 20); // ~rgba(255,255,255,0.08)
const BORDER_ACTIVE: Color32 = Color32::from_rgba_premultiplied(61, 61, 61, 61); // ~rgba(255,255,255,0.24)
const TEXT_PRIMARY: Color32 = Color32::from_rgb(244, 244, 246); // #F4F4F6
const TEXT_MUTED: Color32 = Color32::from_rgb(138, 138, 148); // #8A8A94
const TEXT_SECTION: Color32 = Color32::from_rgb(113, 113, 122); // #71717A
const ICON_INACTIVE: Color32 = Color32::from_rgb(122, 122, 133); // #7A7A85
const UV_FULL: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
const EYE_TEX_W: usize = 160;
const EYE_TEX_H: usize = 96;

fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("SpaceGroteskSemiBold".into()))
}

fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("SpaceGroteskMedium".into()))
}

fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Renders a Space Grotesk SemiBold heading with slightly tightened letter spacing (-0.4).
fn heading_label(ui: &mut egui::Ui, text: &str, size: f32) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: semibold(size),
            color: TEXT_PRIMARY,
            extra_letter_spacing: -0.4,
            ..Default::default()
        },
    );
    ui.label(job);
}

/// Renders a Space Grotesk Medium Title Case section header (`12px`, `#71717A`).
fn section_header(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).font(medium(12.0)).color(TEXT_SECTION));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Library,
    Discover,
    Settings,
}

struct ShaderPreset {
    name: &'static str,
    color1: [f32; 3],
    color2: [f32; 3],
}

const PRESETS: &[ShaderPreset] = &[
    ShaderPreset {
        name: "Silver",
        color1: [0.85, 0.87, 0.92],
        color2: [0.34, 0.36, 0.42],
    },
    ShaderPreset {
        name: "Graphite",
        color1: [0.42, 0.50, 0.66],
        color2: [0.22, 0.25, 0.34],
    },
    ShaderPreset {
        name: "Stone",
        color1: [0.76, 0.66, 0.56],
        color2: [0.32, 0.26, 0.22],
    },
    ShaderPreset {
        name: "Indigo",
        color1: [0.38, 0.46, 0.86],
        color2: [0.18, 0.22, 0.46],
    },
    ShaderPreset {
        name: "Sage",
        color1: [0.42, 0.64, 0.54],
        color2: [0.18, 0.28, 0.24],
    },
];

pub struct LumaApp {
    tab: Tab,
    search: String,
    config: EngineConfig,
    library: Vec<LibraryItem>,
    engine_running: bool,
    last_status_poll: Instant,
    is_paused: bool,

    // Single tiny 128x128 bilinearly-filtered Gaussian glow texture (~64 KB RAM, zero banding)
    glow_tex: TextureHandle,

    fluted_draft: ShaderConfig,
    frosted_draft: ShaderConfig,
    fluted_hex1: String,
    fluted_hex2: String,
    frosted_hex1: String,
    frosted_hex2: String,
    customize_open: Option<ShaderKind>,
    last_customized_kind: ShaderKind,
    pending_shader_send: Option<(ShaderConfig, Instant)>,
    search_focused: bool,

    // Downscaled (~320px width) cached image & video thumbnails
    thumbnails: HashMap<String, Option<TextureHandle>>,
    thumb_worker: ThumbnailWorker,

    // Multi-monitor list & debounced audio IPC
    displays: Vec<DisplayInfo>,
    pending_audio_send: Option<(bool, f32, Instant)>,

    // GitHub-backed Discover state (lazy fetch, previews dropped when leaving tab)
    discover_worker: DiscoverWorker,
    discover_entries: Vec<DiscoverEntry>,
    discover_fetched: bool,
    discover_loading: bool,
    discover_error: Option<String>,
    discover_previews: HashMap<String, TextureHandle>,
    discover_downloading: Option<String>,

    toast: Option<(String, Instant)>,
    maximized: bool,
    topbar_bottom: f32,
    eye_tex: TextureHandle,
    eye_pixels: Vec<Color32>,
    eye_last_raster: Instant,
    eye_look: Vec2,
    blink_timer: f32,
    next_natural_blink: f32,
    rng_state: u64,
}

impl LumaApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_dark_visuals(&cc.egui_ctx);

        let _ = storage::ensure_dirs();
        let glow_tex = create_gaussian_glow_texture(&cc.egui_ctx);
        let eye_pixels = vec![Color32::TRANSPARENT; EYE_TEX_W * EYE_TEX_H];
        let eye_tex = cc.egui_ctx.load_texture(
            "luma_dot_eye",
            egui::ColorImage {
                size: [EYE_TEX_W, EYE_TEX_H],
                pixels: eye_pixels.clone(),
            },
            TextureOptions::LINEAR,
        );
        let config = storage::load_config();
        let library = storage::load_library();
        let engine_running = ipc_client::is_engine_running();

        let mut fluted_draft = ShaderConfig {
            kind: ShaderKind::FlutedLight,
            color1: [0.85, 0.87, 0.92],
            color2: [0.34, 0.36, 0.42],
            speed: 1.0,
            density: 110.0,
        };
        let mut frosted_draft = ShaderConfig {
            kind: ShaderKind::FrostedGlass,
            color1: [0.42, 0.50, 0.66],
            color2: [0.22, 0.25, 0.34],
            speed: 1.0,
            density: 95.0,
        };

        if let WallpaperConfig::Shader(ref cfg) = config.wallpaper {
            match cfg.kind {
                ShaderKind::FlutedLight => fluted_draft = cfg.clone(),
                ShaderKind::FrostedGlass => frosted_draft = cfg.clone(),
            }
        }

        let discover_worker = DiscoverWorker::spawn();
        discover_worker.set_context(cc.egui_ctx.clone());

        Self {
            tab: Tab::Library,
            search: String::new(),
            config,
            library,
            engine_running,
            last_status_poll: Instant::now(),
            is_paused: false,
            glow_tex,
            fluted_hex1: rgb_to_hex(fluted_draft.color1),
            fluted_hex2: rgb_to_hex(fluted_draft.color2),
            frosted_hex1: rgb_to_hex(frosted_draft.color1),
            frosted_hex2: rgb_to_hex(frosted_draft.color2),
            fluted_draft,
            frosted_draft,
            customize_open: None,
            last_customized_kind: ShaderKind::FlutedLight,
            pending_shader_send: None,
            search_focused: false,
            thumbnails: HashMap::new(),
            thumb_worker: ThumbnailWorker::spawn(),
            displays: luma_engine::enumerate_displays(),
            pending_audio_send: None,
            discover_worker,
            discover_entries: Vec::new(),
            discover_fetched: false,
            discover_loading: false,
            discover_error: None,
            discover_previews: HashMap::new(),
            discover_downloading: None,
            toast: None,
            maximized: false,
            topbar_bottom: 52.0,
            eye_tex,
            eye_pixels,
            eye_last_raster: Instant::now() - Duration::from_secs(1),
            eye_look: Vec2::ZERO,
            blink_timer: 0.0,
            next_natural_blink: 4.5,
            rng_state: 0x9e37_79b9_7f4a_7c15,
        }
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now() + Duration::from_secs(3)));
    }

    fn apply_shader_now(&mut self, cfg: ShaderConfig) {
        self.config.wallpaper = WallpaperConfig::Shader(cfg.clone());
        let _ = storage::save_config(&self.config);
        match ipc_client::send_command(&EngineCommand::SetShader(cfg)) {
            Ok(()) => {
                self.engine_running = true;
                self.is_paused = false;
            }
            Err(e) => self.notify(e),
        }
    }

    fn schedule_shader_update(&mut self, cfg: ShaderConfig) {
        self.config.wallpaper = WallpaperConfig::Shader(cfg.clone());
        self.pending_shader_send = Some((cfg, Instant::now() + Duration::from_millis(30)));
    }

    fn flush_debounced_shader(&mut self) {
        if let Some((cfg, due)) = self.pending_shader_send.as_ref() {
            if Instant::now() >= *due {
                let cfg = cfg.clone();
                self.pending_shader_send = None;
                let _ = storage::save_config(&self.config);
                if ipc_client::send_command(&EngineCommand::SetShader(cfg)).is_ok() {
                    self.engine_running = true;
                    self.is_paused = false;
                }
            }
        }
        if let Some((muted, volume, due)) = self.pending_audio_send {
            if Instant::now() >= due {
                self.pending_audio_send = None;
                let _ = storage::save_config(&self.config);
                let _ = ipc_client::send_command(&EngineCommand::SetAudio { muted, volume });
            }
        }
    }

    fn switch_tab(&mut self, next: Tab) {
        if self.tab == next {
            return;
        }
        if self.tab == Tab::Discover && next != Tab::Discover {
            // Release Discover preview textures when leaving the tab to keep RAM low.
            self.discover_previews.clear();
        }
        self.tab = next;
        if next == Tab::Discover && !self.discover_fetched {
            self.discover_fetched = true;
            self.discover_loading = true;
            self.discover_error = None;
            self.discover_worker.fetch_catalog();
        }
    }

    fn apply_wallpaper_path(&mut self, path: String) {
        self.config.wallpaper = if storage::is_image_path(&path) {
            WallpaperConfig::Image { path: path.clone() }
        } else {
            WallpaperConfig::Video { path: path.clone() }
        };
        let _ = storage::save_config(&self.config);
        match ipc_client::send_command(&EngineCommand::SetWallpaper { path }) {
            Ok(()) => {
                self.engine_running = true;
                self.is_paused = false;
            }
            Err(e) => self.notify(e),
        }
    }

    fn add_local_path(&mut self, path: String) {
        if !storage::is_supported_media(&path) {
            self.notify("Unsupported file format");
            return;
        }
        if self.library.iter().any(|i| i.path.eq_ignore_ascii_case(&path)) {
            return;
        }
        let id = format!(
            "local-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        self.library.insert(
            0,
            LibraryItem {
                id,
                title: storage::derive_title_from_path(&path),
                path,
                source: "local".to_string(),
                author: Some("Local File".to_string()),
                resolution: None,
                thumbnail_url: None,
            },
        );
        if let Err(e) = storage::save_library(&self.library) {
            self.notify(e);
        } else {
            self.notify("Added wallpaper to library");
        }
    }

    fn open_file_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Add Wallpaper")
            .add_filter(
                "Media (Video & Image)",
                &["mp4", "webm", "mkv", "mov", "png", "jpg", "jpeg", "webp"],
            )
            .add_filter("Video", &["mp4", "webm", "mkv", "mov"])
            .add_filter("Image", &["png", "jpg", "jpeg", "webp"])
            .pick_file()
        {
            let p = path.to_string_lossy().to_string();
            self.add_local_path(p);
            self.tab = Tab::Library;
        }
    }

    fn remove_library_item(&mut self, id: &str) {
        if let Some(pos) = self.library.iter().position(|i| i.id == id) {
            let removed = self.library.remove(pos);
            self.thumbnails.remove(&removed.path);
            let _ = storage::save_library(&self.library);
        }
    }

    fn get_or_load_thumbnail(&mut self, ctx: &egui::Context, path: &str) -> Option<&TextureHandle> {
        if !self.thumbnails.contains_key(path) {
            if storage::is_image_path(path) {
                let tex = load_downscaled_thumbnail(ctx, path);
                self.thumbnails.insert(path.to_string(), tex);
            } else {
                // Video: check disk cache first; otherwise extract asynchronously off the UI thread.
                let cached = cache_path_for(path);
                if cached.is_file() {
                    let tex = load_downscaled_thumbnail(ctx, &cached.to_string_lossy());
                    self.thumbnails.insert(path.to_string(), tex);
                } else {
                    self.thumb_worker.request(path);
                    return None;
                }
            }
        }
        self.thumbnails.get(path).and_then(|o| o.as_ref())
    }

    fn draw_background(&mut self, ctx: &egui::Context) {
        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(LayerId::background());
        painter.rect_filled(screen, CornerRadius::ZERO, BG_COLOR);

        let focused = ctx.input(|i| i.focused);
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let t = ctx.input(|i| i.time) as f32;

        // Clean minimalist background: subtle drifting white ambient glow behind the dot-matrix eye
        let glow_center = Pos2::new(
            screen.left() + screen.width() * (0.76 + (t * 0.14).sin() * 0.08),
            screen.top() + screen.height() * (0.18 + (t * 0.10).cos() * 0.06),
        );
        let glow_w = screen.width().max(720.0) * 0.78;
        let glow_h = screen.height().max(480.0) * 0.56;
        let glow_alpha = (12.0 + (t * 0.25).sin() * 2.0).round() as u8; // strictly 10..14

        painter.image(
            self.glow_tex.id(),
            Rect::from_center_size(glow_center, Vec2::new(glow_w, glow_h)),
            UV_FULL,
            Color32::from_rgba_unmultiplied(255, 255, 255, glow_alpha),
        );

        let center_x = screen.right() - 190.0;
        let center_y = screen.top() + 150.0;
        let eye_rect = Rect::from_center_size(Pos2::new(center_x, center_y), Vec2::new(400.0, 240.0));

        // When unfocused or minimized: skip rasterization and do NOT request repaint (0.0% UI CPU).
        if !focused || minimized {
            if !minimized {
                painter.image(self.eye_tex.id(), eye_rect, UV_FULL, Color32::WHITE);
            }
            return;
        }

        // Smooth cursor tracking clamped naturally inside the iris
        let target_look = if let Some(hover) = ctx.input(|i| i.pointer.hover_pos()) {
            let delta = hover - Pos2::new(center_x, center_y);
            Vec2::new(
                (delta.x * 0.06).clamp(-24.0, 24.0),
                (delta.y * 0.05).clamp(-12.0, 12.0),
            )
        } else {
            Vec2::ZERO
        };
        let dt = ctx.input(|i| i.stable_dt).min(0.05);
        self.eye_look += (target_look - self.eye_look) * (8.0 * dt).min(1.0);

        // Click-triggered & natural random blinking (220ms parabola)
        if ctx.input(|i| i.pointer.any_click()) {
            self.blink_timer = 0.22;
        }
        self.next_natural_blink -= dt;
        if self.next_natural_blink <= 0.0 {
            self.blink_timer = 0.22;
            // Simple LCG pseudo-random in [4.0, 8.0] seconds
            self.rng_state = self
                .rng_state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let unit = ((self.rng_state >> 32) as f32) / (u32::MAX as f32);
            self.next_natural_blink = 4.0 + unit * 4.0;
        }

        let blinking = self.blink_timer > 0.0;
        let eye_height_scale = if blinking {
            self.blink_timer = (self.blink_timer - dt).max(0.0);
            let blink_progress = (0.22 - self.blink_timer) / 0.22;
            let blink_factor =
                (1.0 - (4.0 * (blink_progress - 0.5).powi(2)).clamp(0.0, 1.0)).powf(1.5);
            1.0 - blink_factor
        } else {
            1.0
        };

        // Cap CPU rasterization to 50ms (~20 FPS) while idle, bumping to 20ms during active blinks.
        let interval = if blinking {
            Duration::from_millis(20)
        } else {
            Duration::from_millis(50)
        };

        if self.eye_last_raster.elapsed() >= interval {
            self.rasterize_dot_eye(t * 0.7, eye_height_scale);
            self.eye_tex.set(
                egui::ColorImage {
                    size: [EYE_TEX_W, EYE_TEX_H],
                    pixels: self.eye_pixels.clone(),
                },
                TextureOptions::LINEAR,
            );
            self.eye_last_raster = Instant::now();
        }

        painter.image(self.eye_tex.id(), eye_rect, UV_FULL, Color32::WHITE);
        ctx.request_repaint_after(interval);
    }

    /// Rasterizes the animated cursor-tracking dot-matrix eye into the pre-allocated 160x96 buffer.
    fn rasterize_dot_eye(&mut self, t_eye: f32, eye_height_scale: f32) {
        self.eye_pixels.fill(Color32::TRANSPARENT);

        let eye_ry = 72.0 * eye_height_scale.max(0.05);
        let pupil_visible = smoothstep(0.15, 0.35, eye_height_scale);
        let scale_x = 400.0 / EYE_TEX_W as f32;
        let scale_y = 240.0 / EYE_TEX_H as f32;
        let cell = 3_usize;

        let mut gy = 1_usize;
        while gy + 1 < EYE_TEX_H {
            let mut gx = 1_usize;
            while gx + 1 < EYE_TEX_W {
                let dx = (gx as f32 - EYE_TEX_W as f32 * 0.5) * scale_x;
                let dy = (gy as f32 - EYE_TEX_H as f32 * 0.5) * scale_y;

                // Smooth domain warping
                let wx = dx + (dy * 0.025 + t_eye).sin() * 12.0;
                let wy = dy + (dx * 0.020 - t_eye * 0.85).cos() * 9.0;

                // Subtle 0.25x parallax shift on the outer eye/iris toward cursor
                let ex = wx - self.eye_look.x * 0.25;
                let ey = wy - self.eye_look.y * 0.25;
                let eye_r = ((ex / 145.0).powi(2) + (ey / eye_ry).powi(2)).sqrt();

                // Full offset applied directly to pupil center (fades out cleanly when eye closes)
                let px = wx - self.eye_look.x;
                let py = wy - self.eye_look.y;
                let pupil_r =
                    ((px / 46.0).powi(2) + (py / (38.0 * eye_height_scale.max(0.12))).powi(2))
                        .sqrt();

                let pupil_mask = if eye_height_scale < 0.15 {
                    0.55 // faint horizontal slit where eyelids meet
                } else {
                    smoothstep(0.55, 1.15, pupil_r) * pupil_visible + 0.55 * (1.0 - pupil_visible)
                };
                let outer_mask = (1.0 - eye_r).clamp(0.0, 1.0).powf(1.8);
                let wave = 0.78 + 0.22 * (eye_r * 9.0 - t_eye * 1.4).sin();

                let intensity = (pupil_mask * outer_mask * wave).clamp(0.0, 1.0);
                if intensity >= 0.06 {
                    let radius = 0.35 + intensity * 0.95 * (0.55 + 0.45 * eye_height_scale);
                    let peak_alpha = intensity * 195.0 * (0.65 + 0.35 * eye_height_scale);
                    for oy in -1_isize..=1 {
                        for ox in -1_isize..=1 {
                            let d = ((ox * ox + oy * oy) as f32).sqrt();
                            let cov = (radius + 0.5 - d).clamp(0.0, 1.0);
                            if cov > 0.0 {
                                let ix = (gx as isize + ox) as usize;
                                let iy = (gy as isize + oy) as usize;
                                let idx = iy * EYE_TEX_W + ix;
                                let a = (peak_alpha * cov).round().clamp(0.0, 255.0) as u8;
                                if a > self.eye_pixels[idx].a() {
                                    self.eye_pixels[idx] =
                                        Color32::from_rgba_unmultiplied(255, 255, 255, a);
                                }
                            }
                        }
                    }
                }

                gx += cell;
            }
            gy += cell;
        }
    }

    fn draw_titlebar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("luma_titlebar")
            .exact_height(52.0)
            .frame(
                egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(Margin {
                    left: 14,
                    right: 12,
                    top: 10,
                    bottom: 10,
                }),
            )
            .show(ctx, |ui| {
                let bar_rect = ui.max_rect();
                self.topbar_bottom = bar_rect.bottom();
                ui.horizontal_centered(|ui| {
                    // Sleek pill-shaped search input
                    let search_border = if self.search_focused {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 56) // ~0.22
                    } else {
                        BORDER_SUBTLE
                    };
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(18, 18, 22, 217)) // ~0.85
                        .stroke(Stroke::new(1.0_f32, search_border))
                        .corner_radius(CornerRadius::same(18))
                        .inner_margin(Margin::symmetric(14, 7))
                        .show(ui, |ui| {
                            let search_edit = egui::TextEdit::singleline(&mut self.search)
                                .frame(false)
                                .hint_text(
                                    RichText::new("Search wallpapers...")
                                        .color(TEXT_MUTED)
                                        .font(regular(13.0)),
                                )
                                .desired_width(220.0)
                                .font(regular(13.0));
                            let resp = ui.add(search_edit);
                            self.search_focused = resp.has_focus();
                        });

                    // Drag area fills empty space (keeps right controls completely unclipped)
                    let avail = (ui.available_width() - 365.0).max(8.0);
                    let (_, drag_resp) =
                        ui.allocate_exact_size(Vec2::new(avail, 30.0), Sense::drag());
                    if drag_resp.drag_started() {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        // Phosphor window controls (× □ —)
                        let close_r = window_icon_btn(ui, "win_close");
                        ui.painter().text(
                            close_r.rect.center(),
                            egui::Align2::CENTER_CENTER,
                            phosphor::X,
                            regular(14.0),
                            if close_r.hovered() { Color32::WHITE } else { TEXT_MUTED },
                        );
                        if close_r.clicked() {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }

                        let max_r = window_icon_btn(ui, "win_max");
                        ui.painter().text(
                            max_r.rect.center(),
                            egui::Align2::CENTER_CENTER,
                            phosphor::SQUARE,
                            regular(12.5),
                            if max_r.hovered() { Color32::WHITE } else { TEXT_MUTED },
                        );
                        if max_r.clicked() {
                            self.maximized = !self.maximized;
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(self.maximized));
                        }

                        let min_r = window_icon_btn(ui, "win_min");
                        ui.painter().text(
                            min_r.rect.center(),
                            egui::Align2::CENTER_CENTER,
                            phosphor::MINUS,
                            regular(14.0),
                            if min_r.hovered() { Color32::WHITE } else { TEXT_MUTED },
                        );
                        if min_r.clicked() {
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                        }

                        // Subtle 1px x 18px vertical hairline separator with 12px breathing room
                        ui.add_space(10.0);
                        let (sep_r, _) = ui.allocate_exact_size(Vec2::new(1.0, 18.0), Sense::hover());
                        ui.painter().rect_filled(
                            sep_r,
                            CornerRadius::ZERO,
                            Color32::from_rgba_unmultiplied(255, 255, 255, 26),
                        );
                        ui.add_space(10.0);

                        // + Add Wallpaper button
                        let add_btn = egui::Button::new(
                            RichText::new("+ Add Wallpaper").font(semibold(13.0)).color(Color32::BLACK),
                        )
                        .fill(Color32::WHITE)
                        .corner_radius(CornerRadius::same(14))
                        .min_size(Vec2::new(124.0, 28.0));
                        if ui.add(add_btn).clicked() {
                            self.open_file_dialog();
                        }

                        ui.add_space(4.0);

                        // Multi-monitor selector pill (shown only when >1 display detected)
                        if self.displays.len() > 1 {
                            let selected_label = match self.config.target_display {
                                None => "All Displays".to_string(),
                                Some(id) => self
                                    .displays
                                    .iter()
                                    .find(|d| d.id == id)
                                    .map(|d| d.name.clone())
                                    .unwrap_or_else(|| "All Displays".to_string()),
                            };
                            egui::ComboBox::from_id_salt("display_select")
                                .selected_text(
                                    RichText::new(selected_label)
                                        .font(regular(12.0))
                                        .color(TEXT_PRIMARY),
                                )
                                .width(138.0)
                                .show_ui(ui, |ui| {
                                    let mut changed_to: Option<Option<usize>> = None;
                                    if ui
                                        .selectable_label(
                                            self.config.target_display.is_none(),
                                            "All Displays",
                                        )
                                        .clicked()
                                    {
                                        changed_to = Some(None);
                                    }
                                    for d in &self.displays {
                                        if ui
                                            .selectable_label(
                                                self.config.target_display == Some(d.id),
                                                &d.name,
                                            )
                                            .clicked()
                                        {
                                            changed_to = Some(Some(d.id));
                                        }
                                    }
                                    if let Some(target) = changed_to {
                                        self.config.target_display = target;
                                        let _ = storage::save_config(&self.config);
                                        let _ = ipc_client::send_command(
                                            &EngineCommand::SetDisplay(target),
                                        );
                                    }
                                });
                            ui.add_space(6.0);
                        }

                        // Engine status / Play-Pause pill (Phosphor PLAY / PAUSE)
                        if self.engine_running {
                            let (glyph, label) = if self.is_paused {
                                (phosphor::PLAY, "Resume")
                            } else {
                                (phosphor::PAUSE, "Pause")
                            };
                            let (pill_rect, pill_resp) =
                                ui.allocate_exact_size(Vec2::new(84.0, 28.0), Sense::click());
                            ui.painter().rect_filled(
                                pill_rect,
                                CornerRadius::same(14),
                                if pill_resp.hovered() {
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 26)
                                } else {
                                    Color32::from_rgba_unmultiplied(20, 20, 24, 210)
                                },
                            );
                            ui.painter().rect_stroke(
                                pill_rect,
                                CornerRadius::same(14),
                                Stroke::new(1.0_f32, BORDER_SUBTLE),
                                StrokeKind::Inside,
                            );
                            ui.painter().text(
                                pill_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                format!("{glyph}  {label}"),
                                regular(13.0),
                                TEXT_PRIMARY,
                            );
                            if pill_resp.clicked() {
                                let next = !self.is_paused;
                                let cmd = if next {
                                    EngineCommand::Pause
                                } else {
                                    EngineCommand::Resume
                                };
                                if ipc_client::send_command(&cmd).is_ok() {
                                    self.is_paused = next;
                                }
                            }
                        } else {
                            let start = egui::Button::new(
                                RichText::new("Start Engine").font(regular(13.0)).color(TEXT_PRIMARY),
                            )
                            .fill(Color32::from_rgba_unmultiplied(20, 20, 24, 210))
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(14))
                            .min_size(Vec2::new(96.0, 28.0));
                            if ui.add(start).clicked() {
                                let _ = ipc_client::spawn_engine();
                                std::thread::sleep(Duration::from_millis(150));
                                self.engine_running = ipc_client::is_engine_running();
                            }
                        }
                    });
                });

                if ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary)) {
                    if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
                        if bar_rect.contains(pos) {
                            self.maximized = !self.maximized;
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(self.maximized));
                        }
                    }
                }
            });
    }

    fn draw_navbar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("luma_dock")
            .resizable(false)
            .exact_width(64.0)
            .frame(egui::Frame::new().fill(DOCK_BG).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                let dock_rect = ui.max_rect();
                // Single ultra-subtle right hairline separator
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        Pos2::new(dock_rect.right() - 1.0, dock_rect.top()),
                        Pos2::new(dock_rect.right(), dock_rect.bottom()),
                    ),
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 13), // ~0.05
                );

                // Top: minimalist vector Luma logo (no text)
                let logo_center = Pos2::new(dock_rect.center().x, dock_rect.top() + 26.0);
                icons::draw_luma_logo(ui.painter(), logo_center, 12.0, Color32::WHITE, DOCK_BG);

                let btn_size = 40.0_f32;
                let btn_x = dock_rect.center().x - btn_size * 0.5;

                let lib_rect = Rect::from_min_size(Pos2::new(btn_x, dock_rect.top() + 64.0), Vec2::splat(btn_size));
                let disc_rect = Rect::from_min_size(Pos2::new(btn_x, dock_rect.top() + 114.0), Vec2::splat(btn_size));
                let set_rect = Rect::from_min_size(Pos2::new(btn_x, dock_rect.bottom() - 52.0), Vec2::splat(btn_size));

                let target_y = match self.tab {
                    Tab::Library => lib_rect.top(),
                    Tab::Discover => disc_rect.top(),
                    Tab::Settings => set_rect.top(),
                };
                let anim_y = ctx.animate_value_with_time(Id::new("nav_ind_y"), target_y, 0.22);

                // Borderless translucent rounded active fill
                let pill_rect = Rect::from_min_size(Pos2::new(btn_x, anim_y), Vec2::splat(btn_size));
                ui.painter().rect_filled(
                    pill_rect,
                    CornerRadius::same(10),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 20), // ~0.08
                );

                let lib_resp = ui.interact(lib_rect, Id::new("nav_lib"), Sense::click()).on_hover_text("Library");
                let lib_col = if self.tab == Tab::Library {
                    Color32::WHITE
                } else if lib_resp.hovered() {
                    Color32::from_rgb(212, 212, 216) // #D4D4D8
                } else {
                    Color32::from_rgb(113, 113, 122) // #71717A
                };
                ui.painter().text(
                    lib_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    phosphor::SQUARES_FOUR,
                    regular(20.0),
                    lib_col,
                );
                if lib_resp.clicked() {
                    self.switch_tab(Tab::Library);
                }

                let disc_resp = ui.interact(disc_rect, Id::new("nav_disc"), Sense::click()).on_hover_text("Discover");
                let disc_col = if self.tab == Tab::Discover {
                    Color32::WHITE
                } else if disc_resp.hovered() {
                    Color32::from_rgb(212, 212, 216)
                } else {
                    Color32::from_rgb(113, 113, 122)
                };
                ui.painter().text(
                    disc_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    phosphor::COMPASS,
                    regular(20.0),
                    disc_col,
                );
                if disc_resp.clicked() {
                    self.switch_tab(Tab::Discover);
                }

                let set_resp = ui.interact(set_rect, Id::new("nav_set"), Sense::click()).on_hover_text("Settings");
                let set_col = if self.tab == Tab::Settings {
                    Color32::WHITE
                } else if set_resp.hovered() {
                    Color32::from_rgb(212, 212, 216)
                } else {
                    Color32::from_rgb(113, 113, 122)
                };
                ui.painter().text(
                    set_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    phosphor::GEAR_SIX,
                    regular(20.0),
                    set_col,
                );
                if set_resp.clicked() {
                    self.switch_tab(Tab::Settings);
                }
            });
    }

    fn draw_library(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        heading_label(ui, "Library", 20.0);
        ui.label(
            RichText::new("Optical shaders, static images, and hardware-decoded videos")
                .font(regular(12.0))
                .color(TEXT_MUTED),
        );
        ui.add_space(16.0);

        section_header(ui, "Built-in Shaders");
        ui.add_space(8.0);

        let active_shader = match &self.config.wallpaper {
            WallpaperConfig::Shader(s) => Some(s.kind),
            _ => None,
        };

        let gap = 16.0_f32;
        let avail_w = ui.available_width();
        let cols: usize = if avail_w > 1180.0 {
            4
        } else if avail_w > 640.0 {
            3
        } else {
            2
        };
        let card_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);
        let preview_h = card_w * (9.0 / 16.0);
        let card_h = preview_h + 52.0;

        let fluted_cfg = self.fluted_draft.clone();
        let frosted_cfg = self.frosted_draft.clone();

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(gap);
            if let Some(action) = draw_shader_card(
                ui,
                &self.glow_tex,
                card_w,
                preview_h,
                card_h,
                "Fluted Light",
                "Quantized optical glass ribs",
                &fluted_cfg,
                active_shader == Some(ShaderKind::FlutedLight),
                self.customize_open == Some(ShaderKind::FlutedLight),
            ) {
                match action {
                    CardAction::Apply => self.apply_shader_now(fluted_cfg),
                    CardAction::Customize => {
                        self.last_customized_kind = ShaderKind::FlutedLight;
                        self.customize_open = Some(ShaderKind::FlutedLight);
                    }
                }
            }
            if let Some(action) = draw_shader_card(
                ui,
                &self.glow_tex,
                card_w,
                preview_h,
                card_h,
                "Frosted Glass",
                "Diffused light orbs + grain",
                &frosted_cfg,
                active_shader == Some(ShaderKind::FrostedGlass),
                self.customize_open == Some(ShaderKind::FrostedGlass),
            ) {
                match action {
                    CardAction::Apply => self.apply_shader_now(frosted_cfg),
                    CardAction::Customize => {
                        self.last_customized_kind = ShaderKind::FrostedGlass;
                        self.customize_open = Some(ShaderKind::FrostedGlass);
                    }
                }
            }
        });

        ui.add_space(22.0);
        section_header(ui, "Your Media");
        ui.add_space(8.0);

        let query = self.search.trim().to_lowercase();
        let items: Vec<LibraryItem> = self
            .library
            .iter()
            .filter(|i| query.is_empty() || i.title.to_lowercase().contains(&query))
            .cloned()
            .collect();

        if items.is_empty() {
            egui::Frame::new()
                .fill(CARD_BG)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::symmetric(24, 36))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No local wallpapers yet").size(14.0).color(TEXT_PRIMARY));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Drag & drop an MP4, WebM, MKV, MOV, PNG, JPG, or WebP file here.")
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                    });
                });
            return;
        }

        let active_path: Option<String> = match &self.config.wallpaper {
            WallpaperConfig::Video { path } | WallpaperConfig::Image { path } => Some(path.clone()),
            _ => None,
        };

        let mut to_apply: Option<String> = None;
        let mut to_delete: Option<String> = None;

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(gap);
            for item in items {
                let is_active = active_path
                    .as_deref()
                    .map(|p| p.eq_ignore_ascii_case(&item.path))
                    .unwrap_or(false);
                let is_img = storage::is_image_path(&item.path);
                let tex = self.get_or_load_thumbnail(ctx, &item.path).cloned();

                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());

                let border = if is_active {
                    Stroke::new(1.0_f32, BORDER_ACTIVE)
                } else if resp.hovered() {
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 42))
                } else {
                    Stroke::new(1.0_f32, BORDER_SUBTLE)
                };

                ui.painter().rect_filled(rect, CornerRadius::same(16), CARD_BG);
                let preview = Rect::from_min_size(rect.min, Vec2::new(card_w, preview_h));
                paint_card_thumbnail(ui, tex.as_ref(), preview, false);

                if is_active {
                    draw_active_badge(ui.painter(), preview.min + Vec2::splat(10.0));
                }

                // Hover delete button (Phosphor TRASH)
                let del_rect = Rect::from_min_size(
                    Pos2::new(preview.right() - 36.0, preview.top() + 10.0),
                    Vec2::splat(26.0),
                );
                let del_resp = ui.interact(del_rect, Id::new(&item.id).with("del"), Sense::click());
                if resp.hovered() || del_resp.hovered() {
                    ui.painter().circle_filled(
                        del_rect.center(),
                        13.0,
                        Color32::from_rgba_unmultiplied(0, 0, 0, 195),
                    );
                    ui.painter().text(
                        del_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        phosphor::TRASH,
                        regular(14.0),
                        if del_resp.hovered() { Color32::WHITE } else { TEXT_PRIMARY },
                    );
                }

                ui.painter().text(
                    Pos2::new(rect.left() + 14.0, preview.bottom() + 18.0),
                    egui::Align2::LEFT_CENTER,
                    &item.title,
                    egui::FontId::proportional(13.0),
                    TEXT_PRIMARY,
                );
                ui.painter().text(
                    Pos2::new(rect.left() + 14.0, preview.bottom() + 36.0),
                    egui::Align2::LEFT_CENTER,
                    if is_img { "Image" } else { "Video" },
                    egui::FontId::proportional(11.0),
                    TEXT_MUTED,
                );

                ui.painter().rect_stroke(rect, CornerRadius::same(16), border, StrokeKind::Inside);

                if del_resp.clicked() {
                    to_delete = Some(item.id);
                } else if resp.clicked() {
                    to_apply = Some(item.path);
                }
            }
        });

        if let Some(id) = to_delete {
            self.remove_library_item(&id);
        } else if let Some(path) = to_apply {
            self.apply_wallpaper_path(path);
        }
    }

    fn draw_discover(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                heading_label(ui, "Discover", 20.0);
                ui.label(
                    RichText::new("GitHub-backed wallpapers downloaded to %APPDATA%\\Luma\\downloads")
                        .font(regular(12.0))
                        .color(TEXT_MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let refresh = egui::Button::new(
                    RichText::new(format!("{}  Refresh", phosphor::ARROWS_CLOCKWISE))
                        .font(regular(12.5))
                        .color(TEXT_PRIMARY),
                )
                .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 14))
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(14))
                .min_size(Vec2::new(88.0, 28.0));
                if ui.add(refresh).clicked() && !self.discover_loading {
                    self.discover_loading = true;
                    self.discover_error = None;
                    self.discover_previews.clear();
                    self.discover_worker.fetch_catalog();
                }
            });
        });

        ui.add_space(16.0);

        if self.discover_loading {
            ui.label(RichText::new("Loading catalog...").font(regular(13.0)).color(TEXT_MUTED));
            return;
        }

        if let Some(ref err) = self.discover_error {
            let err_text = err.clone();
            egui::Frame::new()
                .fill(CARD_BG)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.label(RichText::new(err_text).font(regular(13.0)).color(TEXT_PRIMARY));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Check your connection or try again later.")
                            .font(regular(11.5))
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(12.0);
                    let retry = egui::Button::new(
                        RichText::new("Retry").font(medium(12.5)).color(TEXT_PRIMARY),
                    )
                    .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 16))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(12))
                    .min_size(Vec2::new(76.0, 28.0));
                    if ui.add(retry).clicked() && !self.discover_loading {
                        self.discover_loading = true;
                        self.discover_error = None;
                        self.discover_previews.clear();
                        self.discover_worker.fetch_catalog();
                    }
                });
            return;
        }

        let query = self.search.trim().to_lowercase();
        let entries: Vec<DiscoverEntry> = self
            .discover_entries
            .iter()
            .filter(|e| query.is_empty() || e.title.to_lowercase().contains(&query))
            .cloned()
            .collect();

        if entries.is_empty() {
            egui::Frame::new()
                .fill(CARD_BG)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.label(RichText::new("No wallpapers found in catalog.").font(regular(13.0)).color(TEXT_MUTED));
                });
            return;
        }

        let gap = 16.0_f32;
        let avail_w = ui.available_width();
        let cols: usize = if avail_w > 1180.0 {
            4
        } else if avail_w > 640.0 {
            3
        } else {
            2
        };
        let card_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);
        let preview_h = card_w * (9.0 / 16.0);
        let card_h = preview_h + 52.0;

        let mut clicked_entry: Option<DiscoverEntry> = None;

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(gap);
            for entry in entries {
                let is_downloading = self.discover_downloading.as_deref() == Some(&entry.id);
                let local_file = local_download_path(&entry.filename).filter(|p| p.is_file());
                let is_downloaded = local_file.is_some();

                // Prefer the fetched remote preview; fall back to local downloaded file if available.
                let tex = self.discover_previews.get(&entry.id).cloned().or_else(|| {
                    local_file
                        .as_ref()
                        .and_then(|p| self.get_or_load_thumbnail(ctx, &p.to_string_lossy()).cloned())
                });
                let is_fetching_thumb = tex.is_none() && entry.thumb_url.is_some();

                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                let preview = Rect::from_min_size(rect.min, Vec2::new(card_w, preview_h));

                let border = if resp.hovered() {
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 48))
                } else {
                    Stroke::new(1.0_f32, BORDER_SUBTLE)
                };

                ui.painter().rect_filled(rect, CornerRadius::same(16), CARD_BG);
                paint_card_thumbnail(ui, tex.as_ref(), preview, is_fetching_thumb);

                // Video / Image badge
                let badge_label = if is_downloading {
                    "Downloading..."
                } else if is_downloaded {
                    "Downloaded"
                } else if entry.is_video {
                    "Video"
                } else {
                    "Image"
                };
                let badge_w = if is_downloading { 88.0 } else if is_downloaded { 76.0 } else { 48.0 };
                let badge = Rect::from_min_size(preview.min + Vec2::splat(10.0), Vec2::new(badge_w, 21.0));
                ui.painter().rect_filled(badge, CornerRadius::same(10), Color32::from_rgba_unmultiplied(12, 12, 15, 190));
                ui.painter().rect_stroke(
                    badge,
                    CornerRadius::same(10),
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 32)),
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    badge.center(),
                    egui::Align2::CENTER_CENTER,
                    badge_label,
                    medium(10.5),
                    TEXT_PRIMARY,
                );

                ui.painter().text(
                    Pos2::new(rect.left() + 14.0, preview.bottom() + 18.0),
                    egui::Align2::LEFT_CENTER,
                    &entry.title,
                    semibold(13.0),
                    TEXT_PRIMARY,
                );
                ui.painter().text(
                    Pos2::new(rect.left() + 14.0, preview.bottom() + 36.0),
                    egui::Align2::LEFT_CENTER,
                    if is_downloaded { "Click to apply" } else { "Click to download" },
                    regular(11.5),
                    TEXT_MUTED,
                );

                ui.painter().rect_stroke(rect, CornerRadius::same(16), border, StrokeKind::Inside);

                if resp.clicked() && !is_downloading {
                    clicked_entry = Some(entry);
                }
            }
        });

        let _ = ctx;
        if let Some(entry) = clicked_entry {
            if let Some(existing) = local_download_path(&entry.filename).filter(|p| p.is_file()) {
                let p = existing.to_string_lossy().to_string();
                self.add_local_path(p.clone());
                self.apply_wallpaper_path(p);
                self.notify(format!("Applied \"{}\"", entry.title));
            } else {
                self.discover_downloading = Some(entry.id.clone());
                self.discover_worker.download(entry);
            }
        }
    }

    fn draw_settings(&mut self, ui: &mut egui::Ui) {
        heading_label(ui, "Settings", 20.0);
        ui.label(
            RichText::new("Saved in %APPDATA%\\Luma\\config.json")
                .font(regular(12.0))
                .color(TEXT_MUTED),
        );
        ui.add_space(16.0);

        egui::Frame::new()
            .fill(CARD_BG)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::symmetric(20, 4))
            .show(ui, |ui| {
                // Row 1: Background Engine status pill
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Background Engine").size(13.5).color(TEXT_PRIMARY));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Native D3D11 daemon (Luma.exe --engine)")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if !self.engine_running {
                            "Stopped"
                        } else if self.is_paused {
                            "Paused"
                        } else {
                            "Running"
                        };
                        let pill = egui::Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(12, 12, 15, 184))
                            .stroke(Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(255, 255, 255, 36), // ~0.14
                            ))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(10, 4));
                        pill.show(ui, |ui| {
                            ui.label(RichText::new(label).font(medium(11.0)).color(TEXT_PRIMARY));
                        });
                    });
                });
                ui.add_space(14.0);

                draw_hairline_divider(ui);

                // Row 2: Start with Windows
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Start with Windows").size(13.5).color(TEXT_PRIMARY));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Launch Luma.exe --engine on sign-in")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if draw_toggle_switch(ui, "sw_autostart", &mut self.config.start_with_windows) {
                            if let Err(e) = storage::set_windows_autostart(self.config.start_with_windows) {
                                self.notify(e);
                            }
                            let _ = storage::save_config(&self.config);
                        }
                    });
                });
                ui.add_space(14.0);

                draw_hairline_divider(ui);

                // Row 3: Auto-pause when covered
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Auto-pause when covered").size(13.5).color(TEXT_PRIMARY));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Pause rendering when a fullscreen/maximized window is active")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if draw_toggle_switch(ui, "sw_autopause", &mut self.config.auto_pause) {
                            let _ = storage::save_config(&self.config);
                        }
                    });
                });
                ui.add_space(14.0);

                draw_hairline_divider(ui);

                // Row 4: Video Audio (Mute toggle + smooth reveal Volume slider)
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Video Audio").size(13.5).color(TEXT_PRIMARY));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Mute custom video wallpapers (zero WASAPI overhead when muted)")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if draw_toggle_switch(ui, "sw_video_muted", &mut self.config.video_muted) {
                            self.pending_audio_send = Some((
                                self.config.video_muted,
                                self.config.video_volume,
                                Instant::now(),
                            ));
                        }
                    });
                });

                if !self.config.video_muted {
                    ui.add_space(10.0);
                    let pct_text = format!("{:.0}%", self.config.video_volume * 100.0);
                    if draw_minimal_slider(
                        ui,
                        "Volume",
                        &pct_text,
                        &mut self.config.video_volume,
                        0.0..=1.0,
                    ) {
                        self.pending_audio_send = Some((
                            self.config.video_muted,
                            self.config.video_volume,
                            Instant::now() + Duration::from_millis(30),
                        ));
                    }
                }
                ui.add_space(14.0);
            });
    }

    fn draw_shader_customizer(&mut self, ctx: &egui::Context) {
        let target = if self.customize_open.is_some() { 1.0 } else { 0.0 };
        let t_raw = ctx.animate_value_with_time(Id::new("drawer_slide_t"), target, 0.20);
        if t_raw <= 0.01 {
            return;
        }
        // Smooth cubic ease-out
        let t = 1.0 - (1.0 - t_raw).powi(3);
        let alpha = (t * 255.0).round() as u8;

        let screen = ctx.screen_rect();
        let top_y = self.topbar_bottom + 8.0;
        let margin = 12.0_f32;
        let scrim_rect = Rect::from_min_max(Pos2::new(screen.left(), self.topbar_bottom), screen.max);

        // Dark backdrop scrim covering ONLY the content area below the topbar
        let scrim_resp = egui::Area::new(Id::new("drawer_scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(scrim_rect.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(scrim_rect.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(5, 5, 8, (140.0 * t).round() as u8),
                );
                resp
            })
            .inner;

        if scrim_resp.clicked() {
            self.customize_open = None;
        }

        let kind = self.customize_open.unwrap_or(self.last_customized_kind);
        let title = match kind {
            ShaderKind::FlutedLight => "Fluted Light",
            ShaderKind::FrostedGlass => "Frosted Glass",
        };

        let drawer_w = 320.0_f32;
        let drawer_h = (screen.bottom() - top_y - margin).max(200.0);
        let slide_x = screen.right() - (drawer_w + margin) * t;
        let drawer_pos = Pos2::new(slide_x, top_y);

        let mut close_clicked = false;
        let mut updated_cfg: Option<ShaderConfig> = None;

        egui::Area::new(Id::new("shader_drawer_area"))
            .order(egui::Order::Foreground)
            .fixed_pos(drawer_pos)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(14, 14, 17, (245.0 * t).round() as u8))
                    .stroke(Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(255, 255, 255, (28.0 * t).round() as u8),
                    ))
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(drawer_w - 36.0, drawer_h - 36.0));
                        ui.set_max_width(drawer_w - 36.0);

                        // Header
                        ui.horizontal(|ui| {
                            heading_label(ui, title, 15.0);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (c_rect, c_resp) =
                                    ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                                ui.painter().circle_filled(
                                    c_rect.center(),
                                    13.0,
                                    if c_resp.hovered() {
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 36)
                                    } else {
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 16)
                                    },
                                );
                                ui.painter().text(
                                    c_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    phosphor::X,
                                    regular(13.0),
                                    Color32::from_rgba_unmultiplied(244, 244, 246, alpha),
                                );
                                if c_resp.clicked() {
                                    close_clicked = true;
                                }
                            });
                        });

                        ui.add_space(10.0);

                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                            // 12px right inner padding so the scrollbar never overlaps numeric readouts/color cards
                            egui::Frame::new()
                                .inner_margin(Margin {
                                    left: 0,
                                    right: 12,
                                    top: 0,
                                    bottom: 4,
                                })
                                .show(ui, |ui| {
                            let (cfg, hex1, hex2) = match kind {
                                ShaderKind::FlutedLight => (
                                    &mut self.fluted_draft,
                                    &mut self.fluted_hex1,
                                    &mut self.fluted_hex2,
                                ),
                                ShaderKind::FrostedGlass => (
                                    &mut self.frosted_draft,
                                    &mut self.frosted_hex1,
                                    &mut self.frosted_hex2,
                                ),
                            };

                            let mut changed = false;

                            // Presets (sleek dark rounded pill chips with active state highlight)
                            section_header(ui, "Presets");
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                                for preset in PRESETS {
                                    let is_selected = colors_match(cfg.color1, preset.color1)
                                        && colors_match(cfg.color2, preset.color2);
                                    if draw_preset_chip(ui, preset.name, preset.color1, is_selected)
                                    {
                                        cfg.color1 = preset.color1;
                                        cfg.color2 = preset.color2;
                                        *hex1 = rgb_to_hex(cfg.color1);
                                        *hex2 = rgb_to_hex(cfg.color2);
                                        changed = true;
                                    }
                                }
                            });

                            ui.add_space(12.0);

                            // Custom minimalist sliders (thin 4px track, white fill, 6px thumb)
                            let speed_val_text = format!("{:.1}x", cfg.speed);
                            changed |= draw_minimal_slider(
                                ui,
                                "Speed",
                                &speed_val_text,
                                &mut cfg.speed,
                                0.1..=3.0,
                            );

                            ui.add_space(10.0);

                            let (range, label) = match kind {
                                ShaderKind::FlutedLight => (60.0..=200.0, "Rib Density"),
                                ShaderKind::FrostedGlass => (20.0..=160.0, "Blur Spread"),
                            };
                            let density_val_text = format!("{:.0}", cfg.density);
                            changed |= draw_minimal_slider(
                                ui,
                                label,
                                &density_val_text,
                                &mut cfg.density,
                                range,
                            );

                            ui.add_space(12.0);

                            if show_color_picker(ui, "Color 1", &mut cfg.color1, hex1) {
                                changed = true;
                            }
                            ui.add_space(8.0);
                            if show_color_picker(ui, "Color 2", &mut cfg.color2, hex2) {
                                changed = true;
                            }

                            if changed {
                                updated_cfg = Some(cfg.clone());
                            }
                                });
                        });
                    });
            });

        if let Some(cfg) = updated_cfg {
            self.schedule_shader_update(cfg);
        }
        if close_clicked {
            self.customize_open = None;
        }
    }
}

impl eframe::App for LumaApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.last_status_poll.elapsed() >= Duration::from_secs(3) {
            self.engine_running = ipc_client::is_engine_running();
            self.last_status_poll = Instant::now();
        }

        // Poll background video thumbnail extractions
        for (video_path, saved_path) in self.thumb_worker.poll_completed() {
            let tex = saved_path
                .and_then(|p| load_downscaled_thumbnail(ctx, &p.to_string_lossy()));
            self.thumbnails.insert(video_path, tex);
        }

        // Poll GitHub Discover worker events
        for ev in self.discover_worker.poll() {
            match ev {
                DiscoverEvent::CatalogLoaded(Ok(entries)) => {
                    self.discover_loading = false;
                    self.discover_error = None;
                    for entry in &entries {
                        if let Some(ref url) = entry.thumb_url {
                            self.discover_worker.fetch_preview(entry.id.clone(), url.clone());
                        }
                    }
                    self.discover_entries = entries;
                }
                DiscoverEvent::CatalogLoaded(Err(err)) => {
                    self.discover_loading = false;
                    self.discover_error = Some(err);
                }
                DiscoverEvent::PreviewLoaded {
                    id,
                    rgba,
                    width,
                    height,
                } => {
                    let img = ColorImage::from_rgba_unmultiplied(
                        [width as usize, height as usize],
                        &rgba,
                    );
                    let tex = ctx.load_texture(format!("disc:{id}"), img, TextureOptions::LINEAR);
                    self.discover_previews.insert(id, tex);
                    ctx.request_repaint();
                }
                DiscoverEvent::DownloadFinished { id, title, result } => {
                    if self.discover_downloading.as_deref() == Some(&id) {
                        self.discover_downloading = None;
                    }
                    match result {
                        Ok(path) => {
                            let p = path.to_string_lossy().to_string();
                            self.add_local_path(p.clone());
                            self.apply_wallpaper_path(p);
                            self.notify(format!("Downloaded & applied \"{title}\""));
                        }
                        Err(err) => self.notify(err),
                    }
                }
            }
        }

        self.flush_debounced_shader();

        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            if let Some(path) = file.path {
                self.add_local_path(path.to_string_lossy().to_string());
                self.tab = Tab::Library;
            }
        }

        self.draw_background(ctx);
        self.draw_navbar(ctx);
        self.draw_titlebar(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                    )
                    .show(ui, |ui| match self.tab {
                        Tab::Library => self.draw_library(ctx, ui),
                        Tab::Discover => self.draw_discover(ctx, ui),
                        Tab::Settings => self.draw_settings(ui),
                    });
            });

        self.draw_shader_customizer(ctx);

        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering {
            let screen = ctx.screen_rect();
            let p = ctx.layer_painter(LayerId::new(egui::Order::Foreground, Id::new("drop_ov")));
            p.rect_filled(screen, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(0, 0, 0, 175));
            p.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                "Drop video or image to add wallpaper",
                egui::FontId::proportional(18.0),
                Color32::WHITE,
            );
        }

        if let Some((ref msg, until)) = self.toast {
            if Instant::now() < until {
                let rect = ctx.screen_rect();
                let p = ctx.layer_painter(LayerId::new(egui::Order::Tooltip, Id::new("toast")));
                let box_rect = Rect::from_min_max(
                    Pos2::new(rect.right() - 280.0, rect.bottom() - 54.0),
                    Pos2::new(rect.right() - 18.0, rect.bottom() - 18.0),
                );
                p.rect_filled(box_rect, CornerRadius::same(12), Color32::from_rgb(24, 24, 28));
                p.rect_stroke(
                    box_rect,
                    CornerRadius::same(12),
                    Stroke::new(1.0_f32, BORDER_SUBTLE),
                    StrokeKind::Inside,
                );
                p.text(
                    box_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    msg,
                    egui::FontId::proportional(12.0),
                    TEXT_PRIMARY,
                );
            } else {
                self.toast = None;
            }
        }
    }
}

enum CardAction {
    Apply,
    Customize,
}

fn draw_active_badge(painter: &egui::Painter, top_left: Pos2) {
    let badge = Rect::from_min_size(top_left, Vec2::new(50.0, 21.0));
    painter.rect_filled(
        badge,
        CornerRadius::same(10),
        Color32::from_rgba_unmultiplied(12, 12, 15, 184), // ~0.72
    );
    painter.rect_stroke(
        badge,
        CornerRadius::same(10),
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 36)), // ~0.14
        StrokeKind::Inside,
    );
    painter.text(
        badge.center(),
        egui::Align2::CENTER_CENTER,
        "Active",
        medium(11.0),
        TEXT_PRIMARY,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_shader_card(
    ui: &mut egui::Ui,
    glow_tex: &TextureHandle,
    card_w: f32,
    preview_h: f32,
    card_h: f32,
    title: &str,
    subtitle: &str,
    cfg: &ShaderConfig,
    active: bool,
    drawer_open: bool,
) -> Option<CardAction> {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
    let preview = Rect::from_min_size(rect.min, Vec2::new(card_w, preview_h));

    let border = if active {
        Stroke::new(1.0_f32, BORDER_ACTIVE)
    } else if resp.hovered() {
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 42))
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };

    ui.painter().rect_filled(rect, CornerRadius::same(16), CARD_BG);
    ui.painter().rect_filled(preview, CornerRadius::same(16), CARD_PREVIEW_BG);

    // Clip glow texture cleanly to preview bounds so corners remain pure #050507
    let clip_painter = ui.painter().with_clip_rect(preview);
    let c1 = rgb_to_color32(cfg.color1, 215);
    let c2 = rgb_to_color32(cfg.color2, 195);

    if cfg.kind == ShaderKind::FlutedLight {
        clip_painter.image(
            glow_tex.id(),
            Rect::from_center_size(
                Pos2::new(preview.left() + preview.width() * 0.42, preview.top() + preview.height() * 0.42),
                Vec2::new(card_w * 0.80, preview_h * 0.96),
            ),
            UV_FULL,
            c1,
        );
        clip_painter.image(
            glow_tex.id(),
            Rect::from_center_size(
                Pos2::new(preview.left() + preview.width() * 0.60, preview.top() + preview.height() * 0.58),
                Vec2::new(card_w * 0.72, preview_h * 0.90),
            ),
            UV_FULL,
            c2,
        );

        let corner_r = 16.0_f32;
        let mut x = preview.left();
        while x < preview.right() {
            let x1 = (x + 2.0).min(preview.right());
            let mut y_top = preview.top();
            if x < preview.left() + corner_r {
                let dx = (preview.left() + corner_r) - x;
                y_top = preview.top() + corner_r - (corner_r * corner_r - dx * dx).max(0.0).sqrt();
            } else if x1 > preview.right() - corner_r {
                let dx = x1 - (preview.right() - corner_r);
                y_top = preview.top() + corner_r - (corner_r * corner_r - dx * dx).max(0.0).sqrt();
            }
            if y_top < preview.bottom() {
                clip_painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x, y_top), Pos2::new(x1, preview.bottom())),
                    CornerRadius::ZERO,
                    CARD_PREVIEW_BG,
                );
            }
            x += 3.0;
        }
    } else {
        clip_painter.image(
            glow_tex.id(),
            Rect::from_center_size(
                Pos2::new(preview.left() + preview.width() * 0.36, preview.top() + preview.height() * 0.42),
                Vec2::new(card_w * 0.88, preview_h * 1.24),
            ),
            UV_FULL,
            c1,
        );
        clip_painter.image(
            glow_tex.id(),
            Rect::from_center_size(
                Pos2::new(preview.left() + preview.width() * 0.66, preview.top() + preview.height() * 0.58),
                Vec2::new(card_w * 0.84, preview_h * 1.20),
            ),
            UV_FULL,
            c2,
        );
    }

    if active {
        draw_active_badge(ui.painter(), preview.min + Vec2::splat(10.0));
    }

    // Hover-only shader settings button (smoothly faded in on hover or when drawer is open)
    let gear_rect = Rect::from_min_size(
        Pos2::new(preview.right() - 38.0, preview.top() + 10.0),
        Vec2::splat(28.0),
    );
    let gear_resp = ui.interact(gear_rect, Id::new(title).with("tune"), Sense::click());
    let show_btn = resp.hovered() || gear_resp.hovered() || drawer_open;
    let btn_t = ui.ctx().animate_bool_responsive(Id::new(title).with("tune_vis"), show_btn);
    if btn_t > 0.02 {
        ui.painter().circle_filled(
            gear_rect.center(),
            14.0,
            if gear_resp.hovered() {
                Color32::from_rgba_unmultiplied(30, 30, 36, (230.0 * btn_t).round() as u8)
            } else {
                Color32::from_rgba_unmultiplied(12, 12, 15, (184.0 * btn_t).round() as u8)
            },
        );
        ui.painter().circle_stroke(
            gear_rect.center(),
            14.0,
            Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(255, 255, 255, (22.0 * btn_t).round() as u8),
            ),
        );
        ui.painter().text(
            gear_rect.center(),
            egui::Align2::CENTER_CENTER,
            phosphor::SLIDERS_HORIZONTAL,
            regular(15.0),
            Color32::from_rgba_unmultiplied(255, 255, 255, (240.0 * btn_t).round() as u8),
        );
    }

    ui.painter().text(
        Pos2::new(rect.left() + 14.0, preview.bottom() + 18.0),
        egui::Align2::LEFT_CENTER,
        title,
        semibold(13.0),
        TEXT_PRIMARY,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 14.0, preview.bottom() + 36.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        regular(11.5),
        TEXT_MUTED,
    );

    ui.painter().rect_stroke(rect, CornerRadius::same(16), border, StrokeKind::Inside);

    if gear_resp.clicked() {
        Some(CardAction::Customize)
    } else if resp.clicked() {
        Some(CardAction::Apply)
    } else {
        None
    }
}

fn window_icon_btn(ui: &mut egui::Ui, id_salt: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(30.0, 26.0), Sense::click());
    let resp = ui.interact(rect, Id::new(id_salt), Sense::click()).union(resp);
    if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(7),
            Color32::from_rgba_unmultiplied(255, 255, 255, 20),
        );
    }
    resp
}

fn draw_hairline_divider(ui: &mut egui::Ui) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter().rect_filled(
        rect,
        CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(255, 255, 255, 15), // ~0.06
    );
}

/// Custom animated pill toggle switch (`38x20px`, `rounding: 10px`).
fn draw_toggle_switch(ui: &mut egui::Ui, id_salt: &str, value: &mut bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(38.0, 20.0), Sense::click());
    let mut changed = false;
    if resp.clicked() {
        *value = !*value;
        changed = true;
    }

    let t = ui.ctx().animate_bool_responsive(Id::new(id_salt), *value);
    let track_col = Color32::from_rgba_unmultiplied(
        (255.0 * t + 255.0 * (1.0 - t)).round() as u8,
        (255.0 * t + 255.0 * (1.0 - t)).round() as u8,
        (255.0 * t + 255.0 * (1.0 - t)).round() as u8,
        (244.0 * t + 36.0 * (1.0 - t)).round() as u8, // #F4F4F6 active, rgba(255,255,255,0.14) inactive
    );
    ui.painter().rect_filled(rect, CornerRadius::same(10), track_col);

    let thumb_x = rect.left() + 10.0 + t * 18.0;
    let thumb_col = if t > 0.5 {
        Color32::from_rgb(16, 16, 20)
    } else {
        Color32::from_rgb(240, 240, 245)
    };
    ui.painter()
        .circle_filled(Pos2::new(thumb_x, rect.center().y), 7.0, thumb_col);

    changed
}

fn colors_match(a: [f32; 3], b: [f32; 3]) -> bool {
    (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01 && (a[2] - b[2]).abs() < 0.01
}

fn draw_preset_chip(ui: &mut egui::Ui, name: &str, color: [f32; 3], active: bool) -> bool {
    let text_w = name.len() as f32 * 6.5;
    let w = (text_w + 30.0).max(58.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());

    let (fill, border, text_col) = if active {
        (
            Color32::from_rgba_unmultiplied(255, 255, 255, 30), // 0.12
            Color32::from_rgba_unmultiplied(255, 255, 255, 90), // 0.35
            Color32::WHITE,
        )
    } else if resp.hovered() {
        (
            Color32::from_rgba_unmultiplied(255, 255, 255, 18), // 0.07
            Color32::from_rgba_unmultiplied(255, 255, 255, 41), // 0.16
            Color32::from_rgb(228, 228, 231),                   // #E4E4E7
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(255, 255, 255, 8),  // 0.03
            Color32::from_rgba_unmultiplied(255, 255, 255, 20), // 0.08
            Color32::from_rgb(161, 161, 170),                   // #A1A1AA
        )
    };

    ui.painter().rect_filled(rect, CornerRadius::same(12), fill);
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.0_f32, border), StrokeKind::Inside);

    let dot_c = Pos2::new(rect.left() + 11.0, rect.center().y);
    ui.painter().circle_filled(dot_c, 3.8, rgb_to_color32(color, 255));
    ui.painter().text(
        Pos2::new(rect.left() + 20.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        name,
        regular(11.5),
        text_col,
    );

    resp.clicked()
}

fn draw_minimal_slider(
    ui: &mut egui::Ui,
    label: &str,
    value_text: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).color(TEXT_PRIMARY));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value_text).monospace().size(11.5).color(TEXT_MUTED));
        });
    });

    ui.add_space(4.0);

    let width = ui.available_width();
    let (hit_rect, resp) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::click_and_drag());
    let min = *range.start();
    let max = *range.end();

    if resp.clicked() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - hit_rect.left()) / hit_rect.width().max(1.0)).clamp(0.0, 1.0);
            *value = min + t * (max - min);
            changed = true;
        }
    }

    let t = ((*value - min) / (max - min).max(1e-5)).clamp(0.0, 1.0);
    let cy = hit_rect.center().y;
    let track = Rect::from_min_max(Pos2::new(hit_rect.left(), cy - 2.0), Pos2::new(hit_rect.right(), cy + 2.0));
    let active_x = hit_rect.left() + t * hit_rect.width();
    let active_track = Rect::from_min_max(Pos2::new(hit_rect.left(), cy - 2.0), Pos2::new(active_x, cy + 2.0));

    ui.painter().rect_filled(
        track,
        CornerRadius::same(2),
        Color32::from_rgba_unmultiplied(255, 255, 255, 30), // ~0.12
    );
    ui.painter().rect_filled(active_track, CornerRadius::same(2), Color32::WHITE);

    let thumb_r = if resp.hovered() || resp.dragged() { 6.8 } else { 6.0 };
    ui.painter().circle_filled(Pos2::new(active_x, cy), thumb_r, Color32::WHITE);

    changed
}

/// Generates a single `128x128` smooth Gaussian falloff texture with a radial fade-to-zero mask
/// so alpha reaches strictly `0` well before the square texture border (zero rectangular clipping).
fn create_gaussian_glow_texture(ctx: &egui::Context) -> TextureHandle {
    const SIZE: usize = 128;
    let mut pixels = vec![Color32::TRANSPARENT; SIZE * SIZE];
    let half = (SIZE as f32 - 1.0) * 0.5;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let nx = (x as f32 - half) / half;
            let ny = (y as f32 - half) / half;
            let dist_sq = nx * nx + ny * ny;
            let dist = dist_sq.sqrt();
            let edge = (1.0_f32 - (dist / 0.95_f32).clamp(0.0, 1.0)).powf(2.0);
            let alpha = ((-dist_sq * 4.5_f32).exp() * edge).clamp(0.0, 1.0);
            let a = (alpha * 255.0).round() as u8;
            pixels[y * SIZE + x] = Color32::from_rgba_unmultiplied(255, 255, 255, a);
        }
    }

    let image = ColorImage {
        size: [SIZE, SIZE],
        pixels,
    };
    ctx.load_texture("luma_gaussian_glow", image, TextureOptions::LINEAR)
}

fn load_downscaled_thumbnail(ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
    let img = image::open(path).ok()?;
    let thumb = img.thumbnail(320, 180).to_rgba8();
    let (w, h) = thumb.dimensions();
    let color_img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], thumb.as_raw());
    Some(ctx.load_texture(format!("thumb:{path}"), color_img, TextureOptions::LINEAR))
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn setup_dark_visuals(ctx: &egui::Context) {
    // Bundle Space Grotesk (Regular/Medium/SemiBold) + JetBrains Mono + Phosphor icons
    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "sg_regular".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/SpaceGrotesk-Regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "sg_medium".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/SpaceGrotesk-Medium.ttf")).into(),
    );
    fonts.font_data.insert(
        "sg_semibold".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/SpaceGrotesk-SemiBold.ttf")).into(),
    );
    fonts.font_data.insert(
        "jbmono_regular".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "jbmono_medium".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf")).into(),
    );

    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "sg_regular".to_owned());

    fonts.families.insert(
        FontFamily::Name("SpaceGroteskMedium".into()),
        vec!["sg_medium".to_owned(), "sg_regular".to_owned()],
    );

    fonts.families.insert(
        FontFamily::Name("SpaceGroteskSemiBold".into()),
        vec![
            "sg_semibold".to_owned(),
            "sg_medium".to_owned(),
            "sg_regular".to_owned(),
        ],
    );

    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "jbmono_regular".to_owned());

    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);

    // Attach Phosphor fallback to Space Grotesk named families as well
    let phosphor_names: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .map(|f| f.iter().filter(|n| n.contains("phosphor")).cloned().collect())
        .unwrap_or_default();
    for fam in ["SpaceGroteskMedium", "SpaceGroteskSemiBold"] {
        fonts
            .families
            .entry(FontFamily::Name(fam.into()))
            .or_default()
            .extend(phosphor_names.clone());
    }

    ctx.set_fonts(fonts);

    // Unified type scale & dark visuals
    let mut style = (*ctx.style()).clone();
    style.text_styles.insert(egui::TextStyle::Heading, semibold(20.0));
    style.text_styles.insert(egui::TextStyle::Body, regular(13.0));
    style.text_styles.insert(egui::TextStyle::Button, regular(13.0));
    style.text_styles.insert(egui::TextStyle::Small, regular(11.5));
    style.text_styles.insert(egui::TextStyle::Monospace, mono(11.5));

    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = Color32::from_rgb(16, 16, 20);
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(17, 17, 20);
    visuals.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 14);
    visuals.widgets.hovered.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 26);
    visuals.widgets.active.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 38);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 45);
    style.visuals = visuals;
    ctx.set_style(style);
}

/// Computes aspect-fill (cover) UV cropping so a texture fills `dst_size` without stretching.
fn cover_uv(tex_size: Vec2, dst_size: Vec2) -> Rect {
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 || dst_size.x <= 0.0 || dst_size.y <= 0.0 {
        return UV_FULL;
    }
    let src_aspect = tex_size.x / tex_size.y;
    let dst_aspect = dst_size.x / dst_size.y;
    if src_aspect > dst_aspect {
        let visible = dst_aspect / src_aspect;
        let margin = (1.0 - visible) * 0.5;
        Rect::from_min_max(Pos2::new(margin, 0.0), Pos2::new(1.0 - margin, 1.0))
    } else {
        let visible = src_aspect / dst_aspect;
        let margin = (1.0 - visible) * 0.5;
        Rect::from_min_max(Pos2::new(0.0, margin), Pos2::new(1.0, 1.0 - margin))
    }
}

/// Paints a card thumbnail inset by 1px on top/left/right with rounded top corners only
/// (`nw`, `ne` = 15px, `sw`, `se` = 0) and aspect-fill UV cropping so nothing bleeds outside
/// the card's 16px rounded border stroke.
fn paint_card_thumbnail(
    ui: &egui::Ui,
    tex: Option<&TextureHandle>,
    preview: Rect,
    loading: bool,
) {
    let inner = Rect::from_min_max(
        Pos2::new(preview.left() + 1.0, preview.top() + 1.0),
        Pos2::new(preview.right() - 1.0, preview.bottom()),
    );
    let top_radius = CornerRadius {
        nw: 15,
        ne: 15,
        sw: 0,
        se: 0,
    };

    if let Some(tex) = tex {
        let uv = cover_uv(tex.size_vec2(), inner.size());
        egui::Image::from_texture(tex)
            .uv(uv)
            .corner_radius(top_radius)
            .paint_at(ui, inner);
    } else {
        ui.painter().rect_filled(inner, top_radius, CARD_PREVIEW_BG);
        if loading {
            ui.painter().text(
                inner.center(),
                egui::Align2::CENTER_CENTER,
                "Loading...",
                regular(11.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, 70),
            );
        }
    }
}

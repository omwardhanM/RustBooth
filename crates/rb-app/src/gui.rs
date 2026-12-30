use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, Margin, Pos2, Rect, Stroke, StrokeKind, Vec2};
use rb_core::{PixelFormat, SinkState};
use rb_fx::{BgImage, BgMode, ColorSettings, FxSettings, SegViewMode, SOLID_COLOR_PRESETS};
use rb_segment::PerfMode;

use crate::bg_loader::{
    downsample_cover_rgba, downsample_rgba, load_image_file, load_preset_image, BgPreset, THUMB_H,
    THUMB_W,
};
use crate::engine::Engine;
use crate::instance::SingleInstance;
use crate::tray::{TrayCommand, TrayController, TrayState};
use crate::ui::theme::{self, bold_font, mono_font, sans_font, Palette, UiPrefs};
use crate::ui::titlebar::{self, WINDOW_CORNER_RADIUS};
use crate::ui::widgets::{
    self, card_heading, chiseled_button, color_swatch_card, custom_thumb_tile, dashed_dropzone,
    disclosure_row, error_banner, helper_text, inset_panel, paint_dashed_rect, paint_dot_grid,
    preset_thumb_tile, segmented_tabs, static_tag, status_badge, surface_card,
    tactile_slider_bipolar, tactile_slider_pct, toggle_switch, BadgeTone, ButtonSize,
    ButtonVariant,
};
use crate::ui::Tab;

const TWO_COL_MIN_WIDTH: f32 = 760.0;
const MAX_CONTENT_WIDTH: f32 = 1160.0;
const ABOUT_LABEL_W: f32 = 100.0;
const ABOUT_LABEL_GAP: f32 = 16.0;
const CHROME_PIPEWIRE_FLAG: &str = "chrome://flags/#enable-webrtc-pipewire-camera";
const FIREFOX_PIPEWIRE_PREF: &str = "media.webrtc.camera.allow-pipewire";
const REPO_URL: &str = "https://github.com/omwardhanM/RustBooth";
const ISSUES_URL: &str = "https://github.com/omwardhanM/RustBooth/issues/new";
const COPY_FEEDBACK_SECS: f32 = 1.6;
const BG_MODES: &[(BgMode, &str)] = &[
    (BgMode::None, "None"),
    (BgMode::Blur, "Blur"),
    (BgMode::Color, "Color"),
    (BgMode::Image, "Image"),
];
const COLOR_PRESETS: &[(&str, ColorSettings)] = &[
    (
        "Natural",
        ColorSettings {
            radiance: 0,
            brightness: 0,
            contrast: 0,
            saturation: 0,
            warmth: 0,
            apply_to_bg: false,
        },
    ),
    (
        "Bright",
        ColorSettings {
            radiance: 45,
            brightness: 10,
            contrast: 10,
            saturation: 0,
            warmth: 0,
            apply_to_bg: false,
        },
    ),
    (
        "Warm",
        ColorSettings {
            radiance: 25,
            brightness: 0,
            contrast: 0,
            saturation: 10,
            warmth: 35,
            apply_to_bg: false,
        },
    ),
    (
        "B&W",
        ColorSettings {
            radiance: 0,
            brightness: 0,
            contrast: 20,
            saturation: -100,
            warmth: 0,
            apply_to_bg: false,
        },
    ),
];

/// End-user GUI for RustBooth following `ui_design.md` (Tactile Utility Aesthetic).
pub struct RustBoothApp {
    engine: Engine,
    prefs: UiPrefs,
    active_tab: Tab,
    tray: TrayController,
    single_instance: SingleInstance,
    window_visible: bool,
    hide_supported: bool,
    quitting: bool,
    logo_tex: Option<egui::TextureHandle>,
    preview_tex: Option<egui::TextureHandle>,
    preview_dims: (u32, u32),
    preset_thumbs: [Option<egui::TextureHandle>; 4],
    custom_thumbs: HashMap<u64, egui::TextureHandle>,
    thumb_loader_rx: Option<Receiver<(u64, Vec<u8>)>>,
    restored_thumbs_started: bool,
    thumbs_loaded: bool,
    file_picker_rx: Option<Receiver<Option<PathBuf>>>,
    copied_tag: Option<(&'static str, Instant)>,
    show_notices: bool,
}

impl RustBoothApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: &egui::Context,
        preferred_device: Option<&str>,
        initial_fx: FxSettings,
        initial_seg_enabled: bool,
        initial_preset: Option<BgPreset>,
        initial_bg_image: Option<PathBuf>,
        app_icon: Option<BgImage>,
        hide_supported: bool,
        single_instance: SingleInstance,
    ) -> Self {
        let prefs = theme::load_prefs();
        let mut engine = Engine::new(preferred_device, initial_fx, initial_seg_enabled);
        engine.set_perf_mode(prefs.perf_mode);
        engine.restore_custom_bg_paths(&prefs.custom_bgs);
        if let Some(path) = initial_bg_image {
            let _ = engine.set_bg_image_file(&path);
        } else if let Some(preset) = initial_preset {
            let _ = engine.set_bg_preset(preset);
        } else if initial_fx.bg_mode == BgMode::Image {
            engine.ensure_bg_image_loaded();
        }
        ctx.set_zoom_factor(prefs.ui_scale);
        single_instance.set_repaint_ctx(ctx.clone());
        let mut tray = TrayController::new(app_icon.as_ref());
        let logo_tex = app_icon.map(|icon| {
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.data,
            );
            ctx.load_texture("rustbooth_logo", img, egui::TextureOptions::LINEAR)
        });
        let initial_tray_state = TrayState {
            window_visible: true,
            hide_supported,
            running: engine.is_running(),
            capturing: engine.is_capturing(),
            preview: engine.preview_enabled(),
            has_camera: engine.selected_camera().is_some(),
        };
        if prefs.system_tray {
            tray.start(ctx, initial_tray_state);
        }
        Self {
            engine,
            prefs,
            active_tab: Tab::Background,
            tray,
            single_instance,
            window_visible: true,
            hide_supported,
            quitting: false,
            logo_tex,
            preview_tex: None,
            preview_dims: (0, 0),
            preset_thumbs: [None, None, None, None],
            custom_thumbs: HashMap::new(),
            thumb_loader_rx: None,
            restored_thumbs_started: false,
            thumbs_loaded: false,
            file_picker_rx: None,
            copied_tag: None,
            show_notices: false,
        }
    }

    pub fn initial_palette(&self) -> &'static Palette {
        self.prefs.theme.palette()
    }

    fn save_prefs(&self) {
        theme::save_prefs(&self.prefs);
    }

    fn sync_custom_bg_prefs(&mut self) {
        self.prefs.custom_bgs = self.engine.custom_bg_paths();
        self.save_prefs();
    }

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        self.prefs.theme = self.prefs.theme.toggle();
        self.save_prefs();
        theme::apply_visuals(ctx, self.prefs.theme.palette());
    }

    fn current_tray_state(&self) -> TrayState {
        TrayState {
            window_visible: self.window_visible,
            hide_supported: self.hide_supported,
            running: self.engine.is_running(),
            capturing: self.engine.is_capturing(),
            preview: self.engine.preview_enabled(),
            has_camera: self.engine.selected_camera().is_some(),
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.window_visible = true;
        self.engine.set_window_visible(true);
        if self.hide_supported {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        if !self.hide_supported {
            return;
        }
        self.window_visible = false;
        self.engine.set_window_visible(false);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn handle_tray_and_close(&mut self, ctx: &egui::Context) {
        if self.single_instance.take_show_requested() {
            self.show_window(ctx);
        }

        for cmd in self.tray.poll_commands() {
            match cmd {
                TrayCommand::ToggleWindow => {
                    if self.hide_supported && self.window_visible {
                        self.hide_window(ctx);
                    } else {
                        self.show_window(ctx);
                    }
                }
                TrayCommand::ShowWindow => self.show_window(ctx),
                TrayCommand::HideWindow => self.hide_window(ctx),
                TrayCommand::ToggleStartStop => {
                    if self.engine.is_running() {
                        self.engine.stop();
                        self.preview_tex = None;
                        self.preview_dims = (0, 0);
                    } else if self.engine.selected_camera().is_some() {
                        let _ = self.engine.start(true);
                    }
                }
                TrayCommand::TogglePreview => {
                    let next = !self.engine.preview_enabled();
                    self.engine.set_preview_enabled(next);
                    if !next {
                        self.preview_tex = None;
                        self.preview_dims = (0, 0);
                    }
                }
                TrayCommand::Quit => {
                    self.quitting = true;
                    self.engine.stop();
                    self.tray.stop();
                    self.single_instance.shutdown();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
            }
        }

        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested
            && !self.quitting
            && self.hide_supported
            && self.prefs.system_tray
            && self.prefs.keep_running_on_close
            && self.tray.is_active()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_window(ctx);
        } else if close_requested && !self.quitting {
            self.quitting = true;
            self.engine.stop();
            self.tray.stop();
            self.single_instance.shutdown();
        }
    }

    fn is_copied(&mut self, key: &'static str, ctx: &egui::Context) -> bool {
        if let Some((active_key, at)) = self.copied_tag {
            let elapsed = at.elapsed();
            let ttl = Duration::from_secs_f32(COPY_FEEDBACK_SECS);
            if elapsed < ttl {
                if active_key == key {
                    let remaining = ttl.saturating_sub(elapsed) + Duration::from_millis(16);
                    ctx.request_repaint_after(remaining);
                    return true;
                }
                return false;
            }
            self.copied_tag = None;
        }
        false
    }

    fn copy_with_feedback(&mut self, ctx: &egui::Context, key: &'static str, text: &str) {
        ctx.copy_text(text.to_owned());
        self.copied_tag = Some((key, Instant::now()));
        ctx.request_repaint_after(
            Duration::from_secs_f32(COPY_FEEDBACK_SECS) + Duration::from_millis(16),
        );
    }

    fn ensure_preset_thumbs(&mut self, ctx: &egui::Context) {
        if self.thumbs_loaded {
            return;
        }
        self.thumbs_loaded = true;
        for (i, &preset) in BgPreset::ALL.iter().enumerate() {
            if let Ok(img) = load_preset_image(preset, 0) {
                let small = downsample_rgba(
                    &img.data,
                    img.width as usize,
                    img.height as usize,
                    THUMB_W,
                    THUMB_H,
                );
                let color_img =
                    egui::ColorImage::from_rgba_unmultiplied([THUMB_W, THUMB_H], &small);
                self.preset_thumbs[i] = Some(ctx.load_texture(
                    format!("bg_thumb_{}", preset.label()),
                    color_img,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
    }

    fn sync_custom_thumbs(&mut self, ctx: &egui::Context) {
        self.custom_thumbs
            .retain(|id, _| self.engine.custom_bg_entries().iter().any(|e| e.id == *id));
        for (id, rgba) in self.engine.take_pending_thumbs() {
            let color_img = egui::ColorImage::from_rgba_unmultiplied([THUMB_W, THUMB_H], &rgba);
            self.custom_thumbs.insert(
                id,
                ctx.load_texture(
                    format!("custom_bg_thumb_{id}"),
                    color_img,
                    egui::TextureOptions::LINEAR,
                ),
            );
        }

        if !self.restored_thumbs_started {
            self.restored_thumbs_started = true;
            let to_load: Vec<(u64, PathBuf)> = self
                .engine
                .custom_bg_entries()
                .iter()
                .filter(|e| !self.custom_thumbs.contains_key(&e.id))
                .map(|e| (e.id, e.path.clone()))
                .collect();
            if !to_load.is_empty() {
                let (tx, rx) = mpsc::channel();
                self.thumb_loader_rx = Some(rx);
                let wake = ctx.clone();
                std::thread::spawn(move || {
                    for (id, path) in to_load {
                        if let Ok(img) = load_image_file(&path, 0) {
                            let rgba = downsample_cover_rgba(
                                &img.data,
                                img.width as usize,
                                img.height as usize,
                                THUMB_W,
                                THUMB_H,
                            );
                            if tx.send((id, rgba)).is_err() {
                                break;
                            }
                            wake.request_repaint();
                        }
                    }
                });
            }
        }

        if let Some(rx) = &self.thumb_loader_rx {
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok((id, rgba)) => {
                        if self.engine.custom_bg_entries().iter().any(|e| e.id == id) {
                            let color_img =
                                egui::ColorImage::from_rgba_unmultiplied([THUMB_W, THUMB_H], &rgba);
                            self.custom_thumbs.insert(
                                id,
                                ctx.load_texture(
                                    format!("custom_bg_thumb_{id}"),
                                    color_img,
                                    egui::TextureOptions::LINEAR,
                                ),
                            );
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected {
                self.thumb_loader_rx = None;
            }
        }
    }

    fn spawn_file_picker(&mut self) {
        if self.file_picker_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.file_picker_rx = Some(rx);
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Choose Background Image")
                .add_filter("Images (PNG, JPEG, WebP)", &["png", "jpg", "jpeg", "webp"])
                .pick_file();
            let _ = tx.send(picked);
        });
    }

    fn poll_file_picker_and_drops(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.file_picker_rx {
            match rx.try_recv() {
                Ok(Some(path)) => {
                    self.file_picker_rx = None;
                    self.apply_custom_bg_path(path);
                }
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.file_picker_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(path) = dropped.into_iter().last() {
            self.apply_custom_bg_path(path);
        } else if !ctx.egui_wants_keyboard_input() {
            let pasted: Vec<PathBuf> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|ev| match ev {
                        egui::Event::Paste(text) => Some(parse_pasted_image_paths(text)),
                        _ => None,
                    })
                    .flatten()
                    .collect()
            });
            if let Some(path) = pasted.into_iter().last() {
                self.apply_custom_bg_path(path);
            }
        }
    }

    fn apply_custom_bg_path(&mut self, path: PathBuf) {
        if self.engine.set_bg_image_file(&path).is_ok() {
            self.sync_custom_bg_prefs();
            let mut fx = self.engine.fx_settings();
            fx.bg_mode = BgMode::Image;
            fx.seg_view = SegViewMode::Off;
            fx.apply_seg_to_output = false;
            self.engine.set_seg_enabled(true);
            self.engine.set_fx_settings(fx);
        }
    }

    fn set_bg_mode(&mut self, mode: BgMode) {
        let mut fx = self.engine.fx_settings();
        if fx.bg_mode == mode {
            return;
        }
        fx.bg_mode = mode;
        fx.seg_view = SegViewMode::Off;
        fx.apply_seg_to_output = false;
        match mode {
            BgMode::None => {}
            BgMode::Blur => {
                if fx.blur_strength == 0 {
                    fx.blur_strength = 128;
                }
            }
            BgMode::Color => {}
            BgMode::Image => {
                self.engine.ensure_bg_image_loaded();
            }
        }
        self.engine.set_seg_enabled(seg_needed_for_fx(&fx));
        self.engine.set_fx_settings(fx);
    }

    fn update_preview_texture(&mut self, ctx: &egui::Context) {
        let Some(frame) = self.engine.take_preview_frame() else {
            return;
        };
        if !frame.is_valid() || frame.format != PixelFormat::Rgba8 {
            return;
        }
        let w = frame.width as usize;
        let h = frame.height as usize;
        self.preview_dims = (frame.width, frame.height);
        let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &frame.data[..w * h * 4]);
        match &mut self.preview_tex {
            Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
            None => {
                self.preview_tex =
                    Some(ctx.load_texture("rustbooth_preview", img, egui::TextureOptions::LINEAR));
            }
        }
    }

    fn render_header_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: &Palette) {
        let running = self.engine.is_running();
        let capturing = self.engine.is_capturing();
        let preview = self.engine.preview_enabled();
        let has_camera = self.engine.selected_camera().is_some();

        let (badge_text, badge_tone) = if !running {
            ("STOPPED", BadgeTone::Neutral)
        } else if capturing {
            ("LIVE", BadgeTone::Success)
        } else {
            ("READY", BadgeTone::Info)
        };

        surface_card(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(tex) = &self.logo_tex {
                    ui.add(egui::Image::new((tex.id(), Vec2::new(28.0, 28.0))));
                }
                ui.label(
                    egui::RichText::new("RustBooth")
                        .font(bold_font(17.5))
                        .color(p.text_primary),
                );
                status_badge(ui, p, badge_text, badge_tone, true);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if running {
                        if chiseled_button(
                            ui,
                            p,
                            "Stop",
                            ButtonVariant::Primary,
                            ButtonSize::Standard,
                            true,
                        )
                        .clicked()
                        {
                            self.engine.stop();
                            self.preview_tex = None;
                            self.preview_dims = (0, 0);
                        }
                    } else if chiseled_button(
                        ui,
                        p,
                        "Start",
                        ButtonVariant::Primary,
                        ButtonSize::Standard,
                        has_camera,
                    )
                    .clicked()
                    {
                        let _ = self.engine.start(true);
                    }

                    let preview_label = if preview { "Preview On" } else { "Preview" };
                    if chiseled_button(
                        ui,
                        p,
                        preview_label,
                        if preview {
                            ButtonVariant::Success
                        } else {
                            ButtonVariant::Secondary
                        },
                        ButtonSize::Standard,
                        true,
                    )
                    .clicked()
                    {
                        let next = !preview;
                        self.engine.set_preview_enabled(next);
                        if !next {
                            self.preview_tex = None;
                            self.preview_dims = (0, 0);
                        }
                    }

                    if chiseled_button(
                        ui,
                        p,
                        self.prefs.theme.toggle_label(),
                        ButtonVariant::Secondary,
                        ButtonSize::Standard,
                        true,
                    )
                    .clicked()
                    {
                        self.toggle_theme(ctx);
                    }
                });
            });
        });
    }

    fn render_preview_card(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        out_fps: f32,
        drag_hovering: bool,
        min_height: f32,
        max_height: f32,
    ) {
        let running = self.engine.is_running();
        let capturing = self.engine.is_capturing();
        let preview = self.engine.preview_enabled();

        surface_card(ui, p, |ui| {
            let fx = self.engine.fx_settings();
            let active_effect = active_effect_label(&fx, self.engine.active_bg_label());
            // Card header
            ui.horizontal(|ui| {
                card_heading(ui, p, "Preview");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    static_tag(ui, p, &active_effect);
                    if capturing && out_fps > 0.5 {
                        static_tag(ui, p, &format!("{out_fps:.0} fps"));
                    }
                    if capturing && self.preview_dims.0 > 0 && self.preview_dims.1 > 0 {
                        static_tag(
                            ui,
                            p,
                            &format!("{}×{}", self.preview_dims.0, self.preview_dims.1),
                        );
                    }
                });
            });
            ui.add_space(8.0);

            // Recessed 16:9 viewport well
            let well_w = ui.available_width();
            let well_h = (well_w * 9.0 / 16.0)
                .min(max_height.max(min_height))
                .max(min_height);
            let (well_rect, _) =
                ui.allocate_exact_size(Vec2::new(well_w, well_h), egui::Sense::hover());
            let painter = ui.painter();
            painter.rect(
                well_rect,
                CornerRadius::same(6),
                p.bg_inset,
                Stroke::new(1.0, p.border_strong),
                StrokeKind::Inside,
            );
            widgets::paint_inset_bevel(painter, well_rect, 4.0, p);

            if preview {
                if let Some(tex) = &self.preview_tex {
                    let tex_size = tex.resolution_vec2();
                    if tex_size.x > 0.0 && tex_size.y > 0.0 {
                        let inner = well_rect.shrink(4.0);
                        let scale = (inner.width() / tex_size.x)
                            .min(inner.height() / tex_size.y)
                            .max(0.05);
                        let disp = Rect::from_center_size(inner.center(), tex_size * scale);
                        painter.image(
                            tex.id(),
                            disp,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    }
                } else {
                    let msg = if running {
                        "Starting camera…"
                    } else {
                        "Click Start to turn on your virtual camera"
                    };
                    painter.text(
                        well_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        msg,
                        sans_font(13.5),
                        p.text_muted,
                    );
                }
            } else {
                let (title, sub) = if !running {
                    (
                        "Virtual camera is stopped",
                        "Select a camera and click Start to begin",
                    )
                } else if capturing {
                    (
                        "Live on your video call",
                        "Preview is paused to save resources",
                    )
                } else {
                    (
                        "Ready for video calls",
                        "Your webcam turns on automatically when an app uses it",
                    )
                };
                painter.text(
                    well_rect.center() - Vec2::new(0.0, 10.0),
                    egui::Align2::CENTER_CENTER,
                    title,
                    bold_font(14.0),
                    p.text_secondary,
                );
                painter.text(
                    well_rect.center() + Vec2::new(0.0, 12.0),
                    egui::Align2::CENTER_CENTER,
                    sub,
                    sans_font(12.5),
                    p.text_muted,
                );
            }

            if drag_hovering {
                let overlay = well_rect.shrink(6.0);
                painter.rect_filled(overlay, CornerRadius::same(6), p.accent_primary_glow);
                paint_dashed_rect(
                    painter,
                    overlay.shrink(1.0),
                    6.0,
                    Stroke::new(1.5, p.accent_primary),
                );
                painter.text(
                    overlay.center(),
                    egui::Align2::CENTER_CENTER,
                    "Drop image to set background",
                    bold_font(14.5),
                    p.text_primary,
                );
            }
        });
    }

    fn render_background_tab(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        drag_hovering: bool,
    ) {
        let mut fx = self.engine.fx_settings();
        let mut selected_mode = fx.bg_mode;

        surface_card(ui, p, |ui| {
            card_heading(ui, p, "Background");
            ui.add_space(2.0);
            helper_text(
                ui,
                p,
                "Blur or replace what appears behind you during video calls.",
            );
            ui.add_space(10.0);
            if segmented_tabs(ui, p, &mut selected_mode, BG_MODES) {
                self.set_bg_mode(selected_mode);
                fx = self.engine.fx_settings();
            }
        });

        ui.add_space(10.0);

        match fx.bg_mode {
            BgMode::None => {
                let person_only_color = !fx.color.is_identity() && !fx.color.apply_to_bg;
                surface_card(ui, p, |ui| {
                    card_heading(ui, p, "Original Background");
                    ui.add_space(4.0);
                    helper_text(
                        ui,
                        p,
                        if person_only_color {
                            "Your camera feed is sent without background effects. Smart cutout stays active for person-only color grading."
                        } else {
                            "Your camera feed is sent without background effects. Smart cutout pauses automatically while turned off."
                        },
                    );
                });
            }
            BgMode::Blur => {
                surface_card(ui, p, |ui| {
                    let mut pct = ((fx.blur_strength as u32 * 100 + 127) / 255) as u8;
                    ui.horizontal(|ui| {
                        card_heading(ui, p, "Background Blur");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            static_tag(ui, p, &format!("{pct}%"));
                            if pct != 50
                                && chiseled_button(
                                    ui,
                                    p,
                                    "Reset",
                                    ButtonVariant::Secondary,
                                    ButtonSize::Compact,
                                    true,
                                )
                                .clicked()
                            {
                                pct = 50;
                                fx.blur_strength = 128;
                                self.engine.set_fx_settings(fx);
                            }
                        });
                    });
                    ui.add_space(2.0);
                    helper_text(
                        ui,
                        p,
                        "Softly blurs your surroundings while keeping you in focus.",
                    );
                    ui.add_space(10.0);
                    if tactile_slider_pct(ui, p, &mut pct) {
                        fx.blur_strength = ((pct as u32 * 255 + 50) / 100) as u8;
                        self.engine.set_fx_settings(fx);
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        helper_text(ui, p, "Subtle");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            helper_text(ui, p, "Strong");
                        });
                    });
                });
            }
            BgMode::Color => {
                surface_card(ui, p, |ui| {
                    card_heading(ui, p, "Solid Color");
                    ui.add_space(2.0);
                    helper_text(ui, p, "Pick a preset backdrop or choose any custom color.");
                    ui.add_space(10.0);

                    let gap = ui.spacing().item_spacing.x;
                    let col_w = ((ui.available_width() - gap) * 0.5).floor().max(110.0);
                    for (row_idx, row) in SOLID_COLOR_PRESETS.chunks(2).enumerate() {
                        if row_idx > 0 {
                            ui.add_space(2.0);
                        }
                        ui.horizontal(|ui| {
                            for &(name, rgb) in row {
                                let selected = fx.bg_color == rgb;
                                if color_swatch_card(ui, p, name, rgb, selected, col_w).clicked() {
                                    fx.bg_color = rgb;
                                    self.engine.set_fx_settings(fx);
                                }
                            }
                        });
                    }

                    ui.add_space(8.0);
                    inset_panel(ui, p, Margin::symmetric(12, 9), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Custom Color")
                                    .font(sans_font(13.5))
                                    .color(p.text_secondary),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.color_edit_button_srgb(&mut fx.bg_color).changed() {
                                        self.engine.set_fx_settings(fx);
                                    }
                                    static_tag(
                                        ui,
                                        p,
                                        &format!(
                                            "#{:02X}{:02X}{:02X}",
                                            fx.bg_color[0], fx.bg_color[1], fx.bg_color[2]
                                        ),
                                    );
                                },
                            );
                        });
                    });
                });
            }
            BgMode::Image => {
                self.ensure_preset_thumbs(ctx);
                self.sync_custom_thumbs(ctx);
                let cur_preset = self.engine.active_bg_preset();
                let cur_custom_id = self.engine.active_custom_bg_id();
                let active_label = self.engine.active_bg_label().map(ToOwned::to_owned);
                let picking = self.file_picker_rx.is_some();

                enum TileItem {
                    Custom { id: u64, label: String },
                    Preset { idx: usize, preset: BgPreset },
                }
                enum TileClick {
                    SelectCustom(u64),
                    RemoveCustom(u64),
                    SelectPreset(BgPreset),
                }

                let mut items: Vec<TileItem> = self
                    .engine
                    .custom_bg_entries()
                    .iter()
                    .map(|e| TileItem::Custom {
                        id: e.id,
                        label: truncate_label(&e.label, 18),
                    })
                    .collect();
                for (idx, &preset) in BgPreset::ALL.iter().enumerate() {
                    items.push(TileItem::Preset { idx, preset });
                }

                surface_card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        card_heading(ui, p, "Backdrop Images");
                        if let Some(label) = &active_label {
                            let short = truncate_label(label, 18);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    static_tag(ui, p, &short);
                                },
                            );
                        }
                    });
                    ui.add_space(2.0);
                    helper_text(ui, p, "Choose a built-in backdrop or use your own photo.");
                    ui.add_space(10.0);

                    let gap = ui.spacing().item_spacing.x;
                    let tile_w = ((ui.available_width() - gap) * 0.5).floor().max(110.0);
                    let mut action: Option<TileClick> = None;
                    for (row_idx, pair) in items.chunks(2).enumerate() {
                        if row_idx > 0 {
                            ui.add_space(2.0);
                        }
                        ui.horizontal(|ui| {
                            for item in pair {
                                match item {
                                    TileItem::Custom { id, label } => {
                                        let tex_id = self.custom_thumbs.get(id).map(|t| t.id());
                                        let act = custom_thumb_tile(
                                            ui,
                                            p,
                                            *id,
                                            label,
                                            tex_id,
                                            cur_custom_id == Some(*id),
                                            tile_w,
                                        );
                                        if act.remove_clicked {
                                            action = Some(TileClick::RemoveCustom(*id));
                                        } else if act.clicked {
                                            action = Some(TileClick::SelectCustom(*id));
                                        }
                                    }
                                    TileItem::Preset { idx, preset } => {
                                        let tex_id =
                                            self.preset_thumbs[*idx].as_ref().map(|t| t.id());
                                        if preset_thumb_tile(
                                            ui,
                                            p,
                                            preset.label(),
                                            tex_id,
                                            cur_preset == Some(*preset),
                                            tile_w,
                                        )
                                        .clicked()
                                        {
                                            action = Some(TileClick::SelectPreset(*preset));
                                        }
                                    }
                                }
                            }
                        });
                    }
                    if let Some(act) = action {
                        match act {
                            TileClick::SelectCustom(id) => {
                                let _ = self.engine.select_custom_bg(id);
                            }
                            TileClick::RemoveCustom(id) => {
                                if self.engine.remove_custom_bg(id) {
                                    self.custom_thumbs.remove(&id);
                                    self.sync_custom_bg_prefs();
                                }
                            }
                            TileClick::SelectPreset(preset) => {
                                let _ = self.engine.set_bg_preset(preset);
                            }
                        }
                    }

                    ui.add_space(10.0);
                    let mut blur_pct = ((fx.bg_image_blur as u32 * 100 + 127) / 255) as u8;
                    inset_panel(ui, p, Margin::symmetric(12, 9), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Background Blur")
                                    .font(sans_font(13.5))
                                    .color(p.text_secondary),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    static_tag(ui, p, &format!("{blur_pct}%"));
                                    if blur_pct != 0
                                        && chiseled_button(
                                            ui,
                                            p,
                                            "Reset",
                                            ButtonVariant::Secondary,
                                            ButtonSize::Compact,
                                            true,
                                        )
                                        .clicked()
                                    {
                                        blur_pct = 0;
                                        fx.bg_image_blur = 0;
                                        self.engine.set_fx_settings(fx);
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        if tactile_slider_pct(ui, p, &mut blur_pct) {
                            fx.bg_image_blur = ((blur_pct as u32 * 255 + 50) / 100) as u8;
                            self.engine.set_fx_settings(fx);
                        }
                    });

                    ui.add_space(10.0);
                    let primary = if picking {
                        "Opening file chooser…"
                    } else if self.hide_supported {
                        "Drop an image here or click to browse"
                    } else {
                        "Press Ctrl+V to paste an image path or click to browse"
                    };
                    let drop_resp = dashed_dropzone(
                        ui,
                        p,
                        drag_hovering,
                        true,
                        primary,
                        "Custom background image",
                        "PNG · JPEG · WebP",
                    );
                    if drop_resp.clicked() && !picking {
                        self.spawn_file_picker();
                    }
                });
            }
        }
    }

    fn render_color_tab(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mut fx = self.engine.fx_settings();
        let mut changed = false;

        surface_card(ui, p, |ui| {
            card_heading(ui, p, "Quick Looks");
            ui.add_space(2.0);
            helper_text(ui, p, "One-click lighting and tone presets.");
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                for &(label, preset) in COLOR_PRESETS {
                    let active = same_color_sliders(fx.color, preset);
                    if chiseled_button(
                        ui,
                        p,
                        label,
                        if active {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        },
                        ButtonSize::Compact,
                        true,
                    )
                    .clicked()
                    {
                        let apply_to_bg = fx.color.apply_to_bg;
                        fx.color = ColorSettings {
                            apply_to_bg,
                            ..preset
                        };
                        changed = true;
                    }
                }
            });
        });

        ui.add_space(10.0);

        surface_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                card_heading(ui, p, "Color & Lighting");
                if !fx.color.is_identity() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if chiseled_button(
                            ui,
                            p,
                            "Reset",
                            ButtonVariant::Secondary,
                            ButtonSize::Compact,
                            true,
                        )
                        .clicked()
                        {
                            let apply_to_bg = fx.color.apply_to_bg;
                            fx.color = ColorSettings {
                                apply_to_bg,
                                ..ColorSettings::default()
                            };
                            changed = true;
                        }
                    });
                }
            });
            ui.add_space(2.0);
            helper_text(
                ui,
                p,
                "Fine-tune tone, brightness, and color. Double-click any slider to reset.",
            );
            ui.add_space(10.0);

            inset_panel(ui, p, Margin::symmetric(12, 9), |ui| {
                changed |= toggle_switch(
                    ui,
                    p,
                    &mut fx.color.apply_to_bg,
                    "Apply to background",
                    true,
                )
                .changed();
                ui.add_space(3.0);
                helper_text(
                    ui,
                    p,
                    if fx.color.apply_to_bg {
                        "Color adjustments apply to both you and the background."
                    } else {
                        "Off by default — background, blur, and backdrops keep their original colors."
                    },
                );
            });
            ui.add_space(12.0);

            changed |= unipolar_color_row(
                ui,
                p,
                "Radiance",
                Some("Balanced brightness and contrast boost."),
                &mut fx.color.radiance,
            );
            ui.add_space(10.0);
            changed |= bipolar_color_row(ui, p, "Brightness", &mut fx.color.brightness);
            ui.add_space(10.0);
            changed |= bipolar_color_row(ui, p, "Contrast", &mut fx.color.contrast);
            ui.add_space(10.0);
            changed |= bipolar_color_row(ui, p, "Saturation", &mut fx.color.saturation);
            ui.add_space(10.0);
            changed |= bipolar_color_row(ui, p, "Warmth", &mut fx.color.warmth);
        });

        if changed {
            self.engine.set_seg_enabled(seg_needed_for_fx(&fx));
            self.engine.set_fx_settings(fx);
        }
    }

    fn render_camera_tab(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let running = self.engine.is_running();
        let capturing = self.engine.is_capturing();
        let status = self.engine.output_status();
        let seg_stats = self.engine.seg_stats();
        let mut fx = self.engine.fx_settings();

        surface_card(ui, p, |ui| {
            card_heading(ui, p, "Device");
            ui.add_space(2.0);
            helper_text(ui, p, "Choose your physical webcam input.");
            ui.add_space(10.0);

            let selected_label = self
                .engine
                .selected_camera()
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "No camera found".into());

            ui.horizontal(|ui| {
                let refresh_galley = ui.painter().layout_no_wrap(
                    "Refresh".to_owned(),
                    sans_font(13.5),
                    p.text_primary,
                );
                let refresh_w = (refresh_galley.size().x + 26.0).ceil();
                let combo_w = (ui.available_width() - refresh_w - 8.0).max(120.0);
                ui.add_enabled_ui(!running, |ui| {
                    egui::ComboBox::from_id_salt("rb_camera_picker")
                        .width(combo_w)
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            let mut next = self.engine.selected_idx();
                            for (i, cam) in self.engine.cameras().iter().enumerate() {
                                ui.selectable_value(&mut next, i, cam.name.clone());
                            }
                            self.engine.set_selected_idx(next);
                        });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if chiseled_button(
                        ui,
                        p,
                        "Refresh",
                        ButtonVariant::Secondary,
                        ButtonSize::Standard,
                        !running,
                    )
                    .clicked()
                    {
                        self.engine.refresh_cameras();
                    }
                });
            });

            if running {
                ui.add_space(4.0);
                helper_text(ui, p, "Stop the virtual camera to switch webcams.");
            }
        });

        ui.add_space(10.0);

        surface_card(ui, p, |ui| {
            card_heading(ui, p, "Framing");
            ui.add_space(2.0);
            helper_text(
                ui,
                p,
                "Orientation applied to both preview and virtual camera output.",
            );
            ui.add_space(10.0);

            let mut fx_changed = false;
            fx_changed |=
                toggle_switch(ui, p, &mut fx.mirror, "Mirror horizontally", true).changed();
            ui.add_space(6.0);
            fx_changed |=
                toggle_switch(ui, p, &mut fx.flip_vertical, "Flip vertically", true).changed();
            if fx_changed {
                self.engine.set_fx_settings(fx);
            }
        });

        ui.add_space(10.0);

        surface_card(ui, p, |ui| {
            card_heading(ui, p, "Virtual Camera Status");
            ui.add_space(2.0);
            helper_text(
                ui,
                p,
                "Select “RustBooth Virtual Camera” in Chrome, Firefox, or your video call app.",
            );
            ui.add_space(10.0);

            let (pw_label, pw_tone) = friendly_pipewire_status(running, &status.pipewire);
            let (lb_label, lb_tone) = friendly_loopback_status(&status.v4l2loopback);
            let (cutout_label, cutout_tone) = friendly_cutout_status(&fx, &seg_stats.status);
            let res_label = if capturing && self.preview_dims.0 > 0 {
                format!("{}×{}", self.preview_dims.0, self.preview_dims.1)
            } else if running {
                "Standby".into()
            } else {
                "Idle".into()
            };

            let show_loopback =
                should_show_loopback_row(self.engine.loopback_available(), &status.v4l2loopback);
            inset_panel(ui, p, Margin::symmetric(12, 10), |ui| {
                kv_badge_row(ui, p, "PipeWire Output", pw_label, pw_tone, true);
                ui.add_space(6.0);
                kv_badge_row(ui, p, "Smart Cutout", cutout_label, cutout_tone, false);
                if show_loopback {
                    ui.add_space(6.0);
                    kv_badge_row(ui, p, "V4L2 Compatibility", lb_label, lb_tone, false);
                }
                ui.add_space(6.0);
                kv_tag_row(ui, p, "Video Status", &res_label);
            });
        });
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: &Palette) {
        surface_card(ui, p, |ui| {
            card_heading(ui, p, "Window & System Tray");
            ui.add_space(4.0);
            helper_text(
                ui,
                p,
                "Configure tray integration, close behavior, and window corner style.",
            );
            ui.add_space(10.0);

            let mut prefs_changed = false;
            if toggle_switch(ui, p, &mut self.prefs.system_tray, "System tray icon", true).changed()
            {
                prefs_changed = true;
                if self.prefs.system_tray {
                    self.tray.start(ctx, self.current_tray_state());
                } else {
                    self.tray.stop();
                }
            }

            if self.prefs.system_tray {
                if let Some(reason) = self.tray.unavailable_reason() {
                    ui.add_space(2.0);
                    helper_text(
                        ui,
                        p,
                        &format!("System tray unavailable on this desktop ({reason})."),
                    );
                }
            }

            ui.add_space(6.0);
            let keep_enabled =
                self.hide_supported && self.prefs.system_tray && self.tray.is_active();
            if toggle_switch(
                ui,
                p,
                &mut self.prefs.keep_running_on_close,
                "Keep running when closed",
                keep_enabled,
            )
            .changed()
            {
                prefs_changed = true;
            }
            if !self.hide_supported {
                ui.add_space(2.0);
                helper_text(
                    ui,
                    p,
                    "Unavailable on Wayland (closing the window exits the app).",
                );
            } else if !keep_enabled {
                ui.add_space(2.0);
                helper_text(
                    ui,
                    p,
                    "Requires an active system tray icon so you can reopen or quit RustBooth.",
                );
            }

            ui.add_space(6.0);
            if toggle_switch(
                ui,
                p,
                &mut self.prefs.rounded_corners,
                "Rounded window corners",
                true,
            )
            .changed()
            {
                prefs_changed = true;
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("UI Scale")
                        .font(sans_font(13.5))
                        .color(p.text_secondary),
                );
                ui.add_space(6.0);

                let mut new_scale = None;
                if chiseled_button(
                    ui,
                    p,
                    "-",
                    ButtonVariant::Secondary,
                    ButtonSize::Compact,
                    true,
                )
                .clicked()
                {
                    new_scale = Some((self.prefs.ui_scale - 0.05).clamp(0.75, 1.75));
                }

                let pct_label = format!("{:.0}%", self.prefs.ui_scale * 100.0);
                egui::ComboBox::from_id_salt("rb_ui_scale_combo")
                    .width(116.0)
                    .selected_text(pct_label)
                    .show_ui(ui, |ui| {
                        for preset in [0.80_f32, 0.90, 1.00, 1.10, 1.25, 1.50] {
                            let label = if (preset - 1.0).abs() < 0.01 {
                                "100% (Default)".to_string()
                            } else {
                                format!("{:.0}%", preset * 100.0)
                            };
                            let selected = (self.prefs.ui_scale - preset).abs() < 0.01;
                            if ui.selectable_label(selected, label).clicked() {
                                new_scale = Some(preset);
                            }
                        }
                    });

                if chiseled_button(
                    ui,
                    p,
                    "+",
                    ButtonVariant::Secondary,
                    ButtonSize::Compact,
                    true,
                )
                .clicked()
                {
                    new_scale = Some((self.prefs.ui_scale + 0.05).clamp(0.75, 1.75));
                }

                if (self.prefs.ui_scale - 1.0).abs() >= 0.01
                    && chiseled_button(
                        ui,
                        p,
                        "Reset",
                        ButtonVariant::Secondary,
                        ButtonSize::Compact,
                        true,
                    )
                    .clicked()
                {
                    new_scale = Some(1.0);
                }

                if let Some(scale) = new_scale {
                    let rounded = (scale * 100.0).round() / 100.0;
                    self.prefs.ui_scale = rounded.clamp(0.75, 1.75);
                    ctx.set_zoom_factor(self.prefs.ui_scale);
                    prefs_changed = true;
                }
            });

            if prefs_changed {
                self.save_prefs();
            }
        });

        ui.add_space(12.0);

        surface_card(ui, p, |ui| {
            card_heading(ui, p, "Performance");
            ui.add_space(4.0);
            helper_text(
                ui,
                p,
                "Tune smart cutout resolution and refresh rate. Motion wakes segmentation immediately so moving stays responsive.",
            );
            ui.add_space(10.0);
            if segmented_tabs(ui, p, &mut self.prefs.perf_mode, PerfMode::ALL) {
                self.engine.set_perf_mode(self.prefs.perf_mode);
                self.save_prefs();
            }
            ui.add_space(6.0);
            let desc = match self.prefs.perf_mode {
                PerfMode::Performance => {
                    "Lowest CPU and battery usage (384×256, up to 10 Hz active / 3 Hz still)."
                }
                PerfMode::Balanced => {
                    "Recommended balance of crisp edges and low CPU (512×256, up to 12 Hz active / 4 Hz still)."
                }
                PerfMode::Quality => {
                    "Finest cutout detail for hair and complex lighting (384×224, up to 15 Hz active / 6 Hz still)."
                }
            };
            helper_text(ui, p, desc);
        });

        ui.add_space(12.0);

        let fx = self.engine.fx_settings();
        let can_reset = has_non_default_fx(&fx);
        surface_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                card_heading(ui, p, "Effects & Framing");
                if can_reset {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if chiseled_button(
                            ui,
                            p,
                            "Reset Effects",
                            ButtonVariant::Secondary,
                            ButtonSize::Compact,
                            true,
                        )
                        .clicked()
                        {
                            self.engine.set_seg_enabled(false);
                            self.engine.set_fx_settings(FxSettings::default());
                        }
                    });
                }
            });
            ui.add_space(4.0);
            helper_text(
                ui,
                p,
                if can_reset {
                    "Reset background mode, blur strengths, solid color, color adjustments, mirror, and flip back to defaults."
                } else {
                    "All background, color, and framing controls are currently at their default values."
                },
            );
        });

        ui.add_space(12.0);

        surface_card(ui, p, |ui| {
            card_heading(ui, p, "Browser Compatibility");
            ui.add_space(4.0);
            helper_text(
                ui,
                p,
                "Enable PipeWire camera support if RustBooth does not appear in your browser's camera list (restart the browser after changing):",
            );
            ui.add_space(10.0);

            let chrome_copied = self.is_copied("chrome_flag", ctx);
            let firefox_copied = self.is_copied("firefox_flag", ctx);
            inset_panel(ui, p, Margin::symmetric(12, 8), |ui| {
                if browser_flag_row(
                    ui,
                    p,
                    "Chrome / Chromium",
                    CHROME_PIPEWIRE_FLAG,
                    chrome_copied,
                ) {
                    self.copy_with_feedback(ctx, "chrome_flag", CHROME_PIPEWIRE_FLAG);
                }
                row_divider(ui, p);
                if browser_flag_row(
                    ui,
                    p,
                    "Firefox (about:config → true)",
                    FIREFOX_PIPEWIRE_PREF,
                    firefox_copied,
                ) {
                    self.copy_with_feedback(ctx, "firefox_flag", FIREFOX_PIPEWIRE_PREF);
                }
            });
        });
    }

    fn render_about_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: &Palette) {
        surface_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                if let Some(tex) = &self.logo_tex {
                    ui.add(egui::Image::new((tex.id(), Vec2::new(48.0, 48.0))));
                    ui.add_space(4.0);
                }
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("RustBooth")
                                .font(bold_font(18.0))
                                .color(p.text_primary),
                        );
                        static_tag(ui, p, concat!("v", env!("CARGO_PKG_VERSION")));
                    });
                    helper_text(
                        ui,
                        p,
                        "Lightweight, real-time PipeWire virtual webcam for native Linux Wayland.",
                    );
                });
            });

            ui.add_space(12.0);
            let copied = self.is_copied("repo_url", ctx);
            ui.horizontal_wrapped(|ui| {
                if chiseled_button(
                    ui,
                    p,
                    "Open GitHub",
                    ButtonVariant::Primary,
                    ButtonSize::Standard,
                    true,
                )
                .clicked()
                {
                    open_external_url(REPO_URL);
                }
                if chiseled_button(
                    ui,
                    p,
                    "Submit Feedback",
                    ButtonVariant::Secondary,
                    ButtonSize::Standard,
                    true,
                )
                .clicked()
                {
                    open_external_url(ISSUES_URL);
                }
                if chiseled_button(
                    ui,
                    p,
                    if copied { "Copied!" } else { "Copy URL" },
                    if copied {
                        ButtonVariant::Success
                    } else {
                        ButtonVariant::Secondary
                    },
                    ButtonSize::Standard,
                    true,
                )
                .clicked()
                {
                    self.copy_with_feedback(ctx, "repo_url", REPO_URL);
                }
            });

            ui.add_space(12.0);
            inset_panel(ui, p, Margin::symmetric(14, 6), |ui| {
                kv_aligned_row(ui, p, "Developer", "Omwardhan Mishra", false);
                row_divider(ui, p);
                kv_aligned_row(ui, p, "Version", env!("CARGO_PKG_VERSION"), true);
                row_divider(ui, p);
                kv_aligned_row(ui, p, "License", "GPL-3.0-only", true);
                row_divider(ui, p);
                let platform = format!(
                    "Linux {} · {}",
                    std::env::consts::ARCH,
                    if self.hide_supported {
                        "X11"
                    } else {
                        "Wayland"
                    }
                );
                kv_aligned_row(ui, p, "Platform", &platform, true);
                row_divider(ui, p);
                kv_aligned_row(ui, p, "Repository", "github.com/omwardhanM/RustBooth", true);
            });

            // Subtle, collapsed-by-default third-party attribution disclosure (GPL-3.0 RVM notice).
            ui.add_space(10.0);
            if disclosure_row(ui, p, self.show_notices, "Third-party notices").clicked() {
                self.show_notices = !self.show_notices;
            }
            if self.show_notices {
                ui.add_space(6.0);
                inset_panel(ui, p, Margin::symmetric(12, 10), |ui| {
                    helper_text(
                        ui,
                        p,
                        "Includes RobustVideoMatting (RVM) MobileNetV3 FP16 (GPL-3.0), run locally on CPU via tract-onnx. Built with eframe/egui, wgpu, pipewire-rs, zune-jpeg, png, image-webp, and rfd.",
                    );
                });
            }
        });
    }
}

impl eframe::App for RustBoothApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.prefs.rounded_corners {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            self.prefs.theme.palette().bg_app.to_normalized_gamma_f32()
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray_and_close(ctx);
        if self.quitting {
            return;
        }
        self.engine.sync_capture();
        self.tray.sync_state(self.current_tray_state());

        if !self.window_visible && self.engine.is_running() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.quitting || !self.window_visible {
            return;
        }

        let p = self.prefs.theme.palette();
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let rounded = self.prefs.rounded_corners;
        let drag_hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        self.poll_file_picker_and_drops(&ctx);

        titlebar::handle_resize_edges(&ctx, maximized);

        if self.engine.preview_enabled() {
            self.update_preview_texture(&ctx);
        } else {
            self.preview_tex = None;
            self.preview_dims = (0, 0);
        }
        let (_cap_fps, out_fps) = self.engine.poll_fps();

        // Top custom frameless titlebar
        let logo_id = self.logo_tex.as_ref().map(|t| t.id());
        titlebar::show_titlebar(ui, p, maximized, rounded, logo_id);

        // Main rounded canvas with micro-dot grid.
        // Paint the rounded backdrop directly against the viewport-bounded panel rect
        // so inner child spacing can never push `sw`/`se` corners outside the clip rect.
        let bottom_r = if maximized || !rounded {
            0
        } else {
            WINDOW_CORNER_RADIUS as u8
        };
        let panel_rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(
            panel_rect,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: bottom_r,
                se: bottom_r,
            },
            p.bg_app,
        );
        paint_dot_grid(ui.painter(), panel_rect, bottom_r as f32, p);

        let canvas_frame = egui::Frame::NONE.inner_margin(Margin::same(16));

        egui::CentralPanel::default()
            .frame(canvas_frame)
            .show(ui, |ui| {
                // Center content at MAX_CONTENT_WIDTH so maximized wide screens never stretch UI.
                let full_w = ui.available_width();
                let full_h = ui.available_height().max(140.0);
                let content_w = full_w.min(MAX_CONTENT_WIDTH).floor();
                let pad_x = ((full_w - content_w) * 0.5).max(0.0);
                ui.horizontal(|ui| {
                    if pad_x > 0.5 {
                        ui.add_space(pad_x);
                    }
                    ui.allocate_ui_with_layout(
                        Vec2::new(content_w, full_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_min_width(content_w);
                            ui.set_max_width(content_w);

                            // Pinned persistent header card
                            self.render_header_card(ui, &ctx, p);
                            ui.add_space(12.0);

                            // Optional error banner(s)
                            if let Some(err) = self.engine.last_error().map(ToOwned::to_owned) {
                                if error_banner(ui, p, &err) {
                                    self.engine.clear_error();
                                }
                                ui.add_space(10.0);
                            }
                            if let Some(err) = self.engine.last_bg_error().map(ToOwned::to_owned) {
                                if error_banner(ui, p, &format!("Background image: {err}")) {
                                    self.engine.clear_bg_error();
                                }
                                ui.add_space(10.0);
                            }

                            // Pinned traditional top-level tab bar
                            segmented_tabs(ui, p, &mut self.active_tab, Tab::ALL);
                            ui.add_space(12.0);

                            let body_h = ui.available_height().max(140.0);
                            let avail_w = content_w;

                            match self.active_tab {
                                Tab::Background | Tab::Color | Tab::Camera => {
                                    if avail_w >= TWO_COL_MIN_WIDTH {
                                        let gap = 14.0;
                                        let right_w = (avail_w * 0.37).clamp(320.0, 420.0).floor();
                                        let left_w = (avail_w - right_w - gap).max(380.0);
                                        let max_well_h = (body_h - 68.0).max(200.0);

                                        ui.allocate_ui_with_layout(
                                            Vec2::new(avail_w, body_h),
                                            egui::Layout::left_to_right(egui::Align::TOP),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = gap;

                                                // Left column: live preview (explicit top-down layout)
                                                ui.allocate_ui_with_layout(
                                                    Vec2::new(left_w, body_h),
                                                    egui::Layout::top_down(egui::Align::Min),
                                                    |ui| {
                                                        ui.set_min_width(left_w);
                                                        ui.set_max_width(left_w);
                                                        self.render_preview_card(
                                                            ui,
                                                            p,
                                                            out_fps,
                                                            drag_hovering,
                                                            220.0,
                                                            max_well_h,
                                                        );
                                                    },
                                                );

                                                // Right column: independently scrollable tab controls
                                                ui.allocate_ui_with_layout(
                                                    Vec2::new(right_w, body_h),
                                                    egui::Layout::top_down(egui::Align::Min),
                                                    |ui| {
                                                        ui.set_min_width(right_w);
                                                        ui.set_max_width(right_w);
                                                        let scroll_id = match self.active_tab {
                                                            Tab::Background => "scroll_bg",
                                                            Tab::Color => "scroll_color",
                                                            Tab::Camera => "scroll_cam",
                                                            _ => "scroll_other",
                                                        };
                                                        egui::ScrollArea::vertical()
                                                            .id_salt(scroll_id)
                                                            .max_width(right_w)
                                                            .auto_shrink([false, false])
                                                            .show(ui, |ui| {
                                                                ui.set_min_width(right_w);
                                                                ui.set_max_width(right_w);
                                                                match self.active_tab {
                                                                    Tab::Background => {
                                                                        self.render_background_tab(
                                                                            ui,
                                                                            &ctx,
                                                                            p,
                                                                            drag_hovering,
                                                                        );
                                                                    }
                                                                    Tab::Color => {
                                                                        self.render_color_tab(
                                                                            ui, p,
                                                                        );
                                                                    }
                                                                    Tab::Camera => {
                                                                        self.render_camera_tab(
                                                                            ui, p,
                                                                        );
                                                                    }
                                                                    _ => {}
                                                                }
                                                            });
                                                    },
                                                );
                                            },
                                        );
                                    } else {
                                        egui::ScrollArea::vertical()
                                            .id_salt("scroll_stacked")
                                            .max_height(body_h)
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                ui.set_max_width(avail_w);
                                                self.render_preview_card(
                                                    ui,
                                                    p,
                                                    out_fps,
                                                    drag_hovering,
                                                    190.0,
                                                    320.0,
                                                );
                                                ui.add_space(12.0);
                                                match self.active_tab {
                                                    Tab::Background => {
                                                        self.render_background_tab(
                                                            ui,
                                                            &ctx,
                                                            p,
                                                            drag_hovering,
                                                        );
                                                    }
                                                    Tab::Color => {
                                                        self.render_color_tab(ui, p);
                                                    }
                                                    Tab::Camera => {
                                                        self.render_camera_tab(ui, p);
                                                    }
                                                    _ => {}
                                                }
                                            });
                                    }
                                }
                                Tab::Settings => {
                                    egui::ScrollArea::vertical()
                                        .id_salt("scroll_settings")
                                        .max_height(body_h)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.set_min_width(avail_w);
                                            ui.set_max_width(avail_w);
                                            self.render_settings_tab(ui, &ctx, p);
                                        });
                                }
                                Tab::About => {
                                    egui::ScrollArea::vertical()
                                        .id_salt("scroll_about")
                                        .max_height(body_h)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.set_min_width(avail_w);
                                            ui.set_max_width(avail_w);
                                            self.render_about_tab(ui, &ctx, p);
                                        });
                                }
                            }
                        },
                    );
                });
            });

        // Crisp 1px outer frame border over rounded viewport
        titlebar::paint_window_border(&ctx, p, maximized, rounded);

        // Full-window drag-and-drop scrim overlay so dragging works on every tab.
        if drag_hovering {
            let win_rect = ctx.content_rect();
            let outer_r = if maximized || !rounded {
                0
            } else {
                WINDOW_CORNER_RADIUS as u8
            };
            let overlay = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("rb_drop_overlay"),
            ));
            let scrim = if p.is_dark {
                Color32::from_rgba_unmultiplied(10, 12, 16, 215)
            } else {
                Color32::from_rgba_unmultiplied(247, 245, 242, 225)
            };
            overlay.rect_filled(win_rect, CornerRadius::same(outer_r), scrim);
            let inner = win_rect.shrink(20.0);
            overlay.rect_filled(inner, CornerRadius::same(8), p.accent_primary_glow);
            paint_dashed_rect(&overlay, inner, 8.0, Stroke::new(2.0, p.accent_primary));
            overlay.text(
                Pos2::new(win_rect.center().x, win_rect.center().y - 10.0),
                egui::Align2::CENTER_CENTER,
                "Drop image to set background",
                bold_font(18.0),
                p.text_primary,
            );
            overlay.text(
                Pos2::new(win_rect.center().x, win_rect.center().y + 16.0),
                egui::Align2::CENTER_CENTER,
                "PNG · JPEG · WebP",
                sans_font(12.5),
                p.text_muted,
            );
        }

        self.tray.sync_state(self.current_tray_state());

        if self.engine.is_running()
            || self.file_picker_rx.is_some()
            || self.thumb_loader_rx.is_some()
        {
            let interval = if self.engine.preview_enabled() && self.engine.is_running() {
                Duration::from_millis(33)
            } else {
                Duration::from_millis(150)
            };
            ctx.request_repaint_after(interval);
        }
    }

    fn on_exit(&mut self) {
        self.engine.stop();
        self.tray.stop();
        self.single_instance.shutdown();
    }
}

fn parse_pasted_image_paths(raw: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "copy" || trimmed == "cut" {
            continue;
        }

        let candidate = if let Some(rest) = trimmed.strip_prefix("file://") {
            let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
            let decoded = percent_encoding::percent_decode_str(path_part)
                .decode_utf8_lossy()
                .into_owned();
            PathBuf::from(decoded)
        } else {
            let unquoted = trimmed
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| {
                    trimmed
                        .strip_prefix('\'')
                        .and_then(|s| s.strip_suffix('\''))
                })
                .unwrap_or(trimmed);
            PathBuf::from(unquoted)
        };

        let is_image = candidate
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "webp"
                )
            });
        if is_image && candidate.is_file() && seen.insert(candidate.clone()) {
            out.push(candidate);
        }
    }

    out
}

fn unipolar_color_row(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    hint: Option<&str>,
    val: &mut u8,
) -> bool {
    let mut changed = false;
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(label)
                    .font(sans_font(13.5))
                    .color(p.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                static_tag(ui, p, &format!("{val}%"));
                if *val != 0
                    && chiseled_button(
                        ui,
                        p,
                        "Reset",
                        ButtonVariant::Secondary,
                        ButtonSize::Compact,
                        true,
                    )
                    .clicked()
                {
                    *val = 0;
                    changed = true;
                }
            });
        });
        if let Some(hint) = hint {
            ui.add_space(1.0);
            helper_text(ui, p, hint);
        }
        ui.add_space(4.0);
        if tactile_slider_pct(ui, p, val) {
            changed = true;
        }
    });
    changed
}

fn bipolar_color_row(ui: &mut egui::Ui, p: &Palette, label: &str, val: &mut i8) -> bool {
    let mut changed = false;
    ui.push_id(label, |ui| {
        let formatted = if *val > 0 {
            format!("+{val}")
        } else {
            format!("{val}")
        };
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(label)
                    .font(sans_font(13.5))
                    .color(p.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                static_tag(ui, p, &formatted);
                if *val != 0
                    && chiseled_button(
                        ui,
                        p,
                        "Reset",
                        ButtonVariant::Secondary,
                        ButtonSize::Compact,
                        true,
                    )
                    .clicked()
                {
                    *val = 0;
                    changed = true;
                }
            });
        });
        ui.add_space(4.0);
        if tactile_slider_bipolar(ui, p, val) {
            changed = true;
        }
    });
    changed
}

fn active_effect_label(fx: &FxSettings, bg_label: Option<&str>) -> String {
    let color_active = !fx.color.is_identity();
    if fx.bg_mode == BgMode::None {
        return if color_active {
            "Color".into()
        } else {
            "Original".into()
        };
    }
    let base = match fx.bg_mode {
        BgMode::None => unreachable!(),
        BgMode::Blur => {
            let pct = ((fx.blur_strength as u32 * 100 + 127) / 255) as u8;
            format!("Blur {pct}%")
        }
        BgMode::Color => SOLID_COLOR_PRESETS
            .iter()
            .find(|&&(_, rgb)| rgb == fx.bg_color)
            .map(|&(name, _)| name.to_string())
            .unwrap_or_else(|| {
                format!(
                    "#{:02X}{:02X}{:02X}",
                    fx.bg_color[0], fx.bg_color[1], fx.bg_color[2]
                )
            }),
        BgMode::Image => {
            let name = truncate_label(bg_label.unwrap_or("Image"), 18);
            if fx.bg_image_blur > 0 {
                let pct = ((fx.bg_image_blur as u32 * 100 + 127) / 255) as u8;
                format!("{name} · {pct}%")
            } else {
                name
            }
        }
    };
    if color_active {
        format!("{base} · Color")
    } else {
        base
    }
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let prefix: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn open_external_url(url: &'static str) {
    let _ = std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn browser_flag_row(
    ui: &mut egui::Ui,
    p: &Palette,
    browser_label: &str,
    flag_text: &str,
    copied: bool,
) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(browser_label)
                    .font(sans_font(12.0))
                    .color(p.text_muted),
            );
            ui.label(
                egui::RichText::new(flag_text)
                    .font(mono_font(12.0))
                    .color(p.text_secondary),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if chiseled_button(
                ui,
                p,
                if copied { "Copied!" } else { "Copy" },
                if copied {
                    ButtonVariant::Success
                } else {
                    ButtonVariant::Secondary
                },
                ButtonSize::Compact,
                true,
            )
            .clicked()
            {
                clicked = true;
            }
        });
    });
    clicked
}

fn row_divider(ui: &mut egui::Ui, p: &Palette) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), egui::Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(rect.left(), rect.center().y),
            Pos2::new(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0, p.border_default),
    );
}

fn kv_aligned_row(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str, mono: bool) {
    ui.horizontal(|ui| {
        let (label_rect, _) =
            ui.allocate_exact_size(Vec2::new(ABOUT_LABEL_W, 24.0), egui::Sense::hover());
        ui.painter().text(
            Pos2::new(label_rect.left(), label_rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            sans_font(13.0),
            p.text_muted,
        );
        ui.add_space(ABOUT_LABEL_GAP);
        ui.label(
            egui::RichText::new(value)
                .font(if mono {
                    mono_font(12.5)
                } else {
                    bold_font(13.5)
                })
                .color(if mono {
                    p.text_secondary
                } else {
                    p.text_primary
                }),
        );
    });
}

fn has_non_default_fx(fx: &FxSettings) -> bool {
    *fx != FxSettings::default()
}

fn kv_tag_row(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(sans_font(13.0))
                .color(p.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            static_tag(ui, p, value);
        });
    });
}

fn kv_badge_row(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    badge: &str,
    tone: BadgeTone,
    with_dot: bool,
) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(sans_font(13.0))
                .color(p.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            status_badge(ui, p, badge, tone, with_dot);
        });
    });
}

fn friendly_pipewire_status(running: bool, state: &SinkState) -> (&'static str, BadgeTone) {
    if !running {
        return ("Stopped", BadgeTone::Neutral);
    }
    match state {
        SinkState::Streaming { .. } => ("In use", BadgeTone::Success),
        SinkState::Error(_) | SinkState::NotDetected => ("Unavailable", BadgeTone::Error),
        SinkState::WaitingForConsumer | SinkState::Paused => ("Ready", BadgeTone::Info),
        SinkState::Stopped => ("Stopped", BadgeTone::Neutral),
    }
}

fn should_show_loopback_row(loopback_available: bool, state: &SinkState) -> bool {
    loopback_available || !matches!(state, SinkState::NotDetected)
}

fn friendly_loopback_status(state: &SinkState) -> (&'static str, BadgeTone) {
    match state {
        SinkState::NotDetected => ("Not installed", BadgeTone::Neutral),
        SinkState::Stopped => ("Stopped", BadgeTone::Neutral),
        SinkState::WaitingForConsumer | SinkState::Paused => ("Ready", BadgeTone::Info),
        SinkState::Streaming { .. } => ("Active", BadgeTone::Success),
        SinkState::Error(_) => ("Unavailable", BadgeTone::Error),
    }
}

fn seg_needed_for_fx(fx: &FxSettings) -> bool {
    fx.bg_mode != BgMode::None || (!fx.color.is_identity() && !fx.color.apply_to_bg)
}

fn same_color_sliders(a: ColorSettings, b: ColorSettings) -> bool {
    a.radiance == b.radiance
        && a.brightness == b.brightness
        && a.contrast == b.contrast
        && a.saturation == b.saturation
        && a.warmth == b.warmth
}

fn friendly_cutout_status(fx: &FxSettings, seg_status: &str) -> (&'static str, BadgeTone) {
    if !seg_needed_for_fx(fx) {
        return ("Off", BadgeTone::Neutral);
    }
    let lower = seg_status.to_ascii_lowercase();
    if lower == "running" {
        ("Active", BadgeTone::Success)
    } else if lower.contains("fail") || lower.contains("error") {
        ("Unavailable", BadgeTone::Error)
    } else {
        ("Standby", BadgeTone::Info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_status_maps_cleanly() {
        assert_eq!(
            friendly_pipewire_status(
                false,
                &SinkState::Streaming {
                    detail: "720p".into()
                }
            ),
            ("Stopped", BadgeTone::Neutral)
        );
        assert_eq!(
            friendly_pipewire_status(
                true,
                &SinkState::Streaming {
                    detail: "720p".into()
                }
            ),
            ("In use", BadgeTone::Success)
        );
        assert_eq!(
            friendly_pipewire_status(true, &SinkState::Paused),
            ("Ready", BadgeTone::Info)
        );
        assert_eq!(
            friendly_loopback_status(&SinkState::NotDetected),
            ("Not installed", BadgeTone::Neutral)
        );
        assert!(!should_show_loopback_row(false, &SinkState::NotDetected));
        assert!(should_show_loopback_row(true, &SinkState::NotDetected));
        assert!(should_show_loopback_row(false, &SinkState::Stopped));
        assert_eq!(
            friendly_loopback_status(&SinkState::Streaming {
                detail: "YUY2".into()
            }),
            ("Active", BadgeTone::Success)
        );
        assert_eq!(
            friendly_cutout_status(&FxSettings::default(), "Running"),
            ("Off", BadgeTone::Neutral)
        );
        assert_eq!(
            friendly_cutout_status(
                &FxSettings {
                    bg_mode: BgMode::Blur,
                    ..Default::default()
                },
                "Running"
            ),
            ("Active", BadgeTone::Success)
        );
        assert_eq!(
            friendly_cutout_status(
                &FxSettings {
                    color: ColorSettings {
                        radiance: 35,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "Running"
            ),
            ("Active", BadgeTone::Success)
        );
        assert_eq!(
            friendly_cutout_status(
                &FxSettings {
                    color: ColorSettings {
                        radiance: 35,
                        apply_to_bg: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "Running"
            ),
            ("Off", BadgeTone::Neutral)
        );
    }

    #[test]
    fn has_non_default_fx_detects_changes() {
        assert!(!has_non_default_fx(&FxSettings::default()));
        assert!(has_non_default_fx(&FxSettings {
            mirror: true,
            ..Default::default()
        }));
        assert!(has_non_default_fx(&FxSettings {
            bg_mode: BgMode::Blur,
            blur_strength: 128,
            ..Default::default()
        }));
        assert!(has_non_default_fx(&FxSettings {
            bg_image_blur: 64,
            ..Default::default()
        }));
        assert!(has_non_default_fx(&FxSettings {
            color: ColorSettings {
                radiance: 30,
                ..Default::default()
            },
            ..Default::default()
        }));
        assert!(has_non_default_fx(&FxSettings {
            color: ColorSettings {
                saturation: -50,
                ..Default::default()
            },
            ..Default::default()
        }));
    }

    #[test]
    fn active_effect_label_includes_color() {
        let base = FxSettings::default();
        assert_eq!(active_effect_label(&base, None), "Original");

        let color_only = FxSettings {
            color: ColorSettings {
                radiance: 40,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(active_effect_label(&color_only, None), "Color");

        let blur_and_color = FxSettings {
            bg_mode: BgMode::Blur,
            blur_strength: 128,
            color: ColorSettings {
                saturation: -100,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            active_effect_label(&blur_and_color, None),
            "Blur 50% · Color"
        );
    }

    #[test]
    fn parses_pasted_image_file_uris_and_plain_paths() {
        let base =
            std::env::temp_dir().join(format!("rustbooth_paste_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("My Wallpapers");
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("desk view.png");
        let webp = dir.join("room.webp");
        let txt = dir.join("notes.txt");
        std::fs::write(&png, b"png").unwrap();
        std::fs::write(&webp, b"webp").unwrap();
        std::fs::write(&txt, b"txt").unwrap();

        let uri = format!("file://{}", png.to_string_lossy().replace(' ', "%20"));
        let raw = format!(
            "copy\n{uri}\r\n\"{}\"\n{}\n/nonexistent/photo.jpg\n",
            webp.display(),
            txt.display()
        );
        assert_eq!(parse_pasted_image_paths(&raw), vec![png, webp]);

        let _ = std::fs::remove_dir_all(&base);
    }
}

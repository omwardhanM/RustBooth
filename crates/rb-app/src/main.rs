mod bg_loader;
mod engine;
mod gui;
mod instance;
mod tray;
mod ui;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use rb_core::VideoMode;
use rb_fx::{BgMode, ColorSettings, FxSettings, SegViewMode, SOLID_COLOR_PRESETS};

use crate::bg_loader::BgPreset;
use crate::engine::Engine;
use crate::gui::RustBoothApp;
use crate::instance::SingleInstance;

struct CliArgs {
    version: bool,
    help: bool,
    headless: bool,
    smoke_test: bool,
    mirror: bool,
    flip_vertical: bool,
    device: Option<String>,
    duration_secs: Option<u64>,
    seg: bool,
    seg_view: SegViewMode,
    blur_pct: Option<u8>,
    bg_color: Option<[u8; 3]>,
    bg_preset: Option<BgPreset>,
    bg_image: Option<PathBuf>,
    color: ColorSettings,
}

fn next_signed_pct<I: Iterator<Item = String>>(args: &mut I, flag: &str) -> Result<i8> {
    let val = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing value for {flag}"))?;
    let n = val
        .parse::<i8>()
        .map_err(|_| anyhow::anyhow!("invalid integer for {flag}: {val}"))?;
    if !(-100..=100).contains(&n) {
        anyhow::bail!("{flag} must be in -100..=100 (got {n})");
    }
    Ok(n)
}

fn next_value<I: Iterator<Item = String>>(args: &mut I, flag: &str) -> Result<String> {
    let val = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing value for {flag}"))?;
    if val.starts_with('-') {
        anyhow::bail!("invalid value for {flag}: {val}");
    }
    Ok(val)
}

fn parse_hex_color(s: &str) -> Result<[u8; 3]> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if hex.len() != 6 || !hex.is_ascii() {
        anyhow::bail!("expected 6-digit hex color (e.g. 1e222a or #1e222a), got: {s}");
    }
    let r = u8::from_str_radix(&hex[0..2], 16)
        .map_err(|_| anyhow::anyhow!("invalid hex color: {s}"))?;
    let g = u8::from_str_radix(&hex[2..4], 16)
        .map_err(|_| anyhow::anyhow!("invalid hex color: {s}"))?;
    let b = u8::from_str_radix(&hex[4..6], 16)
        .map_err(|_| anyhow::anyhow!("invalid hex color: {s}"))?;
    Ok([r, g, b])
}

fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> Result<CliArgs> {
    let mut parsed = CliArgs {
        version: false,
        help: false,
        headless: false,
        smoke_test: false,
        mirror: false,
        flip_vertical: false,
        device: None,
        duration_secs: None,
        seg: false,
        seg_view: SegViewMode::Off,
        blur_pct: None,
        bg_color: None,
        bg_preset: None,
        bg_image: None,
        color: ColorSettings::default(),
    };
    let mut args = iter.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" | "-V" | "-v" => parsed.version = true,
            "--help" | "-h" => parsed.help = true,
            "--headless" => parsed.headless = true,
            "--smoke-test" => parsed.smoke_test = true,
            "--mirror" => parsed.mirror = true,
            "--flip" => parsed.flip_vertical = true,
            "--seg" => parsed.seg = true,
            "--device" => parsed.device = Some(next_value(&mut args, "--device")?),
            "--seg-view" => {
                let val = next_value(&mut args, "--seg-view")?;
                parsed.seg_view = SegViewMode::from_slug(&val)
                    .ok_or_else(|| anyhow::anyhow!("unknown --seg-view: {val}"))?;
            }
            "--blur" => {
                let val = next_value(&mut args, "--blur")?;
                let pct = val
                    .parse::<u8>()
                    .map_err(|_| anyhow::anyhow!("invalid integer for --blur: {val}"))?;
                if pct > 100 {
                    anyhow::bail!("--blur must be in 0..=100 (got {pct})");
                }
                parsed.blur_pct = Some(pct);
            }
            "--bg-color" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("missing value for --bg-color"))?;
                parsed.bg_color = Some(parse_hex_color(&val)?);
            }
            "--bg-preset" => {
                let val = next_value(&mut args, "--bg-preset")?;
                parsed.bg_preset = Some(
                    BgPreset::from_slug(&val)
                        .ok_or_else(|| anyhow::anyhow!("unknown --bg-preset: {val}"))?,
                );
            }
            "--bg-image" => {
                let val = next_value(&mut args, "--bg-image")?;
                parsed.bg_image = Some(PathBuf::from(val));
            }
            "--radiance" => {
                let val = next_value(&mut args, "--radiance")?;
                let pct = val
                    .parse::<u8>()
                    .map_err(|_| anyhow::anyhow!("invalid integer for --radiance: {val}"))?;
                if pct > 100 {
                    anyhow::bail!("--radiance must be in 0..=100 (got {pct})");
                }
                parsed.color.radiance = pct;
            }
            "--brightness" => parsed.color.brightness = next_signed_pct(&mut args, "--brightness")?,
            "--contrast" => parsed.color.contrast = next_signed_pct(&mut args, "--contrast")?,
            "--saturation" => parsed.color.saturation = next_signed_pct(&mut args, "--saturation")?,
            "--warmth" => parsed.color.warmth = next_signed_pct(&mut args, "--warmth")?,
            "--color-apply-bg" => parsed.color.apply_to_bg = true,
            "--duration" => {
                let val = next_value(&mut args, "--duration")?;
                let secs = val
                    .parse::<u64>()
                    .map_err(|_| anyhow::anyhow!("invalid integer for --duration: {val}"))?;
                parsed.duration_secs = Some(secs);
            }
            other => anyhow::bail!("unknown argument: {other} (try --help)"),
        }
    }
    Ok(parsed)
}

const APP_ID: &str = "rustbooth";

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = parse_args(std::env::args().skip(1))?;
    if cli.help {
        println!(
            "rustbooth {}\n\nUsage: rustbooth [OPTIONS]\n\n  --device <PATH>         Select physical camera (e.g. /dev/video0)\n  --mirror                Mirror video horizontally\n  --flip                  Flip video vertically\n  --seg                   Enable RVM FP16 segmentation\n  --seg-view <MODE>       Debug view (off|mask|overlay|cutout); implies --seg\n  --blur <0..=100>        Enable background blur strength (%); implies --seg\n  --bg-color <RRGGBB>     Solid background color (e.g. 1e222a); implies --seg\n  --bg-preset <NAME>      Preset backdrop (office|home|studio|nature); implies --seg\n  --bg-image <PATH>       Custom background image (PNG/JPEG/WebP); implies --seg\n  --radiance <0..=100>    Balanced brightness and contrast boost (%)\n  --brightness <-100..100> Adjust brightness\n  --contrast <-100..100>  Adjust contrast\n  --saturation <-100..100> Adjust saturation (-100 = grayscale)\n  --warmth <-100..100>    Adjust color temperature (negative = cooler)\n  --color-apply-bg        Also apply color adjustments to the background\n  --headless              Run without GUI window\n  --duration <SECS>       Stop headless mode after SECS seconds\n  --smoke-test            Verify PipeWire registration without webcam\n  -V, --version           Print version\n  -h, --help              Print help",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    if cli.version {
        println!("rustbooth {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let (bg_mode, blur_strength, bg_image_blur, bg_color) = if let Some(rgb) = cli.bg_color {
        (BgMode::Color, 0, 0, rgb)
    } else if cli.bg_image.is_some() || cli.bg_preset.is_some() {
        let img_blur = cli
            .blur_pct
            .map(|pct| ((pct as u32 * 255 + 50) / 100) as u8)
            .unwrap_or(0);
        (BgMode::Image, 0, img_blur, SOLID_COLOR_PRESETS[0].1)
    } else if let Some(pct) = cli.blur_pct {
        (
            if pct > 0 { BgMode::Blur } else { BgMode::None },
            ((pct as u32 * 255 + 50) / 100) as u8,
            0,
            SOLID_COLOR_PRESETS[0].1,
        )
    } else {
        (BgMode::None, 0, 0, SOLID_COLOR_PRESETS[0].1)
    };
    let initial_seg = cli.seg
        || cli.seg_view != SegViewMode::Off
        || bg_mode != BgMode::None
        || (!cli.color.is_identity() && !cli.color.apply_to_bg);
    let initial_fx = FxSettings {
        mirror: cli.mirror,
        flip_vertical: cli.flip_vertical,
        seg_view: cli.seg_view,
        apply_seg_to_output: cli.headless && cli.seg_view != SegViewMode::Off,
        bg_mode,
        blur_strength,
        bg_image_blur,
        bg_color,
        color: cli.color,
    };

    if cli.smoke_test {
        return run_smoke_test(cli.device.as_deref(), initial_fx, initial_seg);
    }
    if cli.headless {
        return run_headless(
            cli.device.as_deref(),
            cli.duration_secs,
            initial_fx,
            initial_seg,
            cli.bg_preset,
            cli.bg_image,
        );
    }

    let Some(single_instance) = SingleInstance::acquire() else {
        return Ok(());
    };

    let device = cli.device;
    let initial_preset = cli.bg_preset;
    let initial_bg_image = cli.bg_image;
    let app_icon = bg_loader::load_app_icon();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("RustBooth")
        .with_inner_size([1080.0, 640.0])
        .with_min_inner_size([720.0, 520.0])
        .with_decorations(false)
        .with_transparent(true)
        .with_app_id(APP_ID);
    if let Some(ref icon) = app_icon {
        // Use a 128×128 window icon (64 KiB) so X11 `_NET_WM_ICON` stays crisp at 2× dock
        // scaling while fitting comfortably under even non-BIG-REQUESTS 256 KiB X11 limits.
        let win_icon_size = 128usize;
        let rgba = if icon.width as usize > win_icon_size || icon.height as usize > win_icon_size {
            bg_loader::downsample_rgba(
                &icon.data,
                icon.width as usize,
                icon.height as usize,
                win_icon_size,
                win_icon_size,
            )
        } else {
            icon.data.clone()
        };
        let (w, h) = if icon.width as usize > win_icon_size || icon.height as usize > win_icon_size
        {
            (win_icon_size as u32, win_icon_size as u32)
        } else {
            (icon.width, icon.height)
        };
        viewport = viewport.with_icon(egui::IconData {
            rgba,
            width: w,
            height: h,
        });
    }
    // Prefer X11/XWayland when DISPLAY is set because winit 0.30's native Wayland
    // backend lacks drag-and-drop (wl_data_device) and window hide/show (Visible(false)).
    let event_loop_builder: Option<eframe::EventLoopBuilderHook> = Some(Box::new(|builder| {
        let forced = std::env::var("WINIT_UNIX_BACKEND").ok();
        let display = std::env::var("DISPLAY").ok();
        match select_unix_backend(forced.as_deref(), display.as_deref()) {
            UnixBackend::X11 => {
                use winit::platform::x11::EventLoopBuilderExtX11 as _;
                builder.with_x11();
            }
            UnixBackend::Wayland => {
                use winit::platform::wayland::EventLoopBuilderExtWayland as _;
                builder.with_wayland();
            }
            UnixBackend::Default => {}
        }
    }));
    let options = eframe::NativeOptions {
        viewport,
        event_loop_builder,
        ..Default::default()
    };

    eframe::run_native(
        "RustBooth",
        options,
        Box::new(move |cc| {
            let wm_class_ok = set_x11_wm_class(cc, APP_ID, APP_ID);
            tracing::debug!("set_x11_wm_class={wm_class_ok}");
            ui::theme::configure_fonts(&cc.egui_ctx);
            let hide_supported = supports_window_hide(cc);
            let app = RustBoothApp::new(
                &cc.egui_ctx,
                device.as_deref(),
                initial_fx,
                initial_seg,
                initial_preset,
                initial_bg_image,
                app_icon,
                hide_supported,
                single_instance,
            );
            ui::theme::apply_visuals(&cc.egui_ctx, app.initial_palette());
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe failed: {e}"))?;
    Ok(())
}

fn supports_window_hide(cc: &eframe::CreationContext<'_>) -> bool {
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    !matches!(
        cc.display_handle().map(|h| h.as_raw()),
        Ok(RawDisplayHandle::Wayland(_))
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnixBackend {
    X11,
    Wayland,
    Default,
}

fn select_unix_backend(winit_backend: Option<&str>, display: Option<&str>) -> UnixBackend {
    if let Some(val) = winit_backend.map(str::trim).filter(|s| !s.is_empty()) {
        if val.eq_ignore_ascii_case("x11") {
            return UnixBackend::X11;
        }
        if val.eq_ignore_ascii_case("wayland") {
            return UnixBackend::Wayland;
        }
    }
    if display.is_some_and(|d| !d.trim().is_empty()) {
        UnixBackend::X11
    } else {
        UnixBackend::Default
    }
}

/// Ensures both X11 `WM_CLASS` strings (`instance`, `class`) equal `APP_ID`.
/// `egui-winit 0.38` passes `with_name(app_id, "")`, leaving the instance part empty,
/// which prevents docks and Gear Lever launchers from grouping the running window.
fn set_x11_wm_class(cc: &eframe::CreationContext<'_>, instance: &str, class: &str) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};

    let handle = match cc.window_handle() {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("set_x11_wm_class: window_handle failed: {e}");
            return false;
        }
    };
    let window_id: u32 = match handle.as_raw() {
        RawWindowHandle::Xlib(h) => match u32::try_from(h.window) {
            Ok(id) if id != 0 => id,
            _ => {
                tracing::warn!("set_x11_wm_class: invalid Xlib window id {}", h.window);
                return false;
            }
        },
        RawWindowHandle::Xcb(h) => h.window.get(),
        _ => return true,
    };
    let (conn, _) = match x11rb::rust_connection::RustConnection::connect(None) {
        Ok(pair) => pair,
        Err(e) => {
            tracing::warn!("set_x11_wm_class: X11 connect failed: {e}");
            return false;
        }
    };
    let mut payload = Vec::with_capacity(instance.len() + class.len() + 2);
    payload.extend_from_slice(instance.as_bytes());
    payload.push(0);
    payload.extend_from_slice(class.as_bytes());
    payload.push(0);
    let cookie = match conn.change_property(
        PropMode::REPLACE,
        window_id,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        8,
        payload.len() as u32,
        &payload,
    ) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("set_x11_wm_class: change_property send failed: {e}");
            return false;
        }
    };
    if let Err(e) = cookie.check() {
        tracing::warn!("set_x11_wm_class: X11 rejected WM_CLASS on {window_id:#x}: {e}");
        return false;
    }
    true
}

fn run_smoke_test(device: Option<&str>, initial_fx: FxSettings, initial_seg: bool) -> Result<()> {
    let mut engine = Engine::new(device, initial_fx, initial_seg);
    let ok = engine.start_outputs_only(VideoMode::HD_720P30);
    std::thread::sleep(Duration::from_millis(500));
    let status = engine.output_status();
    println!(
        "smoke_test pipewire={} v4l2loopback={} cameras={}",
        status.pipewire,
        status.v4l2loopback,
        engine.cameras().len()
    );
    engine.stop();
    if !ok {
        anyhow::bail!("PipeWire virtual camera failed to start");
    }
    Ok(())
}

fn run_headless(
    device: Option<&str>,
    duration_secs: Option<u64>,
    initial_fx: FxSettings,
    initial_seg: bool,
    initial_preset: Option<BgPreset>,
    initial_bg_image: Option<PathBuf>,
) -> Result<()> {
    let mut engine = Engine::new(device, initial_fx, initial_seg);
    if let Some(path) = initial_bg_image {
        engine
            .set_bg_image_file(&path)
            .map_err(|e| anyhow::anyhow!("failed to load --bg-image: {e}"))?;
    } else if let Some(preset) = initial_preset {
        engine
            .set_bg_preset(preset)
            .map_err(|e| anyhow::anyhow!("failed to load --bg-preset: {e}"))?;
    }
    engine
        .start(false)
        .map_err(|e| anyhow::anyhow!("failed to start headless virtual camera: {e}"))?;

    let started = Instant::now();
    let mut last_log = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        engine.sync_capture();
        if last_log.elapsed() >= Duration::from_secs(1) {
            let (cap_fps, out_fps) = engine.poll_fps();
            let status = engine.output_status();
            let seg = engine.seg_stats();
            tracing::info!(
                "cap={cap_fps:.1}fps out={out_fps:.1}fps cam={} seg={} ({:.1}ms) pw={} lb={}",
                if engine.is_capturing() { "on" } else { "off" },
                seg.status,
                seg.avg_ms,
                status.pipewire,
                status.v4l2loopback
            );
            last_log = Instant::now();
        }
        if let Some(max_s) = duration_secs {
            if started.elapsed().as_secs() >= max_s {
                break;
            }
        }
    }
    engine.stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_cli_flags() {
        assert!(parse_args(["--device".into()]).is_err());
        assert!(parse_args(["--device".into(), "--headless".into()]).is_err());
        assert!(parse_args(["--duration".into(), "abc".into()]).is_err());
        assert!(parse_args(["--seg-view".into(), "nope".into()]).is_err());
        assert!(parse_args(["--seg-model".into(), "rvm-fp16".into()]).is_err());
        assert!(parse_args(["--seg-bench".into(), "5".into()]).is_err());
        assert!(parse_args(["--models-dir".into(), "/tmp".into()]).is_err());
        assert!(parse_args(["--blur".into(), "101".into()]).is_err());
        assert!(parse_args(["--blur".into(), "-1".into()]).is_err());
        assert!(parse_args(["--blur".into(), "abc".into()]).is_err());
        assert!(parse_args(["--duration".into(), "-1".into()]).is_err());
        assert!(parse_args(["--bg-color".into(), "zzz".into()]).is_err());
        assert!(parse_args(["--bg-color".into(), "#12345".into()]).is_err());
        assert!(parse_args(["--bg-color".into(), "1234567".into()]).is_err());
        assert!(parse_args(["--bg-preset".into(), "mars".into()]).is_err());
        assert!(parse_args(["--radiance".into(), "101".into()]).is_err());
        assert!(parse_args(["--brightness".into(), "-101".into()]).is_err());
        assert!(parse_args(["--contrast".into(), "101".into()]).is_err());
        assert!(parse_args(["--saturation".into(), "abc".into()]).is_err());
        assert!(parse_args(["--warmth".into()]).is_err());
        assert!(parse_args(["--bogus".into()]).is_err());
    }

    #[test]
    fn desktop_and_appdata_metadata_match_app_id() {
        let desktop = include_str!("../../../assets/rustbooth.desktop");
        let appdata = include_str!("../../../assets/rustbooth.appdata.xml");

        assert!(desktop.contains(&format!("StartupWMClass={APP_ID}\n")));
        assert!(desktop.contains(&format!("Icon={APP_ID}\n")));
        assert!(desktop.contains("StartupNotify=true\n"));
        assert!(appdata.contains("<id>io.github.omwardhanm.rustbooth</id>"));
        assert!(appdata.contains(&format!(
            "<launchable type=\"desktop-id\">{APP_ID}.desktop</launchable>"
        )));
        assert!(appdata.contains("<project_license>GPL-3.0-only</project_license>"));
        assert!(appdata.contains(&format!("<binary>{APP_ID}</binary>")));
    }

    #[test]
    fn parses_valid_args() {
        let cli = parse_args([
            "--headless".into(),
            "--mirror".into(),
            "--flip".into(),
            "--device".into(),
            "/dev/video0".into(),
            "--duration".into(),
            "5".into(),
            "--seg".into(),
            "--seg-view".into(),
            "cutout".into(),
            "--blur".into(),
            "60".into(),
            "--bg-color".into(),
            "#1e222a".into(),
            "--bg-preset".into(),
            "office".into(),
            "--bg-image".into(),
            "/tmp/bg.webp".into(),
            "--radiance".into(),
            "45".into(),
            "--brightness".into(),
            "-20".into(),
            "--contrast".into(),
            "15".into(),
            "--saturation".into(),
            "-100".into(),
            "--warmth".into(),
            "30".into(),
            "--color-apply-bg".into(),
        ])
        .unwrap();
        assert!(cli.headless);
        assert!(cli.mirror);
        assert!(cli.flip_vertical);
        assert_eq!(cli.device.as_deref(), Some("/dev/video0"));
        assert_eq!(cli.duration_secs, Some(5));
        assert!(cli.seg);
        assert_eq!(cli.seg_view, SegViewMode::Cutout);
        assert_eq!(cli.blur_pct, Some(60));
        assert_eq!(cli.bg_color, Some([0x1E, 0x22, 0x2A]));
        assert_eq!(cli.bg_preset, Some(BgPreset::Office));
        assert_eq!(cli.bg_image, Some(PathBuf::from("/tmp/bg.webp")));
        assert_eq!(
            cli.color,
            ColorSettings {
                radiance: 45,
                brightness: -20,
                contrast: 15,
                saturation: -100,
                warmth: 30,
                apply_to_bg: true,
            }
        );
        assert!(parse_args(["-v".into()]).unwrap().version);
    }

    #[test]
    fn selects_unix_backend_correctly() {
        assert_eq!(select_unix_backend(None, Some(":0")), UnixBackend::X11);
        assert_eq!(select_unix_backend(Some(""), Some(":0")), UnixBackend::X11);
        assert_eq!(select_unix_backend(None, None), UnixBackend::Default);
        assert_eq!(select_unix_backend(None, Some("   ")), UnixBackend::Default);
        assert_eq!(
            select_unix_backend(Some("wayland"), Some(":0")),
            UnixBackend::Wayland
        );
        assert_eq!(
            select_unix_backend(Some("WAYLAND"), Some(":0")),
            UnixBackend::Wayland
        );
        assert_eq!(select_unix_backend(Some("x11"), None), UnixBackend::X11);
        assert_eq!(
            select_unix_backend(Some("X11"), Some(":99")),
            UnixBackend::X11
        );
    }
}

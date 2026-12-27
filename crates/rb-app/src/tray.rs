use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use eframe::egui;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{Icon, MenuItem, Status, ToolTip, Tray};
use rb_fx::BgImage;

use crate::bg_loader::downsample_rgba;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleWindow,
    ShowWindow,
    HideWindow,
    ToggleStartStop,
    TogglePreview,
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrayState {
    pub window_visible: bool,
    pub hide_supported: bool,
    pub running: bool,
    pub capturing: bool,
    pub preview: bool,
    pub has_camera: bool,
}

impl TrayState {
    fn status_text(self) -> &'static str {
        if !self.running {
            "Status: Stopped"
        } else if self.capturing {
            "Status: Live"
        } else {
            "Status: Ready"
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayBadge {
    Stopped,
    Ready,
    Live,
}

impl TrayBadge {
    fn from_state(state: TrayState) -> Self {
        if !state.running {
            Self::Stopped
        } else if state.capturing {
            Self::Live
        } else {
            Self::Ready
        }
    }

    fn rgb(self) -> [u8; 3] {
        match self {
            Self::Stopped => [0x6B, 0x72, 0x80],
            Self::Ready => [0x38, 0xBD, 0xF8],
            Self::Live => [0x10, 0xB9, 0x81],
        }
    }
}

#[derive(Clone, Default)]
struct TrayPixmaps {
    stopped: Vec<Icon>,
    ready: Vec<Icon>,
    live: Vec<Icon>,
}

impl TrayPixmaps {
    fn has_icons(&self) -> bool {
        !self.stopped.is_empty()
    }

    fn for_badge(&self, badge: TrayBadge) -> &[Icon] {
        match badge {
            TrayBadge::Stopped => &self.stopped,
            TrayBadge::Ready => &self.ready,
            TrayBadge::Live => &self.live,
        }
    }
}

struct RustBoothTray {
    state: TrayState,
    pixmaps: TrayPixmaps,
    tx: Sender<TrayCommand>,
    ctx: egui::Context,
}

impl RustBoothTray {
    fn send(&self, cmd: TrayCommand) {
        let _ = self.tx.send(cmd);
        self.ctx.request_repaint();
    }
}

impl Tray for RustBoothTray {
    fn id(&self) -> String {
        "rustbooth".into()
    }

    fn title(&self) -> String {
        "RustBooth".into()
    }

    fn status(&self) -> Status {
        Status::Active
    }

    fn icon_name(&self) -> String {
        if self.pixmaps.has_icons() {
            String::new()
        } else {
            "rustbooth".into()
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.pixmaps
            .for_badge(TrayBadge::from_state(self.state))
            .to_vec()
    }

    fn tool_tip(&self) -> ToolTip {
        let description = if !self.state.running {
            "Virtual camera stopped"
        } else if self.state.capturing {
            "Virtual camera live"
        } else {
            "Virtual camera ready"
        };
        ToolTip {
            title: "RustBooth".into(),
            description: description.into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        let cmd = if self.state.hide_supported {
            TrayCommand::ToggleWindow
        } else {
            TrayCommand::ShowWindow
        };
        self.send(cmd);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let (vis_label, vis_cmd) = if !self.state.hide_supported {
            ("Focus Window", TrayCommand::ShowWindow)
        } else if self.state.window_visible {
            ("Hide RustBooth", TrayCommand::HideWindow)
        } else {
            ("Show RustBooth", TrayCommand::ShowWindow)
        };
        let stream_label = if self.state.running {
            "Stop Virtual Camera"
        } else {
            "Start Virtual Camera"
        };
        let stream_enabled = self.state.running || self.state.has_camera;

        vec![
            StandardItem {
                label: self.state.status_text().into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: vis_label.into(),
                activate: Box::new(move |this: &mut Self, _| this.send(vis_cmd)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: stream_label.into(),
                enabled: stream_enabled,
                activate: Box::new(|this: &mut Self, _| this.send(TrayCommand::ToggleStartStop)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Live Preview".into(),
                checked: self.state.preview,
                activate: Box::new(|this: &mut Self, _| this.send(TrayCommand::TogglePreview)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit RustBooth".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|this: &mut Self, _| this.send(TrayCommand::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Manages the optional pure-Rust StatusNotifierItem (`ksni`) system tray service.
pub struct TrayController {
    handle: Option<Handle<RustBoothTray>>,
    rx: Option<Receiver<TrayCommand>>,
    last_state: Option<TrayState>,
    pixmaps: TrayPixmaps,
    unavailable_reason: Option<String>,
}

impl TrayController {
    pub fn new(app_icon: Option<&BgImage>) -> Self {
        let pixmaps = app_icon.map(build_tray_pixmaps).unwrap_or_default();
        Self {
            handle: None,
            rx: None,
            last_state: None,
            pixmaps,
            unavailable_reason: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_stopped())
    }

    pub fn unavailable_reason(&self) -> Option<&str> {
        self.unavailable_reason.as_deref()
    }

    pub fn start(&mut self, ctx: &egui::Context, initial_state: TrayState) {
        if self.is_active() {
            self.sync_state(initial_state);
            return;
        }
        let (tx, rx) = mpsc::channel();
        let tray = RustBoothTray {
            state: initial_state,
            pixmaps: self.pixmaps.clone(),
            tx,
            ctx: ctx.clone(),
        };
        match tray.spawn() {
            Ok(handle) => {
                self.handle = Some(handle);
                self.rx = Some(rx);
                self.last_state = Some(initial_state);
                self.unavailable_reason = None;
                tracing::info!("System tray icon registered");
            }
            Err(err) => {
                self.handle = None;
                self.rx = None;
                self.unavailable_reason = Some(err.to_string());
                tracing::warn!("System tray unavailable: {err}");
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown().wait();
        }
        self.rx = None;
        self.last_state = None;
    }

    pub fn sync_state(&mut self, state: TrayState) {
        if self.last_state == Some(state) {
            return;
        }
        self.last_state = Some(state);
        if let Some(handle) = &self.handle {
            let _ = handle.update(|t| {
                t.state = state;
            });
        }
    }

    pub fn poll_commands(&mut self) -> Vec<TrayCommand> {
        let mut cmds = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(cmd) => cmds.push(cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.handle = None;
            self.rx = None;
        }
        cmds
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_tray_pixmaps(icon: &BgImage) -> TrayPixmaps {
    let mut pixmaps = TrayPixmaps {
        stopped: Vec::with_capacity(2),
        ready: Vec::with_capacity(2),
        live: Vec::with_capacity(2),
    };
    for &size in &[32usize, 64usize] {
        let base = if icon.width as usize == size && icon.height as usize == size {
            icon.data.clone()
        } else {
            downsample_rgba(
                &icon.data,
                icon.width as usize,
                icon.height as usize,
                size,
                size,
            )
        };
        for (target, badge) in [
            (&mut pixmaps.stopped, TrayBadge::Stopped),
            (&mut pixmaps.ready, TrayBadge::Ready),
            (&mut pixmaps.live, TrayBadge::Live),
        ] {
            let mut badged = base.clone();
            paint_status_badge(&mut badged, size, size, badge.rgb());
            target.push(Icon {
                width: size as i32,
                height: size as i32,
                data: rgba_to_argb32(&badged),
            });
        }
    }
    pixmaps
}

fn paint_status_badge(rgba: &mut [u8], w: usize, h: usize, dot_rgb: [u8; 3]) {
    let radius = (w as f32 * 0.16).max(4.0);
    let border_radius = radius + 2.0;
    let cx = w as f32 - border_radius - 1.0;
    let cy = h as f32 - border_radius - 1.0;
    let ring_rgb = [0x11_u8, 0x13, 0x18];

    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * w + x) * 4;
            if dist <= radius {
                rgba[idx..idx + 4].copy_from_slice(&[dot_rgb[0], dot_rgb[1], dot_rgb[2], 255]);
            } else if dist <= border_radius {
                rgba[idx..idx + 4].copy_from_slice(&[ring_rgb[0], ring_rgb[1], ring_rgb[2], 255]);
            }
        }
    }
}

/// Converts `RGBA8` bytes to network-byte-order `ARGB32` expected by StatusNotifierItem.
fn rgba_to_argb32(rgba: &[u8]) -> Vec<u8> {
    let mut argb = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        argb.extend_from_slice(&[px[3], px[0], px[1], px[2]]);
    }
    argb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_rgba_to_argb32_network_order() {
        let rgba = [10u8, 20, 30, 255, 0, 128, 255, 128];
        assert_eq!(
            rgba_to_argb32(&rgba),
            vec![255, 10, 20, 30, 128, 0, 128, 255]
        );
    }

    #[test]
    fn paints_status_badge_in_bottom_right_corner() {
        let icon = BgImage {
            width: 32,
            height: 32,
            seq: 0,
            data: [40u8, 50, 60, 255].repeat(32 * 32),
        };
        let pixmaps = build_tray_pixmaps(&icon);
        for (badge, expected_rgb) in [
            (TrayBadge::Stopped, [0x6B, 0x72, 0x80]),
            (TrayBadge::Ready, [0x38, 0xBD, 0xF8]),
            (TrayBadge::Live, [0x10, 0xB9, 0x81]),
        ] {
            let set = pixmaps.for_badge(badge);
            assert_eq!(set.len(), 2);
            assert_eq!((set[0].width, set[0].height), (32, 32));
            assert_eq!((set[1].width, set[1].height), (64, 64));

            let px = |x: usize, y: usize| -> &[u8] {
                let off = (y * 32 + x) * 4;
                &set[0].data[off..off + 4]
            };
            assert_eq!(px(0, 0), &[255, 40, 50, 60]);
            assert_eq!(
                px(23, 23),
                &[255, expected_rgb[0], expected_rgb[1], expected_rgb[2]]
            );
            assert_eq!(px(30, 23), &[255, 0x11, 0x13, 0x18]);
        }
    }
}

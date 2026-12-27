use eframe::egui::{
    self, Align2, CornerRadius, Pos2, Rect, ResizeDirection, Sense, Stroke, StrokeKind, Vec2,
    ViewportCommand,
};

use super::theme::{bold_font, Palette};
use super::widgets::paint_raised_bevel;

pub const TITLEBAR_HEIGHT: f32 = 34.0;
pub const WINDOW_CORNER_RADIUS: f32 = 15.0;
const RESIZE_MARGIN: f32 = 5.0;

#[derive(Clone, Copy)]
enum WinButton {
    Minimize,
    Maximize,
    Close,
}

/// Custom borderless `34px` desktop title bar per `ui_design.md` §6.10.
pub fn show_titlebar(
    ui: &mut egui::Ui,
    p: &Palette,
    maximized: bool,
    rounded: bool,
    logo_tex: Option<egui::TextureId>,
) {
    let ctx = ui.ctx().clone();
    let radius = if maximized || !rounded {
        CornerRadius::ZERO
    } else {
        CornerRadius {
            nw: WINDOW_CORNER_RADIUS as u8,
            ne: WINDOW_CORNER_RADIUS as u8,
            sw: 0,
            se: 0,
        }
    };

    egui::Panel::top("rustbooth_titlebar")
        .exact_size(TITLEBAR_HEIGHT)
        .frame(egui::Frame::NONE.fill(p.bg_subtle).corner_radius(radius))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            let painter = ui.painter();

            // Bottom 1px hairline divider
            painter.line_segment(
                [
                    Pos2::new(rect.left(), rect.bottom() - 0.5),
                    Pos2::new(rect.right(), rect.bottom() - 0.5),
                ],
                Stroke::new(1.0, p.border_default),
            );

            // Right-side chiseled window control buttons (26×24px, 6px gap)
            let btn_w = 26.0;
            let btn_h = 24.0;
            let btn_gap = 6.0;
            let right_edge = rect.right() - 12.0;
            let btn_y = rect.center().y - btn_h * 0.5;
            let close_rect = Rect::from_min_size(
                Pos2::new(right_edge - btn_w, btn_y),
                Vec2::new(btn_w, btn_h),
            );
            let max_rect = Rect::from_min_size(
                Pos2::new(close_rect.left() - btn_gap - btn_w, btn_y),
                Vec2::new(btn_w, btn_h),
            );
            let min_rect = Rect::from_min_size(
                Pos2::new(max_rect.left() - btn_gap - btn_w, btn_y),
                Vec2::new(btn_w, btn_h),
            );

            // Left + center drag region (stops before window buttons)
            let drag_rect =
                Rect::from_min_max(rect.min, Pos2::new(min_rect.left() - 6.0, rect.max.y));
            let drag_resp = ui.interact(
                drag_rect,
                ui.scope_id().with("tb_drag"),
                Sense::click_and_drag(),
            );
            if drag_resp.double_clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }

            // App logo (18×18px) left of bold title, falling back to orange emblem.
            let logo_rect = Rect::from_min_size(
                Pos2::new(rect.left() + 12.0, rect.center().y - 9.0),
                Vec2::new(18.0, 18.0),
            );
            if let Some(id) = logo_tex {
                painter.image(
                    id,
                    logo_rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            } else {
                let emblem = Rect::from_center_size(logo_rect.center(), Vec2::new(10.0, 10.0));
                painter.rect_filled(emblem, CornerRadius::same(2), p.accent_primary);
            }
            painter.text(
                Pos2::new(logo_rect.right() + 8.0, rect.center().y),
                Align2::LEFT_CENTER,
                "RustBooth",
                bold_font(13.0),
                p.text_primary,
            );

            if draw_win_button(ui, p, min_rect, WinButton::Minimize, maximized) {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            if draw_win_button(ui, p, max_rect, WinButton::Maximize, maximized) {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            if draw_win_button(ui, p, close_rect, WinButton::Close, maximized) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        });
}

fn draw_win_button(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: Rect,
    kind: WinButton,
    maximized: bool,
) -> bool {
    let id = ui.scope_id().with(match kind {
        WinButton::Minimize => "win_min",
        WinButton::Maximize => "win_max",
        WinButton::Close => "win_close",
    });
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();

    let (fill, border, icon_col) = match kind {
        WinButton::Close if hovered || pressed => {
            (p.accent_error_glow, p.accent_error, p.accent_error)
        }
        _ if pressed => (p.bg_surface_active, p.border_strong, p.text_primary),
        _ if hovered => (p.bg_surface_hover, p.border_strong, p.text_primary),
        _ => (p.bg_surface, p.border_default, p.text_muted),
    };

    let draw_rect = if pressed {
        rect.translate(Vec2::new(0.0, 1.0))
    } else {
        rect
    };
    let painter = ui.painter();
    painter.rect(
        draw_rect,
        CornerRadius::same(4),
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    if !pressed && !matches!(kind, WinButton::Close if hovered) {
        paint_raised_bevel(
            painter,
            draw_rect,
            3.0,
            p.border_top_highlight,
            p.border_bottom_rim,
        );
    }

    let c = draw_rect.center();
    let s = Stroke::new(1.25, icon_col);
    match kind {
        WinButton::Minimize => {
            painter.line_segment(
                [
                    Pos2::new(c.x - 4.5, c.y + 1.5),
                    Pos2::new(c.x + 4.5, c.y + 1.5),
                ],
                s,
            );
        }
        WinButton::Maximize => {
            if maximized {
                let front = Rect::from_center_size(c + Vec2::new(-1.0, 1.0), Vec2::new(7.5, 6.5));
                let back = Rect::from_center_size(c + Vec2::new(1.5, -1.5), Vec2::new(7.5, 6.5));
                painter.rect_stroke(back, CornerRadius::ZERO, s, StrokeKind::Middle);
                painter.rect(front, CornerRadius::ZERO, fill, s, StrokeKind::Middle);
            } else {
                let box_r = Rect::from_center_size(c, Vec2::new(8.5, 7.5));
                painter.rect_stroke(box_r, CornerRadius::ZERO, s, StrokeKind::Middle);
            }
        }
        WinButton::Close => {
            painter.line_segment(
                [
                    Pos2::new(c.x - 4.0, c.y - 4.0),
                    Pos2::new(c.x + 4.0, c.y + 4.0),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + 4.0, c.y - 4.0),
                    Pos2::new(c.x - 4.0, c.y + 4.0),
                ],
                s,
            );
        }
    }

    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Handles `5px` outer edge/corner resize hitzones when unmaximized.
pub fn handle_resize_edges(ctx: &egui::Context, maximized: bool) {
    if maximized {
        return;
    }
    let rect = ctx.content_rect();
    let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let pressed = ctx.input(|i| i.pointer.primary_pressed());

    let left = p.x - rect.left() <= RESIZE_MARGIN;
    let right = rect.right() - p.x <= RESIZE_MARGIN;
    let top = p.y - rect.top() <= RESIZE_MARGIN;
    let bottom = rect.bottom() - p.y <= RESIZE_MARGIN;

    let (dir, cursor) = match (left, right, top, bottom) {
        (true, _, true, _) => (
            Some(ResizeDirection::NorthWest),
            egui::CursorIcon::ResizeNwSe,
        ),
        (_, true, true, _) => (
            Some(ResizeDirection::NorthEast),
            egui::CursorIcon::ResizeNeSw,
        ),
        (true, _, _, true) => (
            Some(ResizeDirection::SouthWest),
            egui::CursorIcon::ResizeNeSw,
        ),
        (_, true, _, true) => (
            Some(ResizeDirection::SouthEast),
            egui::CursorIcon::ResizeNwSe,
        ),
        (true, _, _, _) => (
            Some(ResizeDirection::West),
            egui::CursorIcon::ResizeHorizontal,
        ),
        (_, true, _, _) => (
            Some(ResizeDirection::East),
            egui::CursorIcon::ResizeHorizontal,
        ),
        (_, _, true, _) => (
            Some(ResizeDirection::North),
            egui::CursorIcon::ResizeVertical,
        ),
        (_, _, _, true) => (
            Some(ResizeDirection::South),
            egui::CursorIcon::ResizeVertical,
        ),
        _ => (None, egui::CursorIcon::Default),
    };

    if let Some(d) = dir {
        ctx.set_cursor_icon(cursor);
        if pressed {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(d));
        }
    }
}

/// Paints the `1px` `border-strong` outer frame over the entire viewport on the foreground layer.
pub fn paint_window_border(ctx: &egui::Context, p: &Palette, maximized: bool, rounded: bool) {
    let rect = ctx.content_rect();
    let radius = if maximized || !rounded {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(WINDOW_CORNER_RADIUS as u8)
    };
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("window_outer_border"),
    ));
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, p.border_strong),
        StrokeKind::Inside,
    );
}

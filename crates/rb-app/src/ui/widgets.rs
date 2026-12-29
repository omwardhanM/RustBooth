use eframe::egui::{
    self, epaint::RectShape, Align2, Color32, CornerRadius, Margin, Painter, Pos2, Rect, Response,
    Sense, Shape, Stroke, StrokeKind, Vec2,
};

use super::theme::{bold_font, mono_font, sans_font, Palette};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Success,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonSize {
    Standard,
    Compact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeTone {
    Success,
    Info,
    Error,
    Neutral,
}

/// Paints the subtle `20px` micro-dot grid strictly inside `rect`, skipping dots
/// that fall outside rounded bottom corners when `bottom_radius > 0`.
pub fn paint_dot_grid(painter: &Painter, rect: Rect, bottom_radius: f32, p: &Palette) {
    let clipped = painter.with_clip_rect(rect);
    let step = 20.0;
    let r = bottom_radius.max(0.0);
    let mut y = rect.top() + 10.0;
    while y < rect.bottom() {
        let mut x = rect.left() + 10.0;
        while x < rect.right() {
            let inside_bottom = if r <= 0.0 || y <= rect.bottom() - r {
                true
            } else if x < rect.left() + r {
                let dx = x - (rect.left() + r);
                let dy = y - (rect.bottom() - r);
                dx * dx + dy * dy <= (r - 1.5) * (r - 1.5)
            } else if x > rect.right() - r {
                let dx = x - (rect.right() - r);
                let dy = y - (rect.bottom() - r);
                dx * dx + dy * dy <= (r - 1.5) * (r - 1.5)
            } else {
                true
            };
            if inside_bottom {
                clipped.circle_filled(Pos2::new(x, y), 0.9, p.grid_dot);
            }
            x += step;
        }
        y += step;
    }
}

/// Paints crisp raised tactile bevel lines: `1px` top inner highlight and `1.5px` bottom rim.
pub fn paint_raised_bevel(
    painter: &Painter,
    rect: Rect,
    inset_x: f32,
    top_col: Color32,
    rim_col: Color32,
) {
    let left = rect.left() + inset_x;
    let right = rect.right() - inset_x;
    if right <= left {
        return;
    }
    painter.line_segment(
        [
            Pos2::new(left, rect.top() + 1.5),
            Pos2::new(right, rect.top() + 1.5),
        ],
        Stroke::new(1.0, top_col),
    );
    painter.line_segment(
        [
            Pos2::new(left, rect.bottom() - 0.5),
            Pos2::new(right, rect.bottom() - 0.5),
        ],
        Stroke::new(1.5, rim_col),
    );
}

/// Paints crisp recessed/milled bevel lines: `1px` top inner shadow and `1px` bottom inner highlight.
pub fn paint_inset_bevel(painter: &Painter, rect: Rect, inset_x: f32, p: &Palette) {
    let left = rect.left() + inset_x;
    let right = rect.right() - inset_x;
    if right <= left {
        return;
    }
    painter.line_segment(
        [
            Pos2::new(left, rect.top() + 1.5),
            Pos2::new(right, rect.top() + 1.5),
        ],
        Stroke::new(1.0, p.border_inset_top),
    );
    painter.line_segment(
        [
            Pos2::new(left, rect.bottom() - 1.5),
            Pos2::new(right, rect.bottom() - 1.5),
        ],
        Stroke::new(1.0, p.border_inset_bottom),
    );
}

/// Full-width elevated tactile card (`8px` radius, `14×12px` padding, raised bevel).
pub fn surface_card<R>(
    ui: &mut egui::Ui,
    p: &Palette,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let bg_slot = ui.painter().add(Shape::Noop);
    let top_slot = ui.painter().add(Shape::Noop);
    let rim_slot = ui.painter().add(Shape::Noop);

    let full_w = ui.available_width().max(0.0);
    let mut prepared = egui::Frame::NONE
        .inner_margin(Margin::symmetric(14, 12))
        .begin(ui);
    let inner_w = (full_w - 28.0).max(0.0);
    prepared.content_ui.set_min_width(inner_w);
    prepared.content_ui.set_max_width(inner_w);
    let ret = prepared
        .content_ui
        .vertical(|ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            add_contents(ui)
        })
        .inner;
    let resp = prepared.end(ui);
    let rect = resp.rect;

    ui.painter().set(
        bg_slot,
        RectShape::new(
            rect,
            CornerRadius::same(8),
            p.bg_surface,
            Stroke::new(1.0, p.border_default),
            StrokeKind::Inside,
        ),
    );
    let left = rect.left() + 6.0;
    let right = rect.right() - 6.0;
    if right > left {
        ui.painter().set(
            top_slot,
            Shape::line_segment(
                [
                    Pos2::new(left, rect.top() + 1.5),
                    Pos2::new(right, rect.top() + 1.5),
                ],
                Stroke::new(1.0, p.border_top_highlight),
            ),
        );
        ui.painter().set(
            rim_slot,
            Shape::line_segment(
                [
                    Pos2::new(left, rect.bottom() - 0.5),
                    Pos2::new(right, rect.bottom() - 0.5),
                ],
                Stroke::new(1.5, p.border_bottom_rim),
            ),
        );
    }
    ret
}

/// Recessed milled well (`6px` radius, `12×10px` padding, inner top shadow & bottom highlight).
pub fn inset_panel<R>(
    ui: &mut egui::Ui,
    p: &Palette,
    margin: Margin,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let bg_slot = ui.painter().add(Shape::Noop);
    let top_slot = ui.painter().add(Shape::Noop);
    let bot_slot = ui.painter().add(Shape::Noop);

    let full_w = ui.available_width().max(0.0);
    let pad_x = (margin.left as f32 + margin.right as f32).max(0.0);
    let mut prepared = egui::Frame::NONE.inner_margin(margin).begin(ui);
    let inner_w = (full_w - pad_x).max(0.0);
    prepared.content_ui.set_min_width(inner_w);
    prepared.content_ui.set_max_width(inner_w);
    let ret = prepared
        .content_ui
        .vertical(|ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            add_contents(ui)
        })
        .inner;
    let resp = prepared.end(ui);
    let rect = resp.rect;

    ui.painter().set(
        bg_slot,
        RectShape::new(
            rect,
            CornerRadius::same(6),
            p.bg_inset,
            Stroke::new(1.0, p.border_strong),
            StrokeKind::Inside,
        ),
    );
    let left = rect.left() + 4.0;
    let right = rect.right() - 4.0;
    if right > left {
        ui.painter().set(
            top_slot,
            Shape::line_segment(
                [
                    Pos2::new(left, rect.top() + 1.5),
                    Pos2::new(right, rect.top() + 1.5),
                ],
                Stroke::new(1.0, p.border_inset_top),
            ),
        );
        ui.painter().set(
            bot_slot,
            Shape::line_segment(
                [
                    Pos2::new(left, rect.bottom() - 1.5),
                    Pos2::new(right, rect.bottom() - 1.5),
                ],
                Stroke::new(1.0, p.border_inset_bottom),
            ),
        );
    }
    ret
}

/// Card section heading (`15.5px` Bold).
pub fn card_heading(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .font(bold_font(15.5))
            .color(p.text_primary),
    );
}

/// Collapsible disclosure header with a crisp vector-painted triangle chevron
/// (avoids font-dependent Unicode arrow glyphs that render as missing-glyph boxes).
pub fn disclosure_row(ui: &mut egui::Ui, p: &Palette, expanded: bool, label: &str) -> Response {
    let font_id = sans_font(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id.clone(), p.text_muted);
    let chevron_slot_w = 12.0;
    let gap = 5.0;
    let desired = Vec2::new(
        chevron_slot_w + gap + galley.size().x,
        galley.size().y.max(20.0),
    );
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let color = if resp.hovered() || resp.is_pointer_button_down_on() {
            p.text_primary
        } else {
            p.text_muted
        };
        let cx = rect.left() + chevron_slot_w * 0.5;
        let cy = rect.center().y;
        let tri = if expanded {
            vec![
                Pos2::new(cx - 3.8, cy - 2.0),
                Pos2::new(cx + 3.8, cy - 2.0),
                Pos2::new(cx, cy + 2.8),
            ]
        } else {
            vec![
                Pos2::new(cx - 2.2, cy - 3.8),
                Pos2::new(cx + 2.8, cy),
                Pos2::new(cx - 2.2, cy + 3.8),
            ]
        };
        let painter = ui.painter();
        painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
        painter.text(
            Pos2::new(rect.left() + chevron_slot_w + gap, cy),
            Align2::LEFT_CENTER,
            label,
            font_id,
            color,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn blend_rgb(base: Color32, tint: Color32, t: f32) -> Color32 {
    let mix = |a: u8, b: u8| ((a as f32 * (1.0 - t)) + (b as f32 * t)).round() as u8;
    Color32::from_rgb(
        mix(base.r(), tint.r()),
        mix(base.g(), tint.g()),
        mix(base.b(), tint.b()),
    )
}

/// Muted helper description (`12px` Sans), always wrapped to the parent card width.
pub fn helper_text(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(sans_font(12.0))
                .color(p.text_muted),
        )
        .wrap(),
    );
}

/// Tactile chiseled button (`Primary`, `Secondary`, `Success`) with `1px` key-press shift.
pub fn chiseled_button(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    variant: ButtonVariant,
    size: ButtonSize,
    enabled: bool,
) -> Response {
    let (height, pad_x, font_size) = match size {
        ButtonSize::Standard => (30.0, 13.0, 13.5),
        ButtonSize::Compact => (24.0, 9.0, 12.5),
    };
    let font_id = sans_font(font_size);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, Color32::WHITE);
    let desired = Vec2::new((galley.size().x + pad_x * 2.0).ceil(), height);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();

    if ui.is_rect_visible(rect) {
        let draw_rect = if pressed {
            rect.translate(Vec2::new(0.0, 1.0))
        } else {
            rect
        };
        let (fill, border, text_col, top_bevel, rim_bevel) = if !enabled {
            (p.bg_subtle, p.border_default, p.text_muted, None, None)
        } else {
            match variant {
                ButtonVariant::Primary => {
                    let f = if pressed {
                        p.accent_primary_pressed
                    } else if hovered {
                        p.accent_primary_hover
                    } else {
                        p.accent_primary
                    };
                    (
                        f,
                        f,
                        Color32::WHITE,
                        Some(p.accent_primary_top),
                        Some(p.accent_primary_rim),
                    )
                }
                ButtonVariant::Secondary => {
                    let f = if pressed {
                        p.bg_surface_active
                    } else if hovered {
                        p.bg_surface_hover
                    } else {
                        p.bg_surface
                    };
                    let b = if hovered || pressed {
                        p.border_strong
                    } else {
                        p.border_default
                    };
                    (
                        f,
                        b,
                        p.text_primary,
                        Some(p.border_top_highlight),
                        Some(p.border_bottom_rim),
                    )
                }
                ButtonVariant::Success => {
                    let t = if pressed {
                        0.28
                    } else if hovered {
                        0.20
                    } else {
                        0.13
                    };
                    let fill = blend_rgb(p.bg_surface, p.accent_success, t);
                    let border = if hovered || pressed {
                        p.accent_success
                    } else {
                        blend_rgb(p.bg_surface, p.accent_success, 0.72)
                    };
                    let text_col = blend_rgb(p.accent_success, p.text_primary, 0.18);
                    let top_hl = blend_rgb(fill, Color32::WHITE, 0.22);
                    let rim = blend_rgb(p.accent_success, p.border_strong, 0.32);
                    (fill, border, text_col, Some(top_hl), Some(rim))
                }
            }
        };

        let painter = ui.painter();
        painter.rect(
            draw_rect,
            CornerRadius::same(4),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        if !pressed {
            if let (Some(tc), Some(rc)) = (top_bevel, rim_bevel) {
                paint_raised_bevel(painter, draw_rect, 3.0, tc, rc);
            }
        }
        painter.text(
            draw_rect.center(),
            Align2::CENTER_CENTER,
            label,
            sans_font(font_size),
            text_col,
        );
    }

    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Compact left-aligned recessed segmented tab bar (`8px` track, `4px` active pill).
pub fn segmented_tabs<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    p: &Palette,
    active: &mut T,
    items: &[(T, &str)],
) -> bool {
    let pad = 4.0;
    let gap = 4.0;
    let tab_h = 28.0;
    let font_id = sans_font(13.5);

    let mut widths = Vec::with_capacity(items.len());
    let mut total_w = pad * 2.0;
    for (i, &(_, label)) in items.iter().enumerate() {
        let g = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font_id.clone(), p.text_primary);
        let w = (g.size().x + 24.0).ceil();
        widths.push(w);
        total_w += w;
        if i + 1 < items.len() {
            total_w += gap;
        }
    }

    let (track_rect, _) =
        ui.allocate_exact_size(Vec2::new(total_w, tab_h + pad * 2.0), Sense::hover());
    let painter = ui.painter();
    painter.rect(
        track_rect,
        CornerRadius::same(8),
        p.bg_inset,
        Stroke::new(1.0, p.border_strong),
        StrokeKind::Inside,
    );
    paint_inset_bevel(painter, track_rect, 6.0, p);

    let mut changed = false;
    let mut x = track_rect.left() + pad;
    let y = track_rect.top() + pad;
    for (&(value, label), w) in items.iter().zip(widths) {
        let pill = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, tab_h));
        let id = ui.scope_id().with(("seg_tab", label));
        let resp = ui.interact(pill, id, Sense::click());
        let selected = *active == value;
        let hovered = resp.hovered();

        if selected {
            painter.rect(
                pill,
                CornerRadius::same(4),
                p.bg_surface,
                Stroke::new(1.0, p.border_default),
                StrokeKind::Inside,
            );
            paint_raised_bevel(
                painter,
                pill,
                3.0,
                p.border_top_highlight,
                p.border_bottom_rim,
            );
        } else if hovered {
            painter.rect_filled(pill, CornerRadius::same(4), p.bg_surface_hover);
        }

        let text_col = if selected || hovered {
            p.text_primary
        } else {
            p.text_muted
        };
        painter.text(
            pill.center(),
            Align2::CENTER_CENTER,
            label,
            sans_font(13.5),
            text_col,
        );

        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            && !selected
        {
            *active = value;
            changed = true;
        }
        x += w + gap;
    }
    changed
}

/// Hardware capsule toggle switch (`38×20px` track, `14px` knob). Both track and label toggle.
pub fn toggle_switch(
    ui: &mut egui::Ui,
    p: &Palette,
    on: &mut bool,
    label: &str,
    enabled: bool,
) -> Response {
    let track_size = Vec2::new(38.0, 20.0);
    let gap = if label.is_empty() { 0.0 } else { 8.0 };
    let label_galley = (!label.is_empty()).then(|| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), sans_font(14.0), p.text_primary)
    });
    let label_w = label_galley.as_ref().map_or(0.0, |g| g.size().x);
    let total = Vec2::new(track_size.x + gap + label_w, track_size.y.max(22.0));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(total, sense);

    if enabled && resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }

    if ui.is_rect_visible(rect) {
        let track = Rect::from_min_size(
            Pos2::new(rect.left(), rect.center().y - track_size.y * 0.5),
            track_size,
        );
        let (track_fill, track_stroke, knob_fill, knob_stroke, text_col) = if !enabled {
            (
                p.bg_inset,
                p.border_default,
                p.bg_subtle,
                p.border_default,
                p.text_muted,
            )
        } else if *on {
            (
                p.accent_primary_glow,
                p.accent_primary,
                p.accent_primary,
                p.accent_primary_rim,
                p.text_primary,
            )
        } else {
            (
                p.bg_inset,
                p.border_strong,
                p.bg_surface,
                if resp.hovered() {
                    p.border_strong
                } else {
                    p.border_default
                },
                if resp.hovered() {
                    p.text_primary
                } else {
                    p.text_secondary
                },
            )
        };

        let painter = ui.painter();
        painter.rect(
            track,
            CornerRadius::same(10),
            track_fill,
            Stroke::new(1.0, track_stroke),
            StrokeKind::Inside,
        );
        let knob_cx = if *on {
            track.right() - 10.0
        } else {
            track.left() + 10.0
        };
        let knob_center = Pos2::new(knob_cx, track.center().y);
        painter.circle(knob_center, 7.0, knob_fill, Stroke::new(1.0, knob_stroke));

        if !label.is_empty() {
            painter.text(
                Pos2::new(track.right() + gap, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                sans_font(14.0),
                text_col,
            );
        }
    }

    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Compact semantic status badge (`20px` height, `2px` radius, mono `11px`, optional `6px` dot).
pub fn status_badge(ui: &mut egui::Ui, p: &Palette, text: &str, tone: BadgeTone, with_dot: bool) {
    let (fill, border, fg) = match tone {
        BadgeTone::Success => (
            p.accent_success_glow,
            p.accent_success_border,
            p.accent_success,
        ),
        BadgeTone::Info => (p.accent_info_glow, p.accent_info_border, p.accent_info),
        BadgeTone::Error => (p.accent_error_glow, p.accent_error, p.accent_error),
        BadgeTone::Neutral => (p.bg_surface, p.border_default, p.text_muted),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), mono_font(11.0), fg);
    let dot_w = if with_dot { 11.0 } else { 0.0 };
    let size = Vec2::new((galley.size().x + 14.0 + dot_w).ceil(), 20.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(2),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        let mut text_x = rect.left() + 7.0;
        if with_dot {
            painter.circle_filled(Pos2::new(text_x + 3.0, rect.center().y), 3.0, fg);
            text_x += 11.0;
        }
        painter.text(
            Pos2::new(text_x, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            mono_font(11.0),
            fg,
        );
    }
}

/// Static read-only metadata pill (`20px` height, `2px` radius, `bg_inset`, mono `11px`).
pub fn static_tag(ui: &mut egui::Ui, p: &Palette, text: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), mono_font(11.0), p.text_secondary);
    let size = Vec2::new((galley.size().x + 12.0).ceil(), 20.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(2),
            p.bg_inset,
            Stroke::new(1.0, p.border_strong),
            StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            mono_font(11.0),
            p.text_secondary,
        );
    }
}

/// Paints a dashed outline (`6px` dash, `4px` gap) around `rect`.
pub fn paint_dashed_rect(painter: &Painter, rect: Rect, radius: f32, stroke: Stroke) {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    let l = rect.left();
    let rt = rect.right();
    let t = rect.top();
    let b = rect.bottom();
    let pts = [
        Pos2::new(l + r, t),
        Pos2::new(rt - r, t),
        Pos2::new(rt, t + r),
        Pos2::new(rt, b - r),
        Pos2::new(rt - r, b),
        Pos2::new(l + r, b),
        Pos2::new(l, b - r),
        Pos2::new(l, t + r),
        Pos2::new(l + r, t),
    ];
    let mut shapes = Vec::new();
    Shape::dashed_line_many(&pts, stroke, 6.0, 4.0, &mut shapes);
    painter.extend(shapes);
}

/// Interactive dashed dropzone matching `ui_design.md` §6.8.
pub fn dashed_dropzone(
    ui: &mut egui::Ui,
    p: &Palette,
    drag_active: bool,
    compact: bool,
    primary: &str,
    hint: &str,
    formats: &str,
) -> Response {
    let h = if compact { 78.0 } else { 124.0 };
    let radius = if compact { 4.0 } else { 6.0 };
    let size = Vec2::new(ui.available_width(), h);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let highlight = drag_active || resp.hovered();

    if ui.is_rect_visible(rect) {
        let fill = if highlight {
            p.accent_primary_glow
        } else {
            p.bg_subtle
        };
        let border_col = if highlight {
            p.accent_primary
        } else {
            p.border_strong
        };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(radius as u8), fill);
        paint_dashed_rect(
            painter,
            rect.shrink(0.75),
            radius,
            Stroke::new(1.25, border_col),
        );

        let cy = rect.center().y;
        let offset = if compact { 17.0 } else { 20.0 };
        painter.text(
            Pos2::new(rect.center().x, cy - offset),
            Align2::CENTER_CENTER,
            primary,
            sans_font(if compact { 13.0 } else { 14.0 }),
            p.text_primary,
        );
        painter.text(
            Pos2::new(rect.center().x, cy),
            Align2::CENTER_CENTER,
            hint,
            mono_font(11.5),
            p.text_muted,
        );
        painter.text(
            Pos2::new(rect.center().x, cy + offset),
            Align2::CENTER_CENTER,
            formats,
            sans_font(11.0),
            p.text_muted,
        );
    }

    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Active error banner (`accent_error_glow`, `1px` `accent_error`, `6px` radius) with dismiss button.
/// Returns `true` when the user clicks dismiss.
pub fn error_banner(ui: &mut egui::Ui, p: &Palette, message: &str) -> bool {
    let mut dismissed = false;
    let bg_slot = ui.painter().add(Shape::Noop);
    let full_w = ui.available_width();
    let mut prepared = egui::Frame::NONE
        .inner_margin(Margin::symmetric(12, 8))
        .begin(ui);
    let inner_w = (full_w - 24.0).max(0.0);
    prepared.content_ui.set_min_width(inner_w);
    prepared.content_ui.set_max_width(inner_w);
    prepared.content_ui.horizontal(|ui| {
        let btn_reserve = 76.0;
        let msg_w = (ui.available_width() - btn_reserve).max(80.0);
        ui.allocate_ui_with_layout(
            Vec2::new(msg_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(msg_w);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(message)
                            .font(sans_font(13.0))
                            .color(p.accent_error),
                    )
                    .wrap(),
                );
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if chiseled_button(
                ui,
                p,
                "Dismiss",
                ButtonVariant::Secondary,
                ButtonSize::Compact,
                true,
            )
            .clicked()
            {
                dismissed = true;
            }
        });
    });
    let resp = prepared.end(ui);
    ui.painter().set(
        bg_slot,
        RectShape::new(
            resp.rect,
            CornerRadius::same(6),
            p.accent_error_glow,
            Stroke::new(1.0, p.accent_error),
            StrokeKind::Inside,
        ),
    );
    dismissed
}

/// Recessed tactile slider (`0..=100%`) with Signal Orange fill and chiseled circular knob.
pub fn tactile_slider_pct(ui: &mut egui::Ui, p: &Palette, pct: &mut u8) -> bool {
    let desired = Vec2::new(ui.available_width().max(100.0), 26.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let mut changed = false;

    let pad = 9.0;
    let rail_l = rect.left() + pad;
    let rail_r = rect.right() - pad;
    let span = (rail_r - rail_l).max(1.0);

    if (resp.clicked() || resp.dragged()) && rect.width() > 0.0 {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - rail_l) / span).clamp(0.0, 1.0);
            let next = (t * 100.0).round() as u8;
            if next != *pct {
                *pct = next;
                changed = true;
            }
        }
    }

    if ui.is_rect_visible(rect) {
        let cy = rect.center().y;
        let rail = Rect::from_min_max(Pos2::new(rail_l, cy - 3.0), Pos2::new(rail_r, cy + 3.0));
        let t = (*pct as f32 / 100.0).clamp(0.0, 1.0);
        let knob_x = rail_l + span * t;
        let active = Rect::from_min_max(Pos2::new(rail_l, cy - 3.0), Pos2::new(knob_x, cy + 3.0));

        let painter = ui.painter();
        painter.rect(
            rail,
            CornerRadius::same(3),
            p.bg_inset,
            Stroke::new(1.0, p.border_strong),
            StrokeKind::Inside,
        );
        if active.width() > 1.0 {
            painter.rect_filled(active, CornerRadius::same(3), p.accent_primary);
        }

        let knob_col = if resp.is_pointer_button_down_on() {
            p.bg_surface_active
        } else if resp.hovered() {
            p.bg_surface_hover
        } else {
            p.bg_surface
        };
        let knob_border = if resp.hovered() || resp.is_pointer_button_down_on() {
            p.accent_primary
        } else {
            p.border_strong
        };
        painter.circle(
            Pos2::new(knob_x, cy),
            8.0,
            knob_col,
            Stroke::new(1.5, knob_border),
        );
        painter.circle_filled(Pos2::new(knob_x, cy), 2.5, p.accent_primary);
    }

    let _ = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    changed
}

/// Recessed bipolar tactile slider (`-100..=100`, center `0` tick, double-click resets to `0`).
pub fn tactile_slider_bipolar(ui: &mut egui::Ui, p: &Palette, val: &mut i8) -> bool {
    let desired = Vec2::new(ui.available_width().max(100.0), 26.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let mut changed = false;

    let pad = 9.0;
    let rail_l = rect.left() + pad;
    let rail_r = rect.right() - pad;
    let span = (rail_r - rail_l).max(1.0);
    let mid_x = (rail_l + rail_r) * 0.5;

    if resp.double_clicked() {
        if *val != 0 {
            *val = 0;
            changed = true;
        }
    } else if (resp.clicked() || resp.dragged()) && rect.width() > 0.0 {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - rail_l) / span).clamp(0.0, 1.0);
            let next = ((t * 200.0) - 100.0).round().clamp(-100.0, 100.0) as i8;
            if next != *val {
                *val = next;
                changed = true;
            }
        }
    }

    if ui.is_rect_visible(rect) {
        let cy = rect.center().y;
        let rail = Rect::from_min_max(Pos2::new(rail_l, cy - 3.0), Pos2::new(rail_r, cy + 3.0));
        let t = ((*val as f32 + 100.0) / 200.0).clamp(0.0, 1.0);
        let knob_x = rail_l + span * t;
        let active_l = mid_x.min(knob_x);
        let active_r = mid_x.max(knob_x);
        let active =
            Rect::from_min_max(Pos2::new(active_l, cy - 3.0), Pos2::new(active_r, cy + 3.0));

        let painter = ui.painter();
        painter.rect(
            rail,
            CornerRadius::same(3),
            p.bg_inset,
            Stroke::new(1.0, p.border_strong),
            StrokeKind::Inside,
        );
        if active.width() > 1.0 {
            painter.rect_filled(active, CornerRadius::same(3), p.accent_primary);
        }
        // Center zero notch
        painter.line_segment(
            [Pos2::new(mid_x, cy - 6.0), Pos2::new(mid_x, cy + 6.0)],
            Stroke::new(1.0, p.border_strong),
        );

        let knob_col = if resp.is_pointer_button_down_on() {
            p.bg_surface_active
        } else if resp.hovered() {
            p.bg_surface_hover
        } else {
            p.bg_surface
        };
        let knob_border = if resp.hovered() || resp.is_pointer_button_down_on() {
            p.accent_primary
        } else {
            p.border_strong
        };
        painter.circle(
            Pos2::new(knob_x, cy),
            8.0,
            knob_col,
            Stroke::new(1.5, knob_border),
        );
        painter.circle_filled(Pos2::new(knob_x, cy), 2.5, p.accent_primary);
    }

    let _ = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Double-click to reset to 0");
    changed
}

/// Selectable solid-color preset swatch card with hex mono readout.
pub fn color_swatch_card(
    ui: &mut egui::Ui,
    p: &Palette,
    name: &str,
    rgb: [u8; 3],
    selected: bool,
    width: f32,
) -> Response {
    let size = Vec2::new(width.max(100.0), 48.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            p.accent_primary_glow
        } else if resp.hovered() {
            p.bg_surface_hover
        } else {
            p.bg_surface
        };
        let border = if selected {
            p.accent_primary
        } else if resp.hovered() {
            p.border_strong
        } else {
            p.border_default
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(6),
            fill,
            Stroke::new(if selected { 1.5 } else { 1.0 }, border),
            StrokeKind::Inside,
        );
        if !selected {
            paint_raised_bevel(
                painter,
                rect,
                4.0,
                p.border_top_highlight,
                p.border_bottom_rim,
            );
        }

        let swatch_rect = Rect::from_min_size(
            Pos2::new(rect.left() + 10.0, rect.center().y - 12.0),
            Vec2::new(24.0, 24.0),
        );
        painter.rect(
            swatch_rect,
            CornerRadius::same(4),
            Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
            Stroke::new(1.0, p.border_strong),
            StrokeKind::Inside,
        );

        let text_x = swatch_rect.right() + 10.0;
        painter.text(
            Pos2::new(text_x, rect.center().y - 7.0),
            Align2::LEFT_CENTER,
            name,
            sans_font(13.0),
            p.text_primary,
        );
        painter.text(
            Pos2::new(text_x, rect.center().y + 8.0),
            Align2::LEFT_CENTER,
            format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
            mono_font(11.0),
            p.text_muted,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub struct ThumbTileAction {
    pub clicked: bool,
    pub remove_clicked: bool,
}

/// Selectable `16:9` background preset thumbnail tile with Signal Orange active stroke.
pub fn preset_thumb_tile(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    tex_id: Option<egui::TextureId>,
    selected: bool,
    width: f32,
) -> Response {
    let (resp, _rm) = draw_thumb_tile(ui, p, label, tex_id, selected, width, None);
    resp
}

/// Selectable `16:9` custom background thumbnail tile with a subtle vector `×` remove pill.
pub fn custom_thumb_tile(
    ui: &mut egui::Ui,
    p: &Palette,
    id: u64,
    label: &str,
    tex_id: Option<egui::TextureId>,
    selected: bool,
    width: f32,
) -> ThumbTileAction {
    let (resp, remove_clicked) = draw_thumb_tile(ui, p, label, tex_id, selected, width, Some(id));
    ThumbTileAction {
        clicked: resp.clicked() && !remove_clicked,
        remove_clicked,
    }
}

fn draw_thumb_tile(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    tex_id: Option<egui::TextureId>,
    selected: bool,
    width: f32,
    remove_id: Option<u64>,
) -> (Response, bool) {
    let w = width.max(100.0);
    let img_w = (w - 6.0).max(1.0);
    // Strict 16:9 inner image area with no height cap so maximized tiles never squish.
    let img_h = (img_w * 9.0 / 16.0).round().max(54.0);
    let label_h = 24.0;
    let size = Vec2::new(w, img_h + 3.0 + label_h);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let img_rect = Rect::from_min_size(rect.min + Vec2::new(3.0, 3.0), Vec2::new(img_w, img_h));

    let mut remove_clicked = false;
    let mut rm_rect = None;
    let mut rm_hovered = false;
    if let Some(id) = remove_id {
        let btn_rect = Rect::from_min_size(
            Pos2::new(img_rect.right() - 24.0, img_rect.top() + 4.0),
            Vec2::new(20.0, 20.0),
        );
        let btn_resp = ui.interact(btn_rect, ui.scope_id().with(("rm_bg", id)), Sense::click());
        rm_hovered = btn_resp.hovered() || btn_resp.is_pointer_button_down_on();
        let show_rm = selected || resp.hovered() || rm_hovered;
        if show_rm {
            rm_rect = Some(btn_rect);
            if btn_resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Remove background")
                .clicked()
            {
                remove_clicked = true;
            }
        }
    }

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || rm_hovered;
        let fill = if selected {
            p.accent_primary_glow
        } else if hovered {
            p.bg_surface_hover
        } else {
            p.bg_subtle
        };
        let border = if selected {
            p.accent_primary
        } else if hovered {
            p.border_strong
        } else {
            p.border_default
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(6),
            fill,
            Stroke::new(if selected { 1.5 } else { 1.0 }, border),
            StrokeKind::Inside,
        );

        if let Some(id) = tex_id {
            painter.image(
                id,
                img_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            painter.rect_filled(img_rect, CornerRadius::same(4), p.bg_inset);
        }

        if let Some(btn_rect) = rm_rect {
            let pill_fill = if rm_hovered {
                p.accent_error
            } else {
                Color32::from_rgba_unmultiplied(15, 18, 24, 175)
            };
            let pill_stroke = Color32::from_rgba_unmultiplied(255, 255, 255, 70);
            painter.rect(
                btn_rect,
                CornerRadius::same(4),
                pill_fill,
                Stroke::new(1.0, pill_stroke),
                StrokeKind::Inside,
            );
            let c = btn_rect.center();
            let d = 3.5;
            let x_stroke = Stroke::new(1.6, Color32::WHITE);
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                x_stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                x_stroke,
            );
        }

        let label_y = rect.bottom() - label_h * 0.5;
        let label_max_x = if selected {
            rect.right() - 22.0
        } else {
            rect.right() - 8.0
        };
        let text_clip = Rect::from_min_max(
            Pos2::new(rect.left() + 8.0, rect.bottom() - label_h),
            Pos2::new(label_max_x.max(rect.left() + 8.0), rect.bottom()),
        );
        painter.with_clip_rect(text_clip).text(
            Pos2::new(rect.left() + 9.0, label_y),
            Align2::LEFT_CENTER,
            label,
            if selected {
                bold_font(12.5)
            } else {
                sans_font(12.5)
            },
            if selected {
                p.text_primary
            } else {
                p.text_secondary
            },
        );
        if selected {
            painter.circle_filled(
                Pos2::new(rect.right() - 12.0, label_y),
                3.5,
                p.accent_primary,
            );
        }
    }

    (
        resp.on_hover_cursor(egui::CursorIcon::PointingHand),
        remove_clicked,
    )
}

#[cfg(test)]
mod tests {
    use super::toggle_switch;
    use crate::ui::theme::Palette;
    use eframe::egui;

    #[test]
    fn toggle_switch_marks_changed_on_click() {
        let ctx = egui::Context::default();
        let palette = &Palette::PAPER;
        let mut checked = false;
        let mut switch_center = egui::Pos2::ZERO;

        // Pass 1: measure layout rectangle.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let resp = toggle_switch(ui, palette, &mut checked, "Test toggle", true);
                switch_center = resp.rect.center();
                assert!(!resp.changed());
            });
        });
        out.textures_delta.clear();

        // Pass 2: press at switch center.
        let press = egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(switch_center),
                egui::Event::PointerButton {
                    pos: switch_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(press, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let resp = toggle_switch(ui, palette, &mut checked, "Test toggle", true);
                assert!(!resp.changed());
            });
        });
        out.textures_delta.clear();

        // Pass 3: release triggers click and marks changed().
        let release = egui::RawInput {
            events: vec![egui::Event::PointerButton {
                pos: switch_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut was_changed = false;
        let mut out = ctx.run_ui(release, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let resp = toggle_switch(ui, palette, &mut checked, "Test toggle", true);
                was_changed = resp.changed();
            });
        });
        out.textures_delta.clear();

        assert!(checked);
        assert!(was_changed);
    }
}

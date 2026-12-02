//! Cleanup suggestions on the Timeline: each range proposed for removal is tinted over the tracks
//! in its category colour (accepted ranges stronger, rejected ones only outlined) with a handle
//! strip along the top of the tracks. Clicking the strip selects the suggestion in Text ▸ Cleanup
//! and moves the playhead there; dragging an edge of it moves that edge (`cleanup.update`, one
//! undo step per drag). Automation ids: `timeline.cleanup.<id>`, `timeline.cleanup.<id>.start|end`.

use egui::{CursorIcon, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_project::Sequence;
use filmcraft_project::cleanup::CleanupStatus;
use serde_json::json;

use super::text_cleanup::category_color;
use super::timeline::Layout;
use crate::FilmcraftApp;
use crate::dock::PanelKind;

/// Height of the handle strip at the top of the tracks.
const STRIP_H: f32 = 8.0;
/// Grab width of an edge handle.
const EDGE_W: f32 = 8.0;

fn band(layout: &Layout, a: filmcraft_time::Tick, b: filmcraft_time::Tick) -> Option<Rect> {
    let c = layout.content;
    let (x0, x1) = (layout.x_of(a).max(c.min.x), layout.x_of(b).min(c.max.x));
    (x1 > x0).then(|| Rect::from_min_max(pos2(x0, c.min.y), pos2(x1, c.max.y)))
}

/// Tint the suggested ranges over the tracks (drawn before the playhead).
pub fn paint(app: &FilmcraftApp, ui: &egui::Ui, seq: &Sequence, layout: &Layout) {
    if seq.cleanup.is_empty() {
        return;
    }
    let p = ui.painter().with_clip_rect(layout.content);
    for s in &seq.cleanup {
        let Some(r) = band(layout, s.start, s.end) else { continue };
        let c = category_color(s.category);
        let selected = app.ui.cleanup_selected == Some(s.id);
        match s.status {
            CleanupStatus::Rejected => {
                p.rect_stroke(r, 0.0, Stroke::new(1.0, c.gamma_multiply(0.5)), StrokeKind::Inside);
            }
            st => {
                let a = if st == CleanupStatus::Accepted { 0.34 } else { 0.16 };
                p.rect_filled(r, 0.0, c.gamma_multiply(a));
                let strip = Rect::from_min_size(r.min, vec2(r.width(), STRIP_H));
                p.rect_filled(strip, 0.0, c.gamma_multiply(if st == CleanupStatus::Accepted { 1.0 } else { 0.7 }));
            }
        }
        if selected {
            p.rect_stroke(r, 0.0, Stroke::new(1.5, c), StrokeKind::Inside);
        }
    }
}

/// Click and edge-drag on the handle strips (after the timeline's own interaction, so on top).
pub fn interact(app: &mut FilmcraftApp, ui: &mut egui::Ui, seq: &Sequence, layout: &Layout) {
    let ctx = ui.ctx().clone();
    for s in &seq.cleanup {
        let Some(r) = band(layout, s.start, s.end) else { continue };
        let strip = Rect::from_min_size(r.min, vec2(r.width(), STRIP_H));
        let body_id = format!("timeline.cleanup.{}", s.id);
        let resp = ui.interact(strip, egui::Id::unique(&body_id), Sense::click());
        app.auto.add(&body_id, strip, &s.reason);
        if resp.clicked() {
            app.ui.cleanup_selected = Some(s.id);
            app.show_panel(PanelKind::Text);
            app.ui.text_tab = "Cleanup".into();
            if let Err(e) = crate::menus::invoke(app, &ctx, "playhead.set", json!({"time": s.start.0})) {
                app.ui.status = e;
            }
        }
        let tip = format!("{} · {}", crate::i18n::t(s.category.name()), s.reason);
        let _ = resp.on_hover_text(tip);
        for (edge, x) in [("start", strip.min.x), ("end", strip.max.x)] {
            let hr = Rect::from_center_size(pos2(x, strip.center().y), vec2(EDGE_W, STRIP_H + 4.0));
            let id = format!("timeline.cleanup.{}.{edge}", s.id);
            let h = ui.interact(hr, egui::Id::unique(&id), Sense::drag());
            app.auto.add(&id, hr, edge);
            let h = h.on_hover_cursor(CursorIcon::ResizeHorizontal);
            if h.dragged()
                && let Some(pos) = h.interact_pointer_pos()
            {
                let t = layout.tick_at(pos.x).max(filmcraft_time::Tick::ZERO);
                let p = json!({"id": s.id, edge: t.0, "merge": "drag"});
                // an edge dragged past the other one is refused by the command; keep the last valid range
                let _ = crate::menus::invoke(app, &ctx, "cleanup.update", p);
            }
        }
    }
}

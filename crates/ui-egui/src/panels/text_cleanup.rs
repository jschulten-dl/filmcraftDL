//! Text panel ▸ Cleanup: review the ranges proposed for removal from a long recording (pauses found
//! by `cleanup.findPauses`, technical trouble or waiting an agent marked with `cleanup.suggest`),
//! accept or reject them one by one or per category, then cut the accepted ones with
//! `cleanup.apply`. Clicking a row moves the playhead to it so it can be watched first. The same
//! ranges show as coloured bands on the timeline (`timeline_cleanup`). Every widget registers an
//! automation id (`text.cleanup.*`) and every change is a `cleanup.*` command.

use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_project::cleanup::{CleanupCategory, CleanupStatus, CleanupSuggestion};
use filmcraft_time::{Tick, TimeDisplay, format_time};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::theme::Tokens;

/// The colour of a category (list swatch and timeline band).
pub fn category_color(c: CleanupCategory) -> Color32 {
    match c {
        CleanupCategory::Pause => Color32::from_rgb(0x6b, 0x8f, 0xc7),
        CleanupCategory::Technical => Color32::from_rgb(0xe0, 0x5a, 0x47),
        CleanupCategory::Waiting => Color32::from_rgb(0xe0, 0xb0, 0x3c),
        CleanupCategory::Other => Color32::from_rgb(0xa0, 0x78, 0xd0),
    }
}

/// `m:ss` (or `h:mm:ss`) of a duration.
pub fn clock(t: Tick) -> String {
    let s = t.seconds().max(0.0).round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn total(l: &[CleanupSuggestion], f: impl Fn(&CleanupSuggestion) -> bool) -> Tick {
    l.iter().filter(|x| f(x)).map(CleanupSuggestion::duration).fold(Tick::ZERO, |a, b| a + b)
}

fn pill(app: &mut FilmcraftApp, ui: &mut egui::Ui, r: Rect, id: &str, label: &str, primary: bool, enabled: bool) -> bool {
    let t = app.tokens;
    let resp = ui.interact(r, egui::Id::unique(("cleanup-btn", id)), if enabled { Sense::click() } else { Sense::hover() });
    let bg = match (primary, enabled, resp.hovered()) {
        (true, true, true) => t.accent_hover,
        (true, true, false) => t.accent,
        (_, false, _) => t.field_bg,
        (false, true, true) => t.hover,
        (false, true, false) => t.field_bg,
    };
    ui.painter().rect_filled(r, 12.0, bg);
    let fg = if !enabled {
        t.text_faint
    } else if primary {
        Color32::WHITE
    } else {
        t.text
    };
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, Tokens::semibold(12.0), fg);
    app.auto.add(id, r, label);
    resp.clicked() && enabled
}

fn pill_width(ui: &egui::Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_string(), Tokens::semibold(12.0), Color32::WHITE).size().x + 22.0
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    let Some(seq) = app.session.active_sequence().cloned() else {
        crate::dock::placeholder(ui, rect, &t, tl!("Open a sequence to clean it up"));
        return;
    };
    let mut actions: Vec<(String, Value)> = Vec::new();
    let has_words = !app.transcript_cache.content(&app.session).words.is_empty();
    let list = seq.cleanup.clone();
    let rate = seq.settings.frame_rate;
    let df = seq.settings.drop_frame;
    let tc = |x: Tick| format_time(x, rate, df, TimeDisplay::Timecode, 48_000);

    // ---- toolbar: Find Pauses (≥ n s) · Accept All · Apply
    let bar = Rect::from_min_size(rect.min + vec2(10.0, 2.0), vec2((rect.width() - 20.0).max(0.0), 24.0));
    let mut x = bar.min.x;
    let find = tl!("Find pauses");
    let w = pill_width(ui, find);
    if pill(app, ui, Rect::from_min_size(pos2(x, bar.min.y), vec2(w, 24.0)), "text.cleanup.findPauses", find, false, has_words) {
        actions.push(("cleanup.findPauses".into(), json!({"minSeconds": app.ui.cleanup_min_seconds})));
    }
    x += w + 6.0;
    let field = Rect::from_min_size(pos2(x, bar.min.y + 1.0), vec2(64.0, 22.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(field).id_salt("cleanup-min"));
    let mut min = app.ui.cleanup_min_seconds;
    let dv = child.add(egui::DragValue::new(&mut min).range(1.0..=600.0).speed(1.0).suffix(" s").prefix("≥ "));
    if dv.changed() && min.is_finite() {
        app.ui.cleanup_min_seconds = min.clamp(1.0, 600.0);
    }
    app.auto.add("text.cleanup.minSeconds", dv.rect, "Shortest pause (seconds)");
    let dv = dv.on_hover_text(tl!("Shortest silence Find pauses proposes"));
    x = dv.rect.max.x.max(field.min.x + 64.0) + 10.0;
    let pending = list.iter().filter(|s| s.status == CleanupStatus::Pending).count();
    let accept_all = tl!("Accept all");
    let w = pill_width(ui, accept_all);
    if pill(app, ui, Rect::from_min_size(pos2(x, bar.min.y), vec2(w, 24.0)), "text.cleanup.acceptAll", accept_all, false, pending > 0) {
        actions.push(("cleanup.setStatus".into(), json!({"status": "accepted", "from": "pending"})));
    }
    x += w + 6.0;
    let accepted = list.iter().filter(|s| s.status == CleanupStatus::Accepted).count();
    let apply = tlf!("Cut {n} accepted", n = accepted);
    let w = pill_width(ui, &apply);
    if pill(app, ui, Rect::from_min_size(pos2(x, bar.min.y), vec2(w, 24.0)), "text.cleanup.apply", &apply, true, accepted > 0) {
        actions.push(("cleanup.apply".into(), json!({})));
        app.ui.cleanup_selected = None;
    }

    // ---- per category: swatch, count, accept the pending ones
    let row2 = Rect::from_min_size(pos2(bar.min.x, bar.max.y + 6.0), vec2(bar.width(), 22.0));
    let mut x = row2.min.x;
    for c in CleanupCategory::ALL {
        let n = list.iter().filter(|s| s.category == c).count();
        if n == 0 {
            continue;
        }
        let open = list.iter().filter(|s| s.category == c && s.status == CleanupStatus::Pending).count();
        let label = format!("{} {} · {}", crate::i18n::t(c.name()), n, clock(total(&list, |s| s.category == c && s.status != CleanupStatus::Rejected)));
        let w = ui.painter().layout_no_wrap(label.clone(), Tokens::ui(11.5), t.text).size().x + 26.0;
        let r = Rect::from_min_size(pos2(x, row2.min.y), vec2(w, 22.0));
        if r.max.x > rect.max.x {
            break;
        }
        let id = format!("text.cleanup.acceptCategory.{}", c.id());
        let resp = ui.interact(r, egui::Id::unique(&id), if open > 0 { Sense::click() } else { Sense::hover() });
        ui.painter().rect(r, 11.0, if resp.hovered() && open > 0 { t.hover } else { t.app_bg }, Stroke::new(1.0, category_color(c)), StrokeKind::Inside);
        ui.painter().circle_filled(pos2(r.min.x + 11.0, r.center().y), 4.0, category_color(c));
        ui.painter().text(pos2(r.min.x + 19.0, r.center().y), Align2::LEFT_CENTER, &label, Tokens::ui(11.5), t.text);
        app.auto.add(&id, r, &label);
        let tip = if open > 0 { tlf!("Accept the {n} open suggestions of this kind", n = open) } else { tl!("Nothing left to decide").to_string() };
        if resp.on_hover_text(tip).clicked() && open > 0 {
            actions.push(("cleanup.setStatus".into(), json!({"status": "accepted", "category": c.id(), "from": "pending"})));
        }
        x += w + 6.0;
    }

    // ---- summary
    let sum_y = row2.max.y + 4.0;
    let proposed = total(&list, |s| s.status != CleanupStatus::Rejected);
    let cut = total(&list, |s| s.status == CleanupStatus::Accepted);
    let summary =
        tlf!("{n} suggestions · {p} proposed · {a} accepted · sequence {d}", n = list.len(), p = clock(proposed), a = clock(cut), d = clock(seq.duration()));
    ui.painter().text(pos2(bar.min.x, sum_y + 8.0), Align2::LEFT_CENTER, &summary, Tokens::ui(11.0), t.text_dim);

    // ---- the list
    let area = Rect::from_min_max(pos2(rect.min.x + 6.0, sum_y + 20.0), pos2(rect.max.x - 6.0, rect.max.y - 4.0));
    if area.height() <= 10.0 {
        run(app, ui, actions);
        return;
    }
    ui.painter().rect_filled(area, 3.0, t.app_bg);
    if list.is_empty() {
        let c = area.center();
        let (head, note) = if has_words {
            (tl!("No suggestions yet"), tl!("Find pauses, or ask Claude to mark technical trouble and waiting."))
        } else {
            (tl!("Transcribe first"), tl!("Cleanup works from the transcript: transcribe in the Transcript tab, or import the Meet transcript."))
        };
        ui.painter().text(c - vec2(0.0, 10.0), Align2::CENTER_CENTER, head, Tokens::semibold(14.0), t.text);
        ui.painter().text(c + vec2(0.0, 12.0), Align2::CENTER_CENTER, note, Tokens::ui(11.5), t.text_dim);
        if !has_words {
            let label = tl!("Import Google Meet transcript…");
            let w = pill_width(ui, label);
            if pill(app, ui, Rect::from_center_size(c + vec2(0.0, 42.0), vec2(w, 24.0)), "text.cleanup.importMeet", label, true, true) {
                actions.push(("transcript.importMeet".into(), json!({})));
            }
        }
        run(app, ui, actions);
        return;
    }
    let selected = app.ui.cleanup_selected;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area.shrink(4.0)).id_salt("cleanup-list"));
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("cleanup-scroll").show(&mut child, |ui| {
        let width = (area.width() - 16.0).max(120.0);
        ui.set_width(width);
        for s in &list {
            let (r, resp) = ui.allocate_exact_size(vec2(width, 44.0), Sense::click());
            let row_id = format!("text.cleanup.row.{}", s.id);
            let sel = selected == Some(s.id);
            let bg = if sel {
                t.row_selected
            } else if resp.hovered() {
                t.hover
            } else {
                Color32::TRANSPARENT
            };
            ui.painter().rect_filled(r, 3.0, bg);
            let col = category_color(s.category);
            ui.painter().rect_filled(Rect::from_min_size(r.min + vec2(2.0, 4.0), vec2(4.0, r.height() - 8.0)), 2.0, col);
            let dim = s.status == CleanupStatus::Rejected;
            let fg = if dim { t.text_faint } else { t.text };
            let head = format!("{} – {}  ({})  {}", tc(s.start), tc(s.end), clock(s.duration()), crate::i18n::t(s.category.name()));
            ui.painter().text(r.min + vec2(12.0, 12.0), Align2::LEFT_CENTER, head, Tokens::semibold(12.0), fg);
            let mut sub = s.reason.clone();
            if !s.excerpt.is_empty() {
                if !sub.is_empty() {
                    sub.push_str(" — ");
                }
                sub.push('„');
                sub.push_str(&s.excerpt);
                sub.push('“');
            }
            let sub_rect = Rect::from_min_max(r.min + vec2(12.0, 22.0), pos2(r.max.x - 70.0, r.max.y - 2.0));
            let galley = ui.painter().layout(sub, Tokens::ui(11.0), if dim { t.text_faint } else { t.text_dim }, sub_rect.width().max(10.0));
            ui.painter().with_clip_rect(sub_rect).galley(sub_rect.min, galley, t.text_dim);
            app.auto.add(&row_id, r, &s.reason);
            // accept / reject toggles on the right
            for (k, (status, glyph, id_part, tip)) in
                [(CleanupStatus::Accepted, "✔", "accept", tl!("Cut this range")), (CleanupStatus::Rejected, "✖", "reject", tl!("Keep this range"))]
                    .into_iter()
                    .enumerate()
            {
                let br = Rect::from_center_size(pos2(r.max.x - 50.0 + k as f32 * 28.0, r.center().y), vec2(24.0, 24.0));
                let id = format!("text.cleanup.{id_part}.{}", s.id);
                let b = ui.interact(br, egui::Id::unique(&id), Sense::click());
                let on = s.status == status;
                let c = if on {
                    if status == CleanupStatus::Accepted { Color32::from_rgb(0x4c, 0xb0, 0x6a) } else { t.text_dim }
                } else if b.hovered() {
                    t.hover
                } else {
                    t.field_bg
                };
                ui.painter().rect_filled(br, 12.0, c);
                ui.painter().text(br.center(), Align2::CENTER_CENTER, glyph, Tokens::ui(12.0), if on { Color32::WHITE } else { t.text });
                app.auto.add(&id, br, tip);
                if b.on_hover_text(tip).clicked() {
                    let next = if on { CleanupStatus::Pending } else { status };
                    actions.push(("cleanup.setStatus".into(), json!({"status": next.id(), "ids": [s.id]})));
                }
            }
            if resp.clicked() {
                app.ui.cleanup_selected = Some(s.id);
                actions.push(("playhead.set".into(), json!({"time": s.start.0})));
            }
            let _ = resp.on_hover_text(tl!("Click to go there; ✔ cuts it, ✖ keeps it"));
        }
    });
    run(app, ui, actions);
}

fn run(app: &mut FilmcraftApp, ui: &egui::Ui, actions: Vec<(String, Value)>) {
    let ctx = ui.ctx().clone();
    for (cmd, p) in actions {
        if let Err(e) = crate::menus::invoke(app, &ctx, &cmd, p) {
            app.ui.status = e;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_formats() {
        assert_eq!(clock(Tick::from_seconds_f64(65.4)), "1:05");
        assert_eq!(clock(Tick::from_seconds_f64(3725.0)), "1:02:05");
        assert_eq!(clock(Tick(-5)), "0:00");
    }
}

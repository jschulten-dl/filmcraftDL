//! Window ▸ Cleanup (`cleanup.*`): propose ranges of a long recording for removal, review them,
//! then cut the accepted ones in one undoable step.
//!
//! - `cleanup.findPauses` proposes long silences (gaps in the transcript) in which the picture
//!   stays still too, so a silent live demo is kept.
//! - `cleanup.suggest` takes ranges from an agent that read the transcript (technical trouble,
//!   waiting…), by word index or time.
//! - `cleanup.setStatus` accepts / rejects, `cleanup.update` moves edges, `cleanup.apply`
//!   ripple-deletes the accepted ranges and moves the remaining suggestions with the edit.
//!
//! User guide: `docs/cleanup.md`.

use serde_json::{Value, json};

use filmcraft_edit::transcript::{self as tx, SeqWord};
use filmcraft_project::Sequence;
use filmcraft_project::cleanup::{self as cl, CleanupCategory, CleanupStatus, CleanupSuggestion};
use filmcraft_time::{FrameRate, Tick, TimeRange};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::transcript::sequence_words;
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, menu: &'static [&'static str], params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut: None, params, enabled, run, journal }
}

/// Most suggestions one sequence holds (a hostile `cleanup.suggest` can't grow it without bound).
pub const MAX_SUGGESTIONS: usize = 20_000;
/// Longest accepted time value (a week), so seconds → ticks can't overflow.
const MAX_SECONDS: f64 = 7.0 * 24.0 * 3600.0;
/// Most frames sampled by one `cleanup.findPauses`.
const MAX_SAMPLES: usize = 50_000;
/// Longest excerpt stored with a suggestion (characters).
const MAX_EXCERPT: usize = 400;

/// Thumbnail grid for picture-change detection.
const GRID_W: usize = 32;
const GRID_H: usize = 18;

// ---------------------------------------------------------------------------------------------
// Picture change

/// The mean luma of each cell of a `GRID_W`×`GRID_H` grid over an 8-bit luma plane (row-major,
/// `w`×`h`). `None` when the plane is empty or shorter than `w`×`h`.
pub fn luma_grid(luma: &[u8], w: usize, h: usize) -> Option<Vec<f32>> {
    if w == 0 || h == 0 || luma.len() < w.checked_mul(h)? {
        return None;
    }
    let mut sum = vec![0f64; GRID_W * GRID_H];
    let mut cnt = vec![0u32; GRID_W * GRID_H];
    // sample every other pixel in each direction: plenty for 1/576-of-the-picture cells
    let step_x = (w / (GRID_W * 8)).max(1);
    let step_y = (h / (GRID_H * 8)).max(1);
    for y in (0..h).step_by(step_y) {
        let gy = (y * GRID_H / h).min(GRID_H - 1);
        let row = luma.get(y * w..(y + 1) * w)?;
        for x in (0..w).step_by(step_x) {
            let gx = (x * GRID_W / w).min(GRID_W - 1);
            let c = gy * GRID_W + gx;
            if let (Some(s), Some(n), Some(v)) = (sum.get_mut(c), cnt.get_mut(c), row.get(x)) {
                *s += f64::from(*v);
                *n += 1;
            }
        }
    }
    Some(sum.iter().zip(&cnt).map(|(s, n)| if *n == 0 { 0.0 } else { (*s / f64::from(*n)) as f32 }).collect())
}

/// The fraction (0..1) of grid cells whose mean luma changed by more than `level` (0..255).
pub fn changed_fraction(a: &[f32], b: &[f32], level: f32) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let changed = a.iter().zip(b).filter(|(x, y)| (*x - *y).abs() > level).count();
    changed as f32 / n as f32
}

/// The parts of `range` that stay quiet for at least `min`, given samples `(time, active)` in time
/// order, where `active` says the picture changed since the previous sample. A change between two
/// samples makes the whole span between them active.
pub fn quiet_spans(range: TimeRange, samples: &[(Tick, bool)], min: Tick) -> Vec<TimeRange> {
    let mut out = Vec::new();
    let mut quiet_from = range.start;
    let mut prev = range.start;
    for &(t, active) in samples {
        let t = t.clamp(range.start, range.end().max(range.start));
        if active {
            if prev - quiet_from >= min && prev > quiet_from {
                out.push(TimeRange::from_bounds(quiet_from, prev));
            }
            quiet_from = t;
        }
        prev = t;
    }
    let end = range.end();
    if end - quiet_from >= min && end > quiet_from {
        out.push(TimeRange::from_bounds(quiet_from, end));
    }
    out
}

/// The grid of the topmost visible video at sequence time `t` (`None`: no video there, or it
/// could not be decoded).
fn picture_grid(s: &Session, seq: &Sequence, t: Tick) -> Option<Vec<f32>> {
    for track in seq.video_tracks.iter().rev() {
        if !track.enabled {
            continue;
        }
        let Some(it) = track.item_at(t) else { continue };
        if !it.enabled {
            continue;
        }
        let Some(src) = s.source(it.item) else { continue };
        if !src.info().has_video() {
            continue;
        }
        let req = filmcraft_media::FrameRequest { time: it.source_time_at(t), scale: 0.125 };
        let frame = src.video_frame(req).ok()?;
        return luma_grid(&frame.luma8(), frame.width as usize, frame.height as usize);
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Parameters

fn cat_p(p: &Value, cmd: &str) -> Result<Option<CleanupCategory>> {
    match p.get("category") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(c)) => {
            CleanupCategory::from_id(c).map(Some).ok_or_else(|| bad(cmd, format!("unknown category {c:?}; use pause, technical, waiting or other")))
        }
        Some(v) => Err(bad(cmd, format!("`category` must be a string, got {v}"))),
    }
}

fn status_p(p: &Value, k: &str, cmd: &str) -> Result<Option<CleanupStatus>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(c)) => {
            CleanupStatus::from_id(c).map(Some).ok_or_else(|| bad(cmd, format!("unknown status {c:?}; use pending, accepted or rejected")))
        }
        Some(v) => Err(bad(cmd, format!("`{k}` must be a string, got {v}"))),
    }
}

fn ids_p(p: &Value) -> Option<Vec<u64>> {
    match p.get("ids") {
        Some(Value::Array(a)) => Some(a.iter().filter_map(Value::as_u64).collect()),
        _ => u64_p(p, "id").map(|i| vec![i]),
    }
}

/// Seconds in `0..=MAX_SECONDS`.
fn seconds_p(p: &Value, k: &str, default: f64, cmd: &str) -> Result<f64> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let f = v.as_f64().ok_or_else(|| bad(cmd, format!("`{k}` must be a number of seconds")))?;
            if f.is_finite() && (0.0..=MAX_SECONDS).contains(&f) { Ok(f) } else { Err(bad(cmd, format!("`{k}` must be between 0 and {MAX_SECONDS} seconds"))) }
        }
    }
}

/// A time given as `<k>` (ticks) or `<k>Seconds`.
fn time_p(p: &Value, k: &str, cmd: &str) -> Result<Option<Tick>> {
    if let Some(v) = p.get(k).filter(|v| !v.is_null()) {
        let t = v.as_i64().ok_or_else(|| bad(cmd, format!("`{k}` must be an integer tick count")))?;
        if t < 0 || t > Tick::from_seconds_f64(MAX_SECONDS).0 {
            return Err(bad(cmd, format!("`{k}` is out of range")));
        }
        return Ok(Some(Tick(t)));
    }
    let ks = format!("{k}Seconds");
    if p.get(&ks).is_some_and(|v| !v.is_null()) {
        return Ok(Some(Tick::from_seconds_f64(seconds_p(p, &ks, 0.0, cmd)?)));
    }
    Ok(None)
}

fn seq_info(s: &Session, cmd: &str) -> Result<(FrameRate, Tick)> {
    let q = s.active_sequence().ok_or_else(|| bad(cmd, "no active sequence"))?;
    Ok((s.sequence_rate(), q.duration()))
}

/// Snap `[a, b)` to frames (nearest) inside `0..=dur`; `None` when nothing is left.
fn snap_range(a: Tick, b: Tick, rate: FrameRate, dur: Tick) -> Option<(Tick, Tick)> {
    let a = rate.snap_nearest(a).clamp(Tick::ZERO, dur.max(Tick::ZERO));
    let b = rate.snap_nearest(b).clamp(Tick::ZERO, dur.max(Tick::ZERO));
    (b > a).then_some((a, b))
}

/// The words spoken in `[a, b)`, joined and shortened to `MAX_EXCERPT` characters.
fn excerpt(words: &[SeqWord], a: Tick, b: Tick) -> String {
    let mut out = String::new();
    for w in words.iter().filter(|w| w.end > a && w.start < b) {
        if out.chars().count() >= MAX_EXCERPT {
            out.push('…');
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

fn sug_json(x: &CleanupSuggestion) -> Value {
    json!({
        "id": x.id, "start": x.start.0, "end": x.end.0,
        "startSeconds": x.start.seconds(), "endSeconds": x.end.seconds(), "seconds": x.duration().seconds(),
        "category": x.category.id(), "reason": x.reason, "excerpt": x.excerpt, "status": x.status.id(), "source": x.source,
    })
}

fn list_of(s: &Session) -> Vec<CleanupSuggestion> {
    s.active_sequence().map(|q| q.cleanup.clone()).unwrap_or_default()
}

fn has_suggestions(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if list_of(s).is_empty() { Err("there are no cleanup suggestions (Find Pauses, or let an agent suggest ranges)".into()) } else { Ok(()) }
}

fn has_accepted(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if list_of(s).iter().any(|x| x.status == CleanupStatus::Accepted) { Ok(()) } else { Err("no cleanup suggestion is accepted".into()) }
}

fn has_words(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if sequence_words(s).is_empty() { Err("the sequence has no transcript (Transcribe first)".into()) } else { Ok(()) }
}

// ---------------------------------------------------------------------------------------------
// Commands

/// The silences of the sequence transcript at least `min` long (before the first word, between
/// words, after the last), with `keep` left on each side, frame aligned.
fn silent_gaps(words: &[SeqWord], min: Tick, keep: Tick, rate: FrameRate, dur: Tick) -> Vec<TimeRange> {
    let mut out = tx::find_pauses(words, min, keep, rate);
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return if dur >= min && dur > Tick::ZERO { vec![TimeRange::from_bounds(Tick::ZERO, dur)] } else { Vec::new() };
    };
    if first.start >= min
        && let Some((a, b)) = snap_range(Tick::ZERO, first.start - keep, rate, dur)
    {
        out.insert(0, TimeRange::from_bounds(a, b));
    }
    if dur - last.end >= min
        && let Some((a, b)) = snap_range(last.end + keep, dur, rate, dur)
    {
        out.push(TimeRange::from_bounds(a, b));
    }
    out
}

fn find_pauses(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "cleanup.findPauses";
    let (rate, dur) = seq_info(s, CMD)?;
    let min = Tick::from_seconds_f64(seconds_p(p, "minSeconds", 20.0, CMD)?.max(0.5));
    let keep = Tick::from_seconds_f64(seconds_p(p, "keepSeconds", 0.5, CMD)?);
    let step = Tick::from_seconds_f64(seconds_p(p, "stepSeconds", 1.0, CMD)?.max(0.1));
    let motion = bool_p(p, "motion").unwrap_or(true);
    let level = f64_p(p, "motionLevel").filter(|v| v.is_finite()).unwrap_or(6.0).clamp(0.0, 255.0) as f32;
    let area = f64_p(p, "motionArea").filter(|v| v.is_finite()).unwrap_or(0.002).clamp(0.0, 1.0) as f32;

    let words = sequence_words(s);
    let gaps = silent_gaps(&words, min, keep, rate, dur);
    let seq = s.active_sequence().cloned().ok_or_else(|| bad(CMD, "no active sequence"))?;

    let mut found: Vec<TimeRange> = Vec::new();
    let mut sampled = 0usize;
    let mut kept_for_motion = Tick::ZERO;
    for g in gaps {
        if !motion || sampled >= MAX_SAMPLES {
            found.push(g);
            continue;
        }
        // sample the picture every `step` through the gap, the last sample at its end
        let mut samples: Vec<(Tick, bool)> = Vec::new();
        let mut prev = picture_grid(s, &seq, g.start);
        let mut t = g.start;
        while t < g.end() && sampled < MAX_SAMPLES {
            t = (t + step).min(g.end());
            sampled += 1;
            let cur = picture_grid(s, &seq, t.min(g.end() - Tick(1)));
            let active = match (&prev, &cur) {
                (Some(a), Some(b)) => changed_fraction(a, b, level) > area,
                _ => false,
            };
            samples.push((t, active));
            prev = cur;
        }
        let quiet = quiet_spans(g, &samples, min);
        let quiet_len: Tick = quiet.iter().map(|r| r.duration).fold(Tick::ZERO, |a, b| a + b);
        kept_for_motion += g.duration - quiet_len;
        for r in quiet {
            if let Some((a, b)) = snap_range(r.start, r.end(), rate, dur) {
                found.push(TimeRange::from_bounds(a, b));
            }
        }
    }

    // replace the pending automatic pauses; keep decisions already taken
    let mut list = seq.cleanup.clone();
    list.retain(|x| !(x.category == CleanupCategory::Pause && x.source == "auto" && x.status == CleanupStatus::Pending));
    let mut added = 0usize;
    for r in found {
        if list.len() >= MAX_SUGGESTIONS {
            break;
        }
        if list.iter().any(|x| x.category == CleanupCategory::Pause && x.start < r.end() && r.start < x.end) {
            continue;
        }
        let secs = r.duration.seconds();
        list.push(CleanupSuggestion {
            id: cl::next_id(&list),
            start: r.start,
            end: r.end(),
            category: CleanupCategory::Pause,
            reason: format!("{secs:.0} s without speech, the picture stays still"),
            excerpt: String::new(),
            status: CleanupStatus::Pending,
            source: "auto".into(),
        });
        added += 1;
    }
    list.sort_by_key(|x| (x.start, x.id));
    s.edit_sequence("Find Pauses", move |q, _, _| {
        q.cleanup = list;
        Ok(())
    })?;
    let total: f64 =
        list_of(s).iter().filter(|x| x.category == CleanupCategory::Pause && x.status != CleanupStatus::Rejected).map(|x| x.duration().seconds()).sum();
    Ok(json!({"added": added, "pauseSeconds": total, "keptForMotionSeconds": kept_for_motion.seconds(), "framesSampled": sampled}))
}

fn suggest(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "cleanup.suggest";
    let (rate, dur) = seq_info(s, CMD)?;
    let items = p.get("suggestions").and_then(Value::as_array).ok_or_else(|| bad(CMD, "`suggestions` (array) is required"))?;
    if items.len() > MAX_SUGGESTIONS {
        return Err(bad(CMD, format!("at most {MAX_SUGGESTIONS} suggestions per call")));
    }
    let words = sequence_words(s);
    let mut list = list_of(s);
    if bool_p(p, "replace").unwrap_or(false) {
        list.retain(|x| !(x.source == "agent" && x.status == CleanupStatus::Pending));
    }
    let source = str_p(p, "source").filter(|v| matches!(*v, "agent" | "manual")).unwrap_or("agent").to_string();
    let mut added = Vec::new();
    let mut errors = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let r = (|| -> Result<CleanupSuggestion> {
            let (a, b) = if it.get("from").is_some_and(|v| !v.is_null()) {
                let from = u64_p(it, "from").ok_or_else(|| bad(CMD, "`from` must be a word index"))? as usize;
                let to = u64_p(it, "to").map(|n| n as usize).unwrap_or(from);
                let r = tx::word_range(&words, from, to, rate)
                    .ok_or_else(|| bad(CMD, format!("word index out of range (the transcript has {} words)", words.len())))?;
                (r.start, r.end())
            } else {
                let a = time_p(it, "start", CMD)?
                    .ok_or_else(|| bad(CMD, "give `from`/`to` (word indices), `start`/`end` (ticks) or `startSeconds`/`endSeconds`"))?;
                let b = time_p(it, "end", CMD)?.ok_or_else(|| bad(CMD, "`end` / `endSeconds` is required"))?;
                (a, b)
            };
            let (a, b) = snap_range(a, b, rate, dur).ok_or_else(|| bad(CMD, "the range is empty or outside the sequence"))?;
            let category = cat_p(it, CMD)?.unwrap_or(CleanupCategory::Other);
            let reason: String = str_p(it, "reason").unwrap_or("").trim().chars().take(MAX_EXCERPT).collect();
            let ex = match str_p(it, "excerpt") {
                Some(e) => e.chars().take(MAX_EXCERPT).collect(),
                None => excerpt(&words, a, b),
            };
            Ok(CleanupSuggestion { id: 0, start: a, end: b, category, reason, excerpt: ex, status: CleanupStatus::Pending, source: source.clone() })
        })();
        match r {
            Ok(mut x) => {
                if list.len() >= MAX_SUGGESTIONS {
                    errors.push(json!({"index": i, "error": "too many suggestions"}));
                    continue;
                }
                x.id = cl::next_id(&list);
                added.push(x.id);
                list.push(x);
            }
            Err(e) => errors.push(json!({"index": i, "error": e.to_string()})),
        }
    }
    if added.is_empty() && !errors.is_empty() {
        return Err(bad(CMD, format!("no suggestion was added: {}", Value::Array(errors))));
    }
    list.sort_by_key(|x| (x.start, x.id));
    s.edit_sequence("Suggest Cleanup", move |q, _, _| {
        q.cleanup = list;
        Ok(())
    })?;
    Ok(json!({"added": added, "errors": errors}))
}

/// `h:mm:ss` of a sequence time.
fn hms(t: Tick) -> String {
    let s = t.seconds().max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// The sequence transcript as compact numbered chunks for reading by an agent: speaker paragraphs
/// split into chunks of at most `maxWords` words, each with its word range (`from`/`to` for
/// `cleanup.suggest`), start time and text; paged with `offset` / `limit` (a 3-hour meeting has
/// tens of thousands of words, too many for one reply).
fn transcript(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "cleanup.transcript";
    let words = sequence_words(s);
    let gap = Tick::from_seconds_f64(seconds_p(p, "paragraphGapSeconds", 1.5, CMD)?);
    let max_words = u64_p(p, "maxWords").unwrap_or(40).clamp(5, 500) as usize;
    let offset = u64_p(p, "offset").unwrap_or(0) as usize;
    let limit = u64_p(p, "limit").unwrap_or(150).clamp(1, 2000) as usize;
    let mut chunks: Vec<std::ops::Range<usize>> = Vec::new();
    for r in tx::paragraphs(&words, gap) {
        let mut a = r.start;
        while a < r.end {
            let b = a.saturating_add(max_words).min(r.end);
            chunks.push(a..b);
            a = b;
        }
    }
    let total = chunks.len();
    let page: Vec<Value> = chunks
        .iter()
        .skip(offset)
        .take(limit)
        .filter_map(|r| {
            let first = words.get(r.start)?;
            let last = words.get(r.end.checked_sub(1)?)?;
            let text = words.get(r.clone())?.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            Some(json!({"from": r.start, "to": r.end - 1, "at": hms(first.start), "startSeconds": first.start.seconds(), "endSeconds": last.end.seconds(), "speaker": first.speaker, "text": text}))
        })
        .collect();
    let next = (offset.saturating_add(limit) < total).then(|| offset.saturating_add(limit));
    Ok(json!({"chunks": page, "total": total, "words": words.len(), "next": next}))
}

fn list(s: &mut Session, _: &Value) -> Result<Value> {
    let l = list_of(s);
    let mut totals = serde_json::Map::new();
    for c in CleanupCategory::ALL {
        let of = |st: CleanupStatus| l.iter().filter(|x| x.category == c && x.status == st).map(|x| x.duration().seconds()).sum::<f64>();
        totals.insert(
            c.id().into(),
            json!({"count": l.iter().filter(|x| x.category == c).count(), "pendingSeconds": of(CleanupStatus::Pending), "acceptedSeconds": of(CleanupStatus::Accepted)}),
        );
    }
    let duration = s.active_sequence().map(|q| q.duration().seconds()).unwrap_or(0.0);
    Ok(json!({"suggestions": l.iter().map(sug_json).collect::<Vec<_>>(), "totals": totals, "sequenceSeconds": duration}))
}

/// Which suggestions a command addresses: `ids`/`id`, else every one matching `category` and
/// `from` (status); `all: true` (or a filter) is required to address many at once.
fn select(l: &[CleanupSuggestion], p: &Value, cmd: &str) -> Result<Vec<u64>> {
    if let Some(ids) = ids_p(p) {
        let found: Vec<u64> = l.iter().filter(|x| ids.contains(&x.id)).map(|x| x.id).collect();
        if found.is_empty() {
            return Err(bad(cmd, "no suggestion has these ids"));
        }
        return Ok(found);
    }
    let cat = cat_p(p, cmd)?;
    let from = status_p(p, "from", cmd)?;
    if cat.is_none() && from.is_none() && !bool_p(p, "all").unwrap_or(false) {
        return Err(bad(cmd, "give `ids`, a `category` / `from` filter, or `all: true`"));
    }
    Ok(l.iter().filter(|x| cat.is_none_or(|c| x.category == c) && from.is_none_or(|f| x.status == f)).map(|x| x.id).collect())
}

fn set_status(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "cleanup.setStatus";
    let status = status_p(p, "status", CMD)?.ok_or_else(|| bad(CMD, "`status` (pending, accepted, rejected) is required"))?;
    let l = list_of(s);
    let ids = select(&l, p, CMD)?;
    let n = ids.len();
    let label = match status {
        CleanupStatus::Accepted => "Accept Cleanup",
        CleanupStatus::Rejected => "Reject Cleanup",
        CleanupStatus::Pending => "Reset Cleanup",
    };
    s.edit_sequence(label, move |q, _, _| {
        for x in q.cleanup.iter_mut().filter(|x| ids.contains(&x.id)) {
            x.status = status;
        }
        Ok(())
    })?;
    Ok(json!({"changed": n}))
}

fn update(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "cleanup.update";
    let (rate, dur) = seq_info(s, CMD)?;
    let id = u64_p(p, "id").ok_or_else(|| bad(CMD, "`id` is required"))?;
    let mut x = list_of(s).into_iter().find(|x| x.id == id).ok_or_else(|| bad(CMD, format!("no suggestion {id}")))?;
    let a = time_p(p, "start", CMD)?.unwrap_or(x.start);
    let b = time_p(p, "end", CMD)?.unwrap_or(x.end);
    let (a, b) = snap_range(a, b, rate, dur).ok_or_else(|| bad(CMD, "the range is empty or outside the sequence"))?;
    if (a, b) != (x.start, x.end) {
        x.excerpt = excerpt(&sequence_words(s), a, b);
    }
    x.start = a;
    x.end = b;
    if let Some(c) = cat_p(p, CMD)? {
        x.category = c;
    }
    if let Some(r) = str_p(p, "reason") {
        x.reason = r.trim().chars().take(MAX_EXCERPT).collect();
    }
    if let Some(st) = status_p(p, "status", CMD)? {
        x.status = st;
    }
    let out = sug_json(&x);
    // one undo step per drag (`merge` names the gesture)
    let merge = str_p(p, "merge").map(|m| format!("cleanup.update:{id}:{m}"));
    s.edit_sequence_as("Edit Cleanup Range", merge.as_deref(), move |q, _, _| {
        if let Some(y) = q.cleanup.iter_mut().find(|y| y.id == id) {
            *y = x;
        }
        q.cleanup.sort_by_key(|x| (x.start, x.id));
        Ok(())
    })?;
    Ok(out)
}

fn remove(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "cleanup.remove";
    let l = list_of(s);
    let ids = if ids_p(p).is_none() && cat_p(p, CMD)?.is_none() && status_p(p, "from", CMD)?.is_none() {
        l.iter().map(|x| x.id).collect()
    } else {
        select(&l, p, CMD)?
    };
    let n = ids.len();
    s.edit_sequence("Remove Cleanup Suggestions", move |q, _, _| {
        q.cleanup.retain(|x| !ids.contains(&x.id));
        Ok(())
    })?;
    Ok(json!({"removed": n}))
}

fn apply(s: &mut Session, _: &Value) -> Result<Value> {
    let l = list_of(s);
    let ranges = tx::merge_ranges(l.iter().filter(|x| x.status == CleanupStatus::Accepted && x.end > x.start).map(CleanupSuggestion::range).collect());
    if ranges.is_empty() {
        return Err(EngineError::Other("no cleanup suggestion is accepted".into()));
    }
    let n = l.iter().filter(|x| x.status == CleanupStatus::Accepted).count();
    let rest: Vec<CleanupSuggestion> = l.into_iter().filter(|x| x.status != CleanupStatus::Accepted).collect();
    let rest = cl::remap(&rest, &ranges);
    let total = s.edit_sequence("Apply Cleanup", move |q, ctx, _| {
        let t = tx::ripple_delete_ranges(q, ranges, ctx);
        q.cleanup = rest;
        Ok(t)
    })?;
    Ok(json!({"applied": n, "removedSeconds": total.seconds()}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "cleanup.findPauses",
            "Find Pauses",
            &["Sequence", "Cleanup"],
            r#"{"minSeconds":20?,"keepSeconds":0.5?,"motion":true?,"stepSeconds":1?,"motionLevel":6?,"motionArea":0.002?}"#,
            has_words,
            find_pauses,
            true,
        ),
        spec(
            "cleanup.suggest",
            "Suggest Cleanup Ranges",
            &[],
            r#"{"suggestions":[{"from":word?,"to":word?,"start":tick?,"end":tick?,"startSeconds":f?,"endSeconds":f?,"category":"technical|waiting|pause|other","reason":str,"excerpt":str?}],"replace":bool?}"#,
            has_seq,
            suggest,
            true,
        ),
        spec(
            "cleanup.transcript",
            "Read Transcript for Cleanup",
            &[],
            r#"{"offset":n?,"limit":150?,"maxWords":40?,"paragraphGapSeconds":1.5?}"#,
            has_words,
            transcript,
            false,
        ),
        spec("cleanup.list", "List Cleanup Suggestions", &[], "{}", always, list, false),
        spec(
            "cleanup.setStatus",
            "Set Cleanup Status",
            &[],
            r#"{"status":"pending|accepted|rejected","ids":[n]?,"category":str?,"from":"pending"?,"all":bool?}"#,
            has_suggestions,
            set_status,
            true,
        ),
        spec(
            "cleanup.update",
            "Edit Cleanup Range",
            &[],
            r#"{"id":n,"start":tick?,"end":tick?,"startSeconds":f?,"endSeconds":f?,"category":str?,"reason":str?,"status":str?,"merge":str?}"#,
            has_suggestions,
            update,
            true,
        ),
        spec(
            "cleanup.remove",
            "Remove Cleanup Suggestions",
            &["Sequence", "Cleanup"],
            r#"{"ids":[n]?,"category":str?,"from":str?}"#,
            has_suggestions,
            remove,
            true,
        ),
        spec("cleanup.apply", "Apply Accepted Cleanup", &["Sequence", "Cleanup"], "{}", has_accepted, apply, true),
    ]
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn grid_and_change() {
        assert!(luma_grid(&[], 0, 0).is_none());
        assert!(luma_grid(&[1, 2, 3], 4, 4).is_none(), "short plane");
        let (w, h) = (64, 36);
        let a = vec![10u8; w * h];
        let mut b = a.clone();
        // brighten one 2x2 corner block = one grid cell
        for y in 0..2 {
            for x in 0..2 {
                b[y * w + x] = 200;
            }
        }
        let ga = luma_grid(&a, w, h).unwrap();
        let gb = luma_grid(&b, w, h).unwrap();
        assert_eq!(ga.len(), GRID_W * GRID_H);
        let f = changed_fraction(&ga, &gb, 6.0);
        assert!(f > 0.0 && f < 0.01, "{f}");
        assert_eq!(changed_fraction(&ga, &ga, 6.0), 0.0);
        assert_eq!(changed_fraction(&[], &gb, 6.0), 0.0);
    }

    #[test]
    fn quiet_spans_split_on_activity() {
        let s = |x: i64| Tick(x);
        let r = TimeRange::from_bounds(s(0), s(100));
        // activity between 40 and 50 splits the range in two quiet parts
        let samples: Vec<(Tick, bool)> = (1..=10).map(|i| (s(i * 10), i == 5)).collect();
        assert_eq!(quiet_spans(r, &samples, s(20)), vec![TimeRange::from_bounds(s(0), s(40)), TimeRange::from_bounds(s(50), s(100))]);
        // a short quiet part is dropped
        assert_eq!(quiet_spans(r, &samples, s(45)), vec![TimeRange::from_bounds(s(50), s(100))]);
        // all active: nothing
        let busy: Vec<(Tick, bool)> = (1..=10).map(|i| (s(i * 10), true)).collect();
        assert!(quiet_spans(r, &busy, s(5)).is_empty());
        // no samples: the whole range
        assert_eq!(quiet_spans(r, &[], s(20)), vec![r]);
    }

    #[test]
    fn excerpt_is_bounded() {
        assert_eq!(excerpt(&[], Tick(0), Tick(10)), "");
    }
}

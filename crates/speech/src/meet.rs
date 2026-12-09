//! Google Meet transcripts: read the transcript document Meet writes for a recorded meeting, and
//! place its words on the recording's timeline.
//!
//! A Meet transcript (a Google Doc, downloaded as Word — see [`crate::docx`] — plain text or Markdown) has a short header (title
//! with date, participants), a "Transcript" / "Transkript" heading, then one line per turn,
//! `Name: what was said`, with a timestamp line (`00:05:00`) about every five minutes of the
//! meeting and a closing line holding the meeting's length (`Meeting ended after 03:11:01`).
//! Stretches without speech are skipped by the timestamps (`01:10:00` is followed by `02:15:00`).
//!
//! The timestamps are far too coarse to cut on, so [`place`] puts the words where the recording
//! has speech: within each timestamp block it spreads the block's words, in order and in
//! proportion to their length, over the block's voiced frames ([`SpeechMap`], from the audio
//! level). Silences then fall between words, which is what pause detection and cleanup need.
//! Without audio the words are spread evenly over the block.
//!
//! Parsing is tolerant: Markdown markers (`#`, `**`), a byte-order mark and Windows line ends
//! are ignored, a line without `Name:` continues the previous turn, and the header is skipped
//! when the transcript heading is found.

use filmcraft_project::{Speaker, Transcript, Word};
use filmcraft_time::{TICKS_PER_SECOND, Tick};

/// Largest transcript text accepted (characters).
pub const MAX_TEXT: usize = 32 * 1024 * 1024;
/// Most words placed from one transcript.
const MAX_WORDS: usize = 2_000_000;
/// Longest speaker name accepted before `:` (characters).
const MAX_NAME: usize = 60;

/// One turn: who spoke and what was said.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    /// Index into [`MeetTranscript::speakers`].
    pub speaker: usize,
    pub text: String,
}

/// The turns after one timestamp line.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// Meeting time of the timestamp (0 for the turns before the first one).
    pub start: Tick,
    pub turns: Vec<Turn>,
}

/// A parsed Meet transcript.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeetTranscript {
    /// Speaker names in order of first appearance.
    pub speakers: Vec<String>,
    pub blocks: Vec<Block>,
    /// The meeting's length from the closing line, when there is one.
    pub end: Option<Tick>,
}

impl MeetTranscript {
    pub fn word_count(&self) -> usize {
        self.blocks.iter().flat_map(|b| &b.turns).map(|t| t.text.split_whitespace().count()).sum()
    }
}

/// `h:mm:ss` / `hh:mm:ss` (or `mm:ss`) as meeting time.
fn parse_time(s: &str) -> Option<Tick> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let nums: Vec<i64> = parts.iter().filter_map(|p| p.parse().ok()).collect();
    let secs = match nums.as_slice() {
        [h, m, s] if *m < 60 && *s < 60 => h.checked_mul(3600)?.checked_add(m * 60 + s)?,
        [m, s] if *s < 60 => m.checked_mul(60)?.checked_add(*s)?,
        _ => return None,
    };
    Some(Tick(secs.checked_mul(TICKS_PER_SECOND)?))
}

/// A time somewhere inside a line (`… after 03:11:01 …`).
fn time_inside(line: &str) -> Option<Tick> {
    line.split(|c: char| !(c.is_ascii_digit() || c == ':')).filter(|w| w.matches(':').count() == 2).find_map(parse_time)
}

/// A line without Markdown decoration.
fn clean(line: &str) -> String {
    let l = line.trim_start_matches('\u{feff}').trim();
    let l = l.trim_start_matches('#').trim();
    l.replace("**", "").replace("__", "").trim().to_string()
}

fn is_transcript_heading(l: &str) -> bool {
    let l = l.trim().trim_end_matches(':').to_lowercase();
    matches!(l.as_str(), "transcript" | "transkript" | "transcription" | "transcripción" | "transcrição" | "trascrizione")
}

/// `Name: text` → (name, text).
fn speaker_line(l: &str) -> Option<(&str, &str)> {
    let (name, text) = l.split_once(':')?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.split_whitespace().count() > 6 || name.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    // a URL ("https://…") or a time ("… nach 03:11:01") is no speaker
    if text.starts_with("//") || name.ends_with(|c: char| c.is_ascii_digit()) && text.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some((name, text.trim()))
}

/// Parse a Meet transcript (plain text or Markdown export of the Google Doc).
pub fn parse(text: &str) -> Result<MeetTranscript, String> {
    if text.len() > MAX_TEXT {
        return Err(format!("the transcript is larger than {} MB", MAX_TEXT / (1024 * 1024)));
    }
    let lines: Vec<String> = text.lines().map(clean).collect();
    // skip the header when the transcript heading is there
    let from = lines.iter().position(|l| is_transcript_heading(l)).map_or(0, |i| i + 1);
    let mut out = MeetTranscript { blocks: vec![Block { start: Tick::ZERO, turns: Vec::new() }], ..Default::default() };
    for l in lines.iter().skip(from) {
        if l.is_empty() {
            continue;
        }
        if let Some(t) = parse_time(l) {
            out.blocks.push(Block { start: t, turns: Vec::new() });
            continue;
        }
        if let Some((name, said)) = speaker_line(l) {
            let speaker = match out.speakers.iter().position(|s| s == name) {
                Some(i) => i,
                None => {
                    out.speakers.push(name.to_string());
                    out.speakers.len() - 1
                }
            };
            if let Some(b) = out.blocks.last_mut() {
                b.turns.push(Turn { speaker, text: said.to_string() });
            }
            continue;
        }
        if let Some(t) = time_inside(l) {
            // the closing line: "Meeting ended after 03:11:01"
            out.end = Some(t);
            continue;
        }
        // a line without a speaker continues the previous turn
        if let Some(turn) = out.blocks.last_mut().and_then(|b| b.turns.last_mut()) {
            turn.text.push(' ');
            turn.text.push_str(l);
        }
    }
    out.blocks.retain(|b| !b.turns.is_empty());
    // timestamps must not go back in time
    let mut last = Tick::ZERO;
    for b in &mut out.blocks {
        b.start = b.start.max(last);
        last = b.start;
    }
    if out.blocks.is_empty() {
        return Err("no `Name: text` lines found; is this a Google Meet transcript?".into());
    }
    if out.word_count() > MAX_WORDS {
        return Err(format!("the transcript has more than {MAX_WORDS} words"));
    }
    Ok(out)
}

/// Where the recording has speech: one flag per frame of `frame` ticks, from media time 0.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechMap {
    pub frame: Tick,
    pub voiced: Vec<bool>,
}

impl SpeechMap {
    /// From frame levels in dBFS (see [`crate::vad::frame_db`]): voiced above the clip's
    /// speech/silence threshold ([`crate::vad::threshold`]), with gaps shorter than `bridge`
    /// frames between voiced frames filled (the breaks between words of one sentence).
    pub fn from_db(db: &[f32], frame: Tick, bridge: usize) -> Self {
        let thr = crate::vad::threshold(db);
        let mut voiced: Vec<bool> = db.iter().map(|v| *v > thr).collect();
        let mut last_voice: Option<usize> = None;
        for i in 0..voiced.len() {
            if voiced.get(i).copied().unwrap_or(false) {
                if let Some(p) = last_voice
                    && i - p > 1
                    && i - p <= bridge.saturating_add(1)
                {
                    for v in voiced.iter_mut().take(i).skip(p + 1) {
                        *v = true;
                    }
                }
                last_voice = Some(i);
            }
        }
        Self { frame, voiced }
    }

    fn time(&self, i: usize) -> Tick {
        Tick(self.frame.0.saturating_mul(i as i64))
    }

    /// Frame index at time `t` (clamped to the map).
    fn index(&self, t: Tick) -> usize {
        if self.frame.0 <= 0 {
            return 0;
        }
        ((t.0.max(0) / self.frame.0) as usize).min(self.voiced.len())
    }
}

/// Place a parsed transcript on media time. `offset` is the media time of the meeting's 0:00 (the
/// recording started `-offset` after the transcript); `duration` is the recording's length (the
/// last block ends there, or at the meeting's end, whichever is earlier).
pub fn place(m: &MeetTranscript, speech: Option<&SpeechMap>, offset: Tick, duration: Tick, language: &str) -> Transcript {
    let mut out = Transcript {
        language: language.to_string(),
        source: "google-meet".into(),
        speakers: m.speakers.iter().map(|n| Speaker { name: n.clone() }).collect(),
        words: Vec::new(),
    };
    let end_all = m.end.map(|e| (e + offset).min(duration)).unwrap_or(duration);
    for (k, b) in m.blocks.iter().enumerate() {
        let start = (b.start + offset).max(Tick::ZERO);
        let end = m.blocks.get(k + 1).map(|n| n.start + offset).unwrap_or(end_all).min(duration).max(start);
        if end <= start {
            continue;
        }
        // the block's words with their speaker and weight (letters + 1 for the space)
        let words: Vec<(&str, u32)> = b.turns.iter().flat_map(|t| t.text.split_whitespace().map(move |w| (w, t.speaker as u32))).collect();
        if words.is_empty() {
            continue;
        }
        let weights: Vec<f64> = words.iter().map(|(w, _)| w.chars().count() as f64 + 1.0).collect();
        let total: f64 = weights.iter().sum::<f64>().max(1.0);
        // voiced frames of the block, else every frame (even spread)
        let frames: Vec<usize> = match speech {
            Some(sm) if sm.frame.0 > 0 => {
                let (a, z) = (sm.index(start), sm.index(end));
                let v: Vec<usize> = (a..z).filter(|i| sm.voiced.get(*i).copied().unwrap_or(false)).collect();
                // too little voice for the words (a wrong offset, music, a quiet speaker): spread
                // evenly; every word needs a frame of its own, better two
                if v.len() < words.len().saturating_mul(2) || (v.len() as f64) < (z - a) as f64 * 0.05 { Vec::new() } else { v }
            }
            _ => Vec::new(),
        };
        let n = frames.len();
        let mut c = 0.0;
        let mut next_free = 0usize;
        for ((text, speaker), w) in words.iter().zip(&weights) {
            let (p0, p1) = (c / total, (c + w) / total);
            c += w;
            let (ws, we) = match speech {
                Some(sm) if n > 0 => {
                    // frames [i0, i1) of the voiced list, in order and never shared
                    let i0 = ((p0 * n as f64).floor() as usize).max(next_free).min(n - 1);
                    let i1 = ((p1 * n as f64).round() as usize).max(i0 + 1).min(n);
                    next_free = i1;
                    let run = frames.get(i0..i1).unwrap_or_default();
                    let (Some(&f0), Some(&last)) = (run.first(), run.last()) else { continue };
                    // a word never spans a silence: end it with the run of voice it starts in
                    let f1 = run.windows(2).find(|p| p[1] != p[0] + 1).map_or(last, |p| p[0]);
                    (sm.time(f0).max(start), sm.time(f1 + 1).min(end))
                }
                _ => {
                    let span = (end - start).0 as f64;
                    (start + Tick((span * p0).round() as i64), start + Tick((span * p1).round() as i64))
                }
            };
            if we > ws {
                let mut word = Word::new(*text, ws, we);
                word.speaker = Some(*speaker);
                out.words.push(word);
            }
        }
    }
    out.normalize();
    // words squeezed to nothing (the last frame of a block shared) carry no time to cut on
    out.words.retain(|w| w.end > w.start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sec(s: f64) -> Tick {
        Tick::from_seconds_f64(s)
    }

    const SAMPLE: &str = "\u{feff}## **Aufnahme 2026-01-05 10:00 GMT+1 – Transkript**\r\n\r\n# **Teilnehmer**\n\nAnna A, Ben B\n\n# **Transkript**\n\nAnna A: Hallo zusammen.\n\nBen B: Hört ihr mich?\nIch höre nichts.\n\n### 00:05:00\n\nAnna A: Weiter geht es.\n\n### Besprechung beendet nach 00:06:00 👋\n";

    #[test]
    fn parses_header_blocks_speakers_and_end() {
        let m = parse(SAMPLE).unwrap();
        assert_eq!(m.speakers, ["Anna A", "Ben B"]);
        assert_eq!(m.blocks.len(), 2);
        assert_eq!(m.blocks[0].start, Tick::ZERO);
        assert_eq!(m.blocks[0].turns[1].text, "Hört ihr mich? Ich höre nichts.", "continuation line joins the turn");
        assert_eq!(m.blocks[1].start, sec(300.0));
        assert_eq!(m.end, Some(sec(360.0)));
        assert_eq!(m.word_count(), 11);
        // plain-text export (no Markdown) reads the same
        let plain = SAMPLE.replace("### ", "").replace("# ", "").replace("**", "");
        assert_eq!(parse(&plain).unwrap(), m);
    }

    #[test]
    fn rejects_text_without_turns() {
        assert!(parse("").is_err());
        assert!(parse("just some notes\nwithout speakers").is_err());
        assert!(parse("12: 34").is_err(), "digits are no speaker");
        assert_eq!(parse_time("1:02:03"), Some(sec(3723.0)));
        assert_eq!(parse_time("99:61"), None);
        assert_eq!(parse_time("1:2:3:4"), None);
        assert_eq!(parse_time("9999999999:00:00"), None, "overflow is refused");
    }

    #[test]
    fn places_words_on_voiced_frames() {
        let m = parse(SAMPLE).unwrap();
        // 1 s frames: voice 0–20 s, silence 20–300 s, voice 300–330 s
        let voiced: Vec<bool> = (0..400).map(|i| i < 20 || (300..330).contains(&i)).collect();
        let sm = SpeechMap { frame: sec(1.0), voiced };
        let t = place(&m, Some(&sm), Tick::ZERO, sec(400.0), "de");
        t.check().unwrap();
        assert_eq!(t.words.len(), 11);
        assert_eq!(t.source, "google-meet");
        assert_eq!(t.speaker_name(&t.words[2]).as_deref(), Some("Ben B"));
        let first_block_end = t.words[7].end;
        assert!(first_block_end <= sec(20.0), "first block's words stay in its voice: {first_block_end:?}");
        assert!(t.words[8].start >= sec(300.0), "second block starts at its timestamp");
        assert!(t.words[10].end <= sec(330.0));
        assert!(t.words.iter().all(|w| w.end > w.start), "every word has a length");
        // too little voice for the words: spread evenly instead of stacking them on one frame
        let scarce = SpeechMap { frame: sec(1.0), voiced: (0..400).map(|i| i == 0 || i == 300).collect() };
        let t = place(&m, Some(&scarce), Tick::ZERO, sec(400.0), "de");
        assert_eq!(t.words.len(), 11);
        assert!(t.words.iter().all(|w| w.end > w.start));
        // without audio the words spread over the whole block
        let even = place(&m, None, Tick::ZERO, sec(400.0), "de");
        assert!(even.words[7].end > sec(250.0));
        // an offset moves everything; blocks past the recording's end are dropped
        let shifted = place(&m, None, sec(10.0), sec(200.0), "de");
        assert!(shifted.words[0].start >= sec(10.0));
        assert_eq!(shifted.words.len(), 8);
    }

    #[test]
    fn speech_map_bridges_short_gaps() {
        let db = vec![-20.0, -80.0, -20.0, -80.0, -80.0, -80.0, -20.0];
        let sm = SpeechMap::from_db(&db, sec(0.1), 1);
        assert_eq!(sm.voiced, [true, true, true, false, false, false, true]);
        assert_eq!(SpeechMap::from_db(&[], sec(0.1), 3).voiced, Vec::<bool>::new());
    }

    #[test]
    fn hostile_inputs_do_not_panic() {
        for s in ["::::", ": : :", "\n\n### 00:00:00\n", "A:\n### 99:99:99\nB: x", "A: x\n### 5:00\n### 1:00\nB: y"] {
            if let Ok(m) = parse(s) {
                let _ = place(&m, Some(&SpeechMap { frame: Tick(0), voiced: vec![true; 3] }), Tick(-5), Tick::ZERO, "");
                let _ = place(&m, Some(&SpeechMap { frame: sec(1.0), voiced: vec![true; 3] }), Tick::ZERO, sec(5.0), "");
            }
        }
    }
}

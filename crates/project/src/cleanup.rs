//! Cleanup suggestions (Window ▸ Cleanup): ranges of a sequence proposed for removal, each with a
//! category and a reason, that the editor accepts or rejects before they are cut.
//!
//! Suggestions come from the automatic pause finder (`cleanup.findPauses`: long silence while the
//! picture stays still) or from an agent that read the transcript (`cleanup.suggest`, e.g.
//! "screen sharing does not work"). They live on the [`Sequence`](crate::Sequence) in sequence
//! time; `cleanup.apply` ripple-deletes the accepted ones and moves the rest with the edit.

use filmcraft_time::{Tick, TimeRange};
use serde::{Deserialize, Serialize};

/// Why a range is proposed for removal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CleanupCategory {
    /// Long silence while the screen does not change.
    #[default]
    Pause,
    /// Technical or setup trouble: screen sharing, microphone, camera, connection.
    Technical,
    /// Waiting or idle time: waiting for someone, someone stepped away.
    Waiting,
    /// Anything else an agent or the editor marks.
    Other,
}

impl CleanupCategory {
    pub const ALL: [CleanupCategory; 4] = [Self::Pause, Self::Technical, Self::Waiting, Self::Other];

    /// The id used by commands (`"pause"`, `"technical"`, `"waiting"`, `"other"`).
    pub fn id(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Technical => "technical",
            Self::Waiting => "waiting",
            Self::Other => "other",
        }
    }

    /// The name shown in the UI.
    pub fn name(self) -> &'static str {
        match self {
            Self::Pause => "Pause",
            Self::Technical => "Technical / setup",
            Self::Waiting => "Waiting / idle",
            Self::Other => "Other",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id().eq_ignore_ascii_case(s.trim()))
    }
}

/// The editor's decision on a suggestion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CleanupStatus {
    #[default]
    Pending,
    Accepted,
    Rejected,
}

impl CleanupStatus {
    pub const ALL: [CleanupStatus; 3] = [Self::Pending, Self::Accepted, Self::Rejected];

    pub fn id(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id().eq_ignore_ascii_case(s.trim()))
    }
}

/// One range proposed for removal (sequence time, `start < end`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CleanupSuggestion {
    /// Unique within the sequence.
    pub id: u64,
    pub start: Tick,
    pub end: Tick,
    pub category: CleanupCategory,
    /// Why it should go (shown in the list).
    #[serde(default)]
    pub reason: String,
    /// What is said in the range (a transcript excerpt), if anything.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub excerpt: String,
    #[serde(default)]
    pub status: CleanupStatus,
    /// What proposed it: `"auto"` (the pause finder), `"agent"`, or `"manual"`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

impl CleanupSuggestion {
    pub fn range(&self) -> TimeRange {
        TimeRange::from_bounds(self.start, self.end.max(self.start))
    }
    pub fn duration(&self) -> Tick {
        (self.end - self.start).max(Tick::ZERO)
    }
}

/// The next free suggestion id of `list`.
pub fn next_id(list: &[CleanupSuggestion]) -> u64 {
    list.iter().map(|s| s.id).max().map_or(1, |m| m.saturating_add(1))
}

/// Move a sequence time through the ripple deletion of `removed` (sorted, merged, non-overlapping):
/// times after a removed range move left by its length, times inside one land on its start.
pub fn shift_through(t: Tick, removed: &[TimeRange]) -> Tick {
    let mut shift = Tick::ZERO;
    for r in removed {
        if t >= r.end() {
            shift += r.duration;
        } else if t > r.start {
            shift += t - r.start;
            break;
        } else {
            break;
        }
    }
    t - shift
}

/// The suggestions left after ripple-deleting `removed` (sorted, merged): each moves with the edit,
/// and those left empty are dropped.
pub fn remap(list: &[CleanupSuggestion], removed: &[TimeRange]) -> Vec<CleanupSuggestion> {
    list.iter()
        .filter_map(|s| {
            let start = shift_through(s.start, removed);
            let end = shift_through(s.end, removed);
            (end > start).then(|| CleanupSuggestion { start, end, ..s.clone() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sug(id: u64, a: i64, b: i64) -> CleanupSuggestion {
        CleanupSuggestion {
            id,
            start: Tick(a),
            end: Tick(b),
            category: CleanupCategory::Pause,
            reason: String::new(),
            excerpt: String::new(),
            status: CleanupStatus::Pending,
            source: String::new(),
        }
    }

    #[test]
    fn ids_and_names() {
        assert_eq!(CleanupCategory::from_id(" Technical "), Some(CleanupCategory::Technical));
        assert_eq!(CleanupCategory::from_id("nope"), None);
        assert_eq!(CleanupStatus::from_id("ACCEPTED"), Some(CleanupStatus::Accepted));
        assert_eq!(next_id(&[]), 1);
        assert_eq!(next_id(&[sug(4, 0, 1), sug(2, 0, 1)]), 5);
        assert_eq!(next_id(&[sug(u64::MAX, 0, 1)]), u64::MAX);
    }

    #[test]
    fn shift_and_remap() {
        let removed = [TimeRange::from_bounds(Tick(10), Tick(20)), TimeRange::from_bounds(Tick(30), Tick(35))];
        assert_eq!(shift_through(Tick(5), &removed), Tick(5));
        assert_eq!(shift_through(Tick(15), &removed), Tick(10));
        assert_eq!(shift_through(Tick(25), &removed), Tick(15));
        assert_eq!(shift_through(Tick(40), &removed), Tick(25));
        let out = remap(&[sug(1, 0, 12), sug(2, 12, 18), sug(3, 22, 40)], &removed);
        assert_eq!(out.len(), 2, "the range inside a removed one is dropped");
        assert_eq!((out[0].start, out[0].end), (Tick(0), Tick(10)));
        assert_eq!((out[1].id, out[1].start, out[1].end), (3, Tick(12), Tick(25)));
    }

    #[test]
    fn serde_round_trip_and_defaults() {
        let s: CleanupSuggestion = serde_json::from_str(r#"{"id":1,"start":0,"end":10,"category":"waiting"}"#).unwrap();
        assert_eq!(s.status, CleanupStatus::Pending);
        assert_eq!(s.category, CleanupCategory::Waiting);
        let back: CleanupSuggestion = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}

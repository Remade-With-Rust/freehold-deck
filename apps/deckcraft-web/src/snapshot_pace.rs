//! When to hand the host page a recovery copy of a document with unsaved changes.
//!
//! Encoding a document takes the page's only thread, so a copy waits for typing to pause, and copies
//! are spaced by many times what the last one took to encode: a small document is copied often, and
//! a huge one never stalls typing for long. A kill loses at most the edits since the last copy.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

/// Typing has paused for this long.
const IDLE_MS: f64 = 3_000.0;
/// Copies are at least this far apart.
const FLOOR_MS: f64 = 10_000.0;
/// Copies are at least this many encodes apart.
const ENCODES_APART: f64 = 20.0;

#[derive(Debug, Default)]
pub struct SnapshotPace {
    /// The document's edit counter when last seen.
    seen: Option<u64>,
    /// When an edit not yet copied was last seen.
    edited_at: Option<f64>,
    /// When the last copy was taken, and how long its encode took.
    last: Option<(f64, f64)>,
}

impl SnapshotPace {
    /// Whether a copy is due now, given the document's edit counter and whether it's dirty.
    pub fn due(&mut self, now: f64, edits: u64, dirty: bool) -> bool {
        if self.seen != Some(edits) {
            // The first sight of a document isn't an edit, unless it's already dirty.
            if self.seen.is_some() || dirty {
                self.edited_at = Some(now);
            }
            self.seen = Some(edits);
        }
        if !dirty {
            self.edited_at = None;
            return false;
        }
        let Some(edited_at) = self.edited_at else { return false };
        if now - edited_at < IDLE_MS {
            return false;
        }
        self.last.is_none_or(|(at, encode_ms)| now - at >= FLOOR_MS.max(ENCODES_APART * encode_ms))
    }

    /// An edit is waiting for its copy, so the page should keep ticking even with nothing to draw.
    pub fn waiting(&self) -> bool {
        self.edited_at.is_some()
    }

    /// The copy was taken (or failed, which waits as long, so a failure can't repeat every frame).
    pub fn taken(&mut self, now: f64, encode_ms: f64) {
        self.last = Some((now, encode_ms));
        self.edited_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_document_never_gets_a_copy() {
        let mut p = SnapshotPace::default();
        assert!(!p.due(0.0, 1, false));
        assert!(!p.due(60_000.0, 1, false));
        assert!(!p.waiting());
    }

    #[test]
    fn a_copy_waits_for_typing_to_pause() {
        let mut p = SnapshotPace::default();
        assert!(!p.due(0.0, 1, false));
        assert!(!p.due(1_000.0, 2, true), "just edited");
        assert!(p.waiting());
        assert!(!p.due(3_500.0, 3, true), "still typing");
        assert!(!p.due(6_000.0, 3, true), "2.5 s since the last edit");
        assert!(p.due(6_500.0, 3, true), "3 s since the last edit");
    }

    #[test]
    fn copies_are_at_least_ten_seconds_apart() {
        let mut p = SnapshotPace::default();
        assert!(!p.due(0.0, 1, true));
        assert!(p.due(3_000.0, 1, true));
        p.taken(3_000.0, 5.0);
        assert!(!p.waiting());
        assert!(!p.due(4_000.0, 2, true));
        assert!(!p.due(12_000.0, 2, true), "paused, but only 9 s after the last copy");
        assert!(p.due(13_000.0, 2, true));
    }

    #[test]
    fn a_slow_encode_spaces_copies_further_apart() {
        let mut p = SnapshotPace::default();
        p.due(0.0, 1, true);
        p.taken(3_000.0, 2_000.0);
        p.due(4_000.0, 2, true);
        assert!(!p.due(42_000.0, 2, true), "39 s: an encode of 2 s means 40 s apart");
        assert!(p.due(43_000.0, 2, true));
    }

    #[test]
    fn nothing_new_means_no_second_copy_and_a_save_clears_the_wait() {
        let mut p = SnapshotPace::default();
        p.due(0.0, 1, true);
        p.taken(3_000.0, 5.0);
        assert!(!p.due(60_000.0, 1, true), "no edit since the copy");
        assert!(!p.due(61_000.0, 2, true));
        assert!(p.waiting());
        assert!(!p.due(62_000.0, 2, false), "saved");
        assert!(!p.waiting());
        assert!(!p.due(90_000.0, 2, false));
    }

    #[test]
    fn a_document_already_dirty_when_first_seen_gets_a_copy() {
        let mut p = SnapshotPace::default();
        assert!(!p.due(0.0, 7, true));
        assert!(p.due(3_000.0, 7, true));
    }
}

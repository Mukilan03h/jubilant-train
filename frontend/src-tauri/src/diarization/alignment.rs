//! Alignment of transcript segments to speaker turns (FR-6). Pure functions.
//!
//! FR-6.1: a segment gets the speaker whose turns overlap it most.
//! FR-6.2: Shruti, Whisper (as used here) and Parakeet segments carry no word timestamps, so a
//! segment shared by two speakers keeps the majority speaker; it is flagged `shared` so the UI
//! can show that the boundary is approximate.
//! FR-6.3 (paragraphs for display and export) is done where the text is rendered.

use super::SpeakerTurn;

/// A segment with no overlapping turn takes the nearest turn's speaker if it is this close (s).
pub const NEAREST_TURN_TOLERANCE_S: f64 = 1.0;
/// FR-6.2: "overlaps two speakers by more than 30% each".
pub const SHARED_FRACTION: f64 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alignment {
    pub speaker: Option<usize>,
    /// Two speakers each cover more than 30 % of the segment.
    pub shared: bool,
}

/// Labels each `(start, end)` segment (seconds) with a speaker from `turns`.
pub fn align(segments: &[(f64, f64)], turns: &[SpeakerTurn]) -> Vec<Alignment> {
    let speakers = turns.iter().map(|t| t.speaker + 1).max().unwrap_or(0);
    let mut overlap = vec![0f64; speakers];
    segments
        .iter()
        .map(|&(start, end)| {
            let (start, end) = (start.min(end), start.max(end));
            overlap.iter_mut().for_each(|o| *o = 0.0);
            for t in turns {
                let o = end.min(t.end) - start.max(t.start);
                if o > 0.0 {
                    overlap[t.speaker] += o;
                }
            }
            // Largest overlap; ties go to the lower speaker index (deterministic).
            let best = overlap
                .iter()
                .enumerate()
                .filter(|(_, o)| **o > 0.0)
                .fold(None::<(usize, f64)>, |acc, (s, o)| match acc {
                    Some((_, bo)) if bo >= *o => acc,
                    _ => Some((s, *o)),
                });
            match best {
                Some((speaker, _)) => {
                    let duration = (end - start).max(1e-9);
                    let big = overlap.iter().filter(|o| **o / duration > SHARED_FRACTION).count();
                    Alignment { speaker: Some(speaker), shared: big >= 2 }
                }
                None => Alignment { speaker: nearest(start, end, turns), shared: false },
            }
        })
        .collect()
}

fn nearest(start: f64, end: f64, turns: &[SpeakerTurn]) -> Option<usize> {
    turns
        .iter()
        .map(|t| {
            let gap = if t.end <= start { start - t.end } else { t.start - end };
            (gap, t.speaker)
        })
        .filter(|(gap, _)| *gap <= NEAREST_TURN_TOLERANCE_S)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, s)| s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(start: f64, end: f64, speaker: usize) -> SpeakerTurn {
        SpeakerTurn { start, end, speaker }
    }

    fn speakers(a: &[Alignment]) -> Vec<Option<usize>> {
        a.iter().map(|x| x.speaker).collect()
    }

    #[test]
    fn segment_inside_one_turn() {
        let turns = [turn(0.0, 5.0, 0), turn(5.0, 10.0, 1)];
        assert_eq!(speakers(&align(&[(1.0, 4.0), (6.0, 9.0)], &turns)), vec![Some(0), Some(1)]);
    }

    #[test]
    fn majority_overlap_wins_and_shared_is_flagged() {
        let turns = [turn(0.0, 5.0, 0), turn(5.0, 10.0, 1)];
        let a = align(&[(3.0, 9.0)], &turns); // 2 s speaker 0, 4 s speaker 1
        assert_eq!(a[0], Alignment { speaker: Some(1), shared: true });
        let a = align(&[(4.5, 9.0)], &turns); // 0.5 s vs 4 s: not shared
        assert_eq!(a[0], Alignment { speaker: Some(1), shared: false });
    }

    #[test]
    fn several_turns_of_one_speaker_add_up() {
        // Speaker 0 in two short turns (3 s total) beats speaker 1's single 2 s turn.
        let turns = [turn(0.0, 1.5, 0), turn(1.5, 3.5, 1), turn(3.5, 5.0, 0)];
        assert_eq!(align(&[(0.0, 5.0)], &turns)[0].speaker, Some(0));
    }

    #[test]
    fn overlapping_speech_counts_for_both() {
        let turns = [turn(0.0, 6.0, 0), turn(2.0, 4.0, 1)];
        assert_eq!(align(&[(2.0, 4.0)], &turns)[0].speaker, Some(0)); // tie → lower index
        assert_eq!(align(&[(1.0, 6.0)], &turns)[0].speaker, Some(0));
    }

    #[test]
    fn gap_falls_back_to_nearest_turn_within_tolerance() {
        let turns = [turn(0.0, 2.0, 0), turn(10.0, 12.0, 1)];
        assert_eq!(speakers(&align(&[(2.5, 3.0), (9.2, 9.8), (5.0, 6.0)], &turns)), vec![Some(0), Some(1), None]);
    }

    #[test]
    fn no_turns_means_no_speaker() {
        assert_eq!(speakers(&align(&[(0.0, 1.0)], &[])), vec![None]);
    }

    #[test]
    fn reversed_or_empty_segments_do_not_panic() {
        let turns = [turn(0.0, 5.0, 0)];
        assert_eq!(speakers(&align(&[(3.0, 1.0), (2.0, 2.0)], &turns)), vec![Some(0), Some(0)]);
    }
}

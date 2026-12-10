//! Echo guard (FR-4.3): when the far side plays through speakers, the microphone hears it too and the
//! same words are transcribed twice, once on each channel. A microphone segment that overlaps a system
//! segment in time and says nearly the same thing is that bleed, and the microphone copy is dropped.
//!
//! Pure functions; used live by the transcription worker and again when a meeting is saved.

/// Seconds of slack when testing time overlap (capture paths and VAD padding differ per channel).
pub const OVERLAP_TOLERANCE_S: f64 = 1.0;
/// Character similarity (1 - edit distance / longer length) at or above which texts are the same.
pub const SIMILARITY_THRESHOLD: f64 = 0.75;
/// Share of the microphone's words found in the system text at or above which the mic is a partial copy.
pub const CONTAINMENT_THRESHOLD: f64 = 0.8;
/// Texts are compared on at most this many characters, which bounds the edit-distance cost.
const MAX_CHARS: usize = 600;

/// One transcribed segment on the recording timeline.
#[derive(Debug, Clone, Copy)]
pub struct Span<'a> {
    pub start: f64,
    pub end: f64,
    pub text: &'a str,
}

/// True when `mic` is speaker bleed of `system`.
pub fn is_echo(mic: &Span, system: &Span) -> bool {
    if !overlaps(mic, system) {
        return false;
    }
    let a = normalise(mic.text);
    let b = normalise(system.text);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let mic_words: Vec<&str> = a.split(' ').collect();
    // A short acknowledgement ("yes", "ok") said by both sides at once is common; only an exact
    // match counts as an echo there.
    if mic_words.len() < 3 && a.chars().count() < 12 {
        return a == b;
    }
    similarity(&a, &b) >= SIMILARITY_THRESHOLD || containment(&mic_words, &b) >= CONTAINMENT_THRESHOLD
}

/// Indices of microphone segments that echo any system segment. `segments` yields
/// `(is_mic, span)`; segments that are neither mic nor system pass `None`.
pub fn echo_indices<'a, I>(segments: I) -> Vec<usize>
where
    I: IntoIterator<Item = Option<(bool, Span<'a>)>>,
{
    let items: Vec<Option<(bool, Span<'a>)>> = segments.into_iter().collect();
    let mut systems: Vec<Span> = items.iter().flatten().filter(|(mic, _)| !mic).map(|(_, s)| *s).collect();
    systems.sort_by(|x, y| x.start.total_cmp(&y.start));
    items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let (true, mic) = item.as_ref()? else { return None };
            // Only system segments starting before the mic ends (plus slack) can overlap it.
            let upto = systems.partition_point(|s| s.start <= mic.end + OVERLAP_TOLERANCE_S);
            systems[..upto].iter().any(|s| is_echo(mic, s)).then_some(i)
        })
        .collect()
}

/// Removes microphone echoes from `items`; returns how many were removed.
pub fn filter_echoes<T>(items: &mut Vec<T>, view: impl Fn(&T) -> Option<(bool, Span<'_>)>) -> usize {
    let drop = echo_indices(items.iter().map(&view));
    if drop.is_empty() {
        return 0;
    }
    let mut index = 0;
    let mut next = drop.iter().peekable();
    items.retain(|_| {
        let keep = next.peek() != Some(&&index);
        if !keep {
            next.next();
        }
        index += 1;
        keep
    });
    drop.len()
}

/// Live guard for the transcription worker: remembers recent system segments and rejects
/// microphone segments that echo one. The pipeline releases a mic segment only after any
/// overlapping system segment, so checking mic against past system segments is enough.
#[derive(Debug, Default)]
pub struct LiveEchoGuard {
    recent_system: std::collections::VecDeque<(f64, f64, String)>,
}

impl LiveEchoGuard {
    /// System segments older than this (relative to the newest) are forgotten.
    const KEEP_S: f64 = 60.0;

    pub fn record_system(&mut self, start: f64, end: f64, text: &str) {
        self.recent_system.push_back((start, end, text.to_owned()));
        let horizon = end - Self::KEEP_S;
        while self.recent_system.front().is_some_and(|(_, e, _)| *e < horizon) {
            self.recent_system.pop_front();
        }
    }

    /// True when the microphone segment is bleed of a recent system segment.
    pub fn is_mic_echo(&self, start: f64, end: f64, text: &str) -> bool {
        let mic = Span { start, end, text };
        self.recent_system.iter().any(|(s, e, t)| is_echo(&mic, &Span { start: *s, end: *e, text: t }))
    }
}

fn overlaps(a: &Span, b: &Span) -> bool {
    a.start <= b.end + OVERLAP_TOLERANCE_S && b.start <= a.end + OVERLAP_TOLERANCE_S
}

/// Lower-case, punctuation to spaces, single spaces. Combining marks (Tamil vowel signs) are kept.
fn normalise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = true;
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_whitespace() || (c.is_ascii_punctuation() || is_unicode_punctuation(c)) {
            if !space {
                out.push(' ');
                space = true;
            }
        } else {
            out.push(c);
            space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_unicode_punctuation(c: char) -> bool {
    matches!(c, '\u{2010}'..='\u{2027}' | '\u{3000}'..='\u{303F}' | '।' | '॥' | '…' | '«' | '»' | '¿' | '¡')
}

/// 1 - Levenshtein distance / longer length, on characters.
fn similarity(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().take(MAX_CHARS).collect();
    let b: Vec<char> = b.chars().take(MAX_CHARS).collect();
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 1.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    1.0 - prev[b.len()] as f64 / longest as f64
}

/// Share of `mic_words` present in `system` (each system word used at most once).
fn containment(mic_words: &[&str], system: &str) -> f64 {
    let mut pool: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for w in system.split(' ') {
        *pool.entry(w).or_default() += 1;
    }
    let found = mic_words
        .iter()
        .filter(|w| match pool.get_mut(**w) {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        })
        .count();
    found as f64 / mic_words.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: f64, end: f64, text: &str) -> Span<'_> {
        Span { start, end, text }
    }

    #[test]
    fn identical_overlapping_text_is_echo() {
        let sys = span(10.0, 14.0, "Let's move the release to Friday.");
        let mic = span(10.1, 14.2, "let's move the release to friday");
        assert!(is_echo(&mic, &sys));
    }

    #[test]
    fn near_identical_with_asr_noise_is_echo() {
        let sys = span(10.0, 14.0, "we need the numbers from finance before the review");
        let mic = span(10.3, 13.8, "we need the number from finance before review");
        assert!(is_echo(&mic, &sys));
    }

    #[test]
    fn mic_hearing_part_of_system_is_echo() {
        let sys = span(0.0, 12.0, "the deployment failed twice last night so we rolled back to the previous build");
        let mic = span(3.0, 6.0, "failed twice last night so we rolled");
        assert!(is_echo(&mic, &sys));
    }

    #[test]
    fn tamil_text_is_compared_with_vowel_signs() {
        let sys = span(5.0, 9.0, "நாளைக்கு மீட்டிங் பத்து மணிக்கு");
        let mic = span(5.2, 9.1, "நாளைக்கு மீட்டிங் பத்து மணிக்கு.");
        assert!(is_echo(&mic, &sys));
        let other = span(5.2, 9.1, "இல்லை நான் வர முடியாது இன்னைக்கு");
        assert!(!is_echo(&other, &sys));
    }

    #[test]
    fn different_text_is_not_echo() {
        let sys = span(10.0, 14.0, "can you share your screen please");
        let mic = span(10.5, 13.0, "sure give me one second");
        assert!(!is_echo(&mic, &sys));
    }

    #[test]
    fn same_text_far_apart_is_not_echo() {
        let sys = span(10.0, 14.0, "let's move the release to friday");
        let mic = span(40.0, 44.0, "let's move the release to friday");
        assert!(!is_echo(&mic, &sys));
    }

    #[test]
    fn short_acknowledgements_need_exact_match() {
        let sys = span(1.0, 1.5, "Okay.");
        assert!(is_echo(&span(1.0, 1.4, "okay"), &sys));
        assert!(!is_echo(&span(1.0, 1.4, "okay sure"), &sys));
        assert!(!is_echo(&span(1.0, 1.4, "yes"), &sys));
    }

    #[test]
    fn empty_text_is_not_echo() {
        assert!(!is_echo(&span(0.0, 1.0, " ... "), &span(0.0, 1.0, "...")));
    }

    #[test]
    fn filter_drops_only_mic_echoes_and_keeps_order() {
        // (is_mic, start, end, text)
        let mut items = vec![
            (false, 0.0, 4.0, "good morning everyone thanks for joining"),
            (true, 0.2, 4.1, "good morning everyone thanks for joining"),
            (true, 5.0, 7.0, "morning, happy to be here"),
            (false, 8.0, 10.0, "let's start with the roadmap"),
            (true, 8.1, 10.2, "lets start with the road map"),
        ];
        let removed = filter_echoes(&mut items, |(mic, s, e, t)| Some((*mic, span(*s, *e, t))));
        assert_eq!(removed, 2);
        let texts: Vec<_> = items.iter().map(|i| i.3).collect();
        assert_eq!(
            texts,
            vec!["good morning everyone thanks for joining", "morning, happy to be here", "let's start with the roadmap"]
        );
    }

    #[test]
    fn live_guard_drops_mic_copy_and_forgets_old_system_segments() {
        let mut guard = LiveEchoGuard::default();
        guard.record_system(10.0, 14.0, "please send the minutes to everyone");
        assert!(guard.is_mic_echo(10.2, 14.1, "please send the minutes to everyone"));
        assert!(!guard.is_mic_echo(15.0, 16.0, "will do"));
        guard.record_system(100.0, 101.0, "next item");
        assert!(!guard.is_mic_echo(10.2, 14.1, "please send the minutes to everyone"));
    }

    #[test]
    fn filter_ignores_segments_without_channel() {
        let mut items = vec![(None, "same words here again"), (Some(true), "same words here again")];
        let removed = filter_echoes(&mut items, |(mic, t)| mic.map(|m| (m, span(0.0, 1.0, t))));
        assert_eq!(removed, 0);
        assert_eq!(items.len(), 2);
    }
}

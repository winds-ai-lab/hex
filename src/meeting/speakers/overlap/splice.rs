//! Puts the words the overlap model heard for each person into the transcript.
//!
//! Around each overlap, a speaker's mixed-track words give way to what the
//! model heard for them. Words it heard that also sit on the mixed track keep
//! the mixed track's casing and punctuation; the rest are kept only when the
//! model was sure of them. Outside the overlaps nothing changes.

use super::super::SpeakerId;

/// How sure the model must be of a word the mixed track did not also hear.
pub(super) const MIN_CONFIDENCE: f32 = 0.6;
/// How far past an overlap a speaker's mixed-track words give way.
pub(super) const PAD_MS: u64 = 1_000;
/// How far past an overlap mixed-track words can anchor the model's words.
const REACH_MS: u64 = 4_000;
/// Words further apart in time than this never match.
const COLLAR_MS: u64 = 1_500;

/// A timed word of the transcript as it stands, with its speaker.
#[derive(Clone, Debug)]
pub(super) struct Base {
    pub speaker: SpeakerId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// A word the model heard for one speaker of the overlap at `core`.
#[derive(Clone, Debug)]
pub(super) struct Heard {
    pub speaker: SpeakerId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub confidence: f32,
}

/// The words heard around one overlap, `core` being when two or more talk.
pub(super) struct Overlap {
    pub core: (u64, u64),
    pub heard: Vec<Heard>,
}

/// A word to put in the transcript: the mixed track's spelling when it heard
/// it too (`heard_only` false), else the model's.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Added {
    pub speaker: SpeakerId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub heard_only: bool,
}

/// Which of `base` (sorted by time) give way, and the words that take their
/// place.
pub(super) fn splice(base: &[Base], overlaps: &[Overlap]) -> (Vec<bool>, Vec<Added>) {
    let mut dropped = vec![false; base.len()];
    let mut added = Vec::new();
    for overlap in overlaps {
        let lo = overlap.core.0.saturating_sub(PAD_MS);
        let hi = overlap.core.1 + PAD_MS;
        let mut speakers: Vec<&SpeakerId> = overlap.heard.iter().map(|w| &w.speaker).collect();
        speakers.extend(
            base.iter()
                .filter(|w| (lo..=hi).contains(&mid(w.start_ms, w.end_ms)))
                .map(|w| &w.speaker),
        );
        dedup(&mut speakers);
        for speaker in speakers {
            let mut heard: Vec<&Heard> = overlap
                .heard
                .iter()
                .filter(|w| &w.speaker == speaker)
                .collect();
            heard.sort_by_key(|w| w.start_ms);
            replace(base, &heard, speaker, (lo, hi), &mut dropped, &mut added);
        }
    }
    (dropped, added)
}

fn replace(
    base: &[Base],
    heard: &[&Heard],
    speaker: &SpeakerId,
    (lo, hi): (u64, u64),
    dropped: &mut [bool],
    added: &mut Vec<Added>,
) {
    let near: Vec<usize> = (0..base.len())
        .filter(|&i| {
            let m = mid(base[i].start_ms, base[i].end_ms);
            &base[i].speaker == speaker && m + REACH_MS >= lo && m <= hi + REACH_MS
        })
        .collect();
    let tb: Vec<(String, u64, usize)> = near
        .iter()
        .flat_map(|&i| {
            let m = mid(base[i].start_ms, base[i].end_ms);
            tokens(&base[i].text).into_iter().map(move |t| (t, m, i))
        })
        .collect();
    let tq: Vec<(String, u64, usize)> = heard
        .iter()
        .enumerate()
        .flat_map(|(j, w)| {
            let m = mid(w.start_ms, w.end_ms);
            tokens(&w.text).into_iter().map(move |t| (t, m, j))
        })
        .collect();
    let matched: Vec<(usize, usize)> = align(&tb, &tq)
        .into_iter()
        .filter_map(|(i, j, ok)| ok.then_some((tb[i?].2, tq[j?].2)))
        .collect();
    let base_mid = |i: usize| mid(base[i].start_ms, base[i].end_ms);
    let heard_mid = |w: &Heard| mid(w.start_ms, w.end_ms);
    let before = matched.iter().rfind(|(i, _)| base_mid(*i) <= lo).copied();
    let after = matched.iter().find(|(i, _)| base_mid(*i) >= hi).copied();
    let from = before.map_or_else(
        || {
            heard
                .iter()
                .position(|w| heard_mid(w) >= lo)
                .unwrap_or(heard.len())
        },
        |(_, j)| j + 1,
    );
    let to = after.map_or_else(
        || {
            heard
                .iter()
                .position(|w| heard_mid(w) > hi)
                .unwrap_or(heard.len())
        },
        |(_, j)| j,
    );
    for &i in &near {
        let past_start = before.map_or(base_mid(i) >= lo, |(b, _)| i > b);
        let before_end = after.map_or(base_mid(i) <= hi, |(a, _)| i < a);
        if past_start && before_end {
            dropped[i] = true;
        }
    }
    for (j, w) in heard.iter().enumerate().take(to).skip(from) {
        let spelled = matched
            .iter()
            .find(|(_, q)| *q == j)
            .map(|(i, _)| &base[*i]);
        if spelled.is_none() && (w.confidence.is_nan() || w.confidence < MIN_CONFIDENCE) {
            continue;
        }
        added.push(Added {
            speaker: speaker.clone(),
            start_ms: w.start_ms,
            end_ms: w.end_ms,
            text: spelled.map_or_else(|| w.text.clone(), |b| b.text.clone()),
            heard_only: spelled.is_none(),
        });
    }
}

fn mid(start_ms: u64, end_ms: u64) -> u64 {
    start_ms + end_ms.saturating_sub(start_ms) / 2
}

fn dedup<T: PartialEq>(items: &mut Vec<T>) {
    let mut kept: Vec<T> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        if !kept.contains(&item) {
            kept.push(item);
        }
    }
    *items = kept;
}

/// A word as comparable tokens, or the word itself when nothing is left.
fn tokens(word: &str) -> Vec<String> {
    let tokens = normalize(word);
    if tokens.is_empty() {
        vec![word.to_lowercase()]
    } else {
        tokens
    }
}

const FILLERS: &[&str] = &[
    "uh", "um", "hmm", "mm", "mhm", "mmhmm", "mmhm", "ah", "er", "erm", "hm", "uhhuh", "uhuh",
    "huh", "eh",
];

const SPELLINGS: &[(&str, &str)] = &[
    ("gonna", "going to"),
    ("wanna", "want to"),
    ("gotta", "got to"),
    ("cuz", "because"),
    ("'cause", "because"),
    ("okay", "ok"),
    ("alright", "all right"),
    ("yep", "yeah"),
    ("yup", "yeah"),
    ("lemme", "let me"),
    ("kinda", "kind of"),
    ("let's", "let us"),
    ("can't", "can not"),
    ("cannot", "can not"),
    ("won't", "will not"),
    ("it's", "it is"),
    ("that's", "that is"),
    ("what's", "what is"),
    ("there's", "there is"),
    ("he's", "he is"),
    ("she's", "she is"),
    ("i'm", "i am"),
    ("percent", "%"),
];

/// Text as lowercase words that compare across spellings: fillers dropped,
/// contractions and numbers written out.
fn normalize(text: &str) -> Vec<String> {
    let mut spaced = String::with_capacity(text.len() + 8);
    let lower = text.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            let mut digits = String::new();
            while i < chars.len() {
                if chars[i].is_ascii_digit() {
                    digits.push(chars[i]);
                } else if chars[i] != ',' || !thousands_after(&chars, i) {
                    break;
                }
                i += 1;
            }
            spaced.push(' ');
            match digits.parse::<u64>() {
                Ok(n) if digits.len() < 7 => spaced.push_str(&number_words(n)),
                _ => spaced.push_str(&digits),
            }
            spaced.push(' ');
            continue;
        }
        match c {
            '\u{2019}' | '\'' => spaced.push('\''),
            '-' => spaced.push(' '),
            '%' => spaced.push_str(" percent "),
            '&' => spaced.push_str(" and "),
            c if c.is_ascii_lowercase() || c.is_whitespace() => spaced.push(c),
            _ => spaced.push(' '),
        }
        i += 1;
    }
    let mut out = Vec::new();
    for word in spaced.split_whitespace() {
        let word = word.trim_matches('\'');
        if word.is_empty() || FILLERS.contains(&word) {
            continue;
        }
        let word = SPELLINGS
            .iter()
            .find(|(from, _)| *from == word)
            .map_or(word, |(_, to)| to);
        let word = expand_contraction(word);
        out.extend(
            word.split_whitespace()
                .map(|w| w.trim_matches('\'').to_owned())
                .filter(|w| !w.is_empty()),
        );
    }
    out
}

/// Whether the comma at `i` separates thousands: three digits follow it.
fn thousands_after(chars: &[char], i: usize) -> bool {
    chars.len() >= i + 4 && chars[i + 1..i + 4].iter().all(char::is_ascii_digit)
}

fn expand_contraction(word: &str) -> String {
    for (ending, full) in [
        ("n't", "not"),
        ("'re", "are"),
        ("'ve", "have"),
        ("'ll", "will"),
        ("'d", "would"),
    ] {
        if let Some(stem) = word.strip_suffix(ending)
            && !stem.is_empty()
        {
            return format!("{stem} {full}");
        }
    }
    word.to_owned()
}

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

fn number_words(n: u64) -> String {
    let rest = |r: u64| {
        if r == 0 {
            String::new()
        } else {
            format!(" {}", number_words(r))
        }
    };
    match n {
        0..20 => ONES[n as usize].to_owned(),
        20..100 => format!("{}{}", TENS[(n / 10) as usize], rest(n % 10)),
        100..1_000 => format!("{} hundred{}", ONES[(n / 100) as usize], rest(n % 100)),
        1_100..2_100 if !n.is_multiple_of(100) => {
            format!("{} {}", number_words(n / 100), number_words(n % 100))
        }
        1_000..1_000_000 => format!("{} thousand{}", number_words(n / 1_000), rest(n % 1_000)),
        _ => n.to_string(),
    }
}

/// Edit-distance alignment of two timed token lists: `(i, j, same word)`,
/// with tokens further apart than [`COLLAR_MS`] never paired.
fn align(
    r: &[(String, u64, usize)],
    h: &[(String, u64, usize)],
) -> Vec<(Option<usize>, Option<usize>, bool)> {
    let (rows, cols) = (r.len(), h.len());
    let width = cols + 1;
    let mut cost = vec![0u32; (rows + 1) * width];
    let mut step = vec![0u8; (rows + 1) * width];
    for i in 1..=rows {
        cost[i * width] = 3 * i as u32;
        step[i * width] = 1;
    }
    for j in 1..=cols {
        cost[j] = 3 * j as u32;
        step[j] = 2;
    }
    for i in 1..=rows {
        for j in 1..=cols {
            let near = r[i - 1].1.abs_diff(h[j - 1].1) <= COLLAR_MS;
            let pair = if !near {
                99
            } else if r[i - 1].0 == h[j - 1].0 {
                0
            } else {
                4
            };
            let diagonal = cost[(i - 1) * width + j - 1] + pair;
            let up = cost[(i - 1) * width + j] + 3;
            let left = cost[i * width + j - 1] + 3;
            let best = diagonal.min(up).min(left);
            cost[i * width + j] = best;
            step[i * width + j] = if diagonal == best {
                0
            } else if up == best {
                1
            } else {
                2
            };
        }
    }
    let (mut i, mut j) = (rows, cols);
    let mut out = Vec::with_capacity(rows.max(cols));
    while i > 0 || j > 0 {
        match step[i * width + j] {
            0 => {
                out.push((Some(i - 1), Some(j - 1), r[i - 1].0 == h[j - 1].0));
                i -= 1;
                j -= 1;
            }
            1 => {
                out.push((Some(i - 1), None, false));
                i -= 1;
            }
            _ => {
                out.push((None, Some(j - 1), false));
                j -= 1;
            }
        }
    }
    out.reverse();
    join_split_words(out, r, h)
}

/// "screen shots" against "screenshots": a run of mismatches that spells the
/// same once joined counts as the same words.
fn join_split_words(
    pairs: Vec<(Option<usize>, Option<usize>, bool)>,
    r: &[(String, u64, usize)],
    h: &[(String, u64, usize)],
) -> Vec<(Option<usize>, Option<usize>, bool)> {
    let mut out = Vec::with_capacity(pairs.len());
    let mut n = 0;
    while n < pairs.len() {
        if pairs[n].2 {
            out.push(pairs[n]);
            n += 1;
            continue;
        }
        let mut m = n;
        while m < pairs.len() && !pairs[m].2 {
            m += 1;
        }
        let mut a = n;
        while a < m {
            let hit = (a + 2..=m.min(a + 8)).rev().find_map(|b| {
                let ri: Vec<usize> = pairs[a..b].iter().filter_map(|p| p.0).collect();
                let hj: Vec<usize> = pairs[a..b].iter().filter_map(|p| p.1).collect();
                let joined = |idx: &[usize], side: &[(String, u64, usize)]| {
                    idx.iter().map(|&x| side[x].0.as_str()).collect::<String>()
                };
                (!ri.is_empty() && !hj.is_empty() && joined(&ri, r) == joined(&hj, h))
                    .then_some((b, ri, hj))
            });
            if let Some((b, ri, hj)) = hit {
                for x in 0..ri.len().max(hj.len()) {
                    out.push((ri.get(x).copied(), hj.get(x).copied(), true));
                }
                a = b;
            } else {
                out.push(pairs[a]);
                a += 1;
            }
        }
        n = m;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting::speakers::{NameSource, SpeakerName, Speakers};

    fn people() -> (SpeakerId, SpeakerId) {
        let mut s = Speakers::default();
        let a = s.add(
            SpeakerName::parse("Speaker 1").unwrap(),
            NameSource::Diarizer,
        );
        let b = s.add(
            SpeakerName::parse("Speaker 2").unwrap(),
            NameSource::Diarizer,
        );
        (a, b)
    }

    fn base(speaker: &SpeakerId, start_ms: u64, text: &str) -> Base {
        Base {
            speaker: speaker.clone(),
            start_ms,
            end_ms: start_ms + 300,
            text: text.into(),
        }
    }

    fn heard(speaker: &SpeakerId, start_ms: u64, text: &str, confidence: f32) -> Heard {
        Heard {
            speaker: speaker.clone(),
            start_ms,
            end_ms: start_ms + 300,
            text: text.into(),
            confidence,
        }
    }

    #[test]
    fn normalizes_numbers_contractions_and_fillers() {
        assert_eq!(
            normalize("Um, it's 25%!"),
            ["it", "is", "twenty", "five", "%"]
        );
        assert_eq!(normalize("1,500"), ["one", "thousand", "five", "hundred"]);
        assert_eq!(normalize("1984"), ["nineteen", "eighty", "four"]);
        assert_eq!(normalize("We'll"), ["we", "will"]);
        assert_eq!(normalize("Okay."), ["ok"]);
    }

    #[test]
    fn the_person_talking_over_gets_their_words_and_the_other_keeps_their_spelling() {
        let (a, b) = people();
        let base = vec![
            base(&a, 9_000, "We"),
            base(&a, 9_400, "should"),
            base(&a, 9_800, "update"),
            base(&a, 10_200, "the"),
            base(&a, 10_600, "schedule."),
            base(&a, 13_000, "Thanks."),
        ];
        let overlap = Overlap {
            core: (10_000, 11_000),
            heard: vec![
                heard(&a, 9_000, "we", 0.9),
                heard(&a, 9_400, "should", 0.9),
                heard(&a, 9_800, "update", 0.9),
                heard(&a, 10_200, "the", 0.9),
                heard(&a, 10_600, "schedule", 0.9),
                heard(&b, 10_300, "sounds", 0.9),
                heard(&b, 10_700, "good", 0.8),
                heard(&b, 11_000, "uh", 0.2),
            ],
        };
        let (dropped, added) = splice(&base, &[overlap]);
        // A's words inside the overlap come back with the mixed track's spelling.
        let kept_a: Vec<&str> = added
            .iter()
            .filter(|w| w.speaker == a)
            .map(|w| w.text.as_str())
            .collect();
        assert!(kept_a.contains(&"schedule."));
        assert!(
            added
                .iter()
                .filter(|w| w.speaker == a)
                .all(|w| !w.heard_only)
        );
        // B's words are new; the unsure filler is left out.
        let b_words: Vec<&str> = added
            .iter()
            .filter(|w| w.speaker == b)
            .map(|w| w.text.as_str())
            .collect();
        assert_eq!(b_words, ["sounds", "good"]);
        // Nothing outside the overlap changes.
        assert!(!dropped[5]);
        let dropped_count = dropped.iter().filter(|d| **d).count();
        let readded = added.iter().filter(|w| !w.heard_only).count();
        assert_eq!(dropped_count, readded);
    }

    /// A made-up call the research splice (`hybrid.py`) was run on: the mixed
    /// track gave B's "wait" to A, and the model heard it from B.
    #[test]
    fn matches_the_research_splice_word_for_word() {
        let (a, b) = people();
        let base = vec![
            base(&a, 40_000, "Let's"),
            base(&a, 40_400, "move"),
            base(&a, 40_800, "the"),
            base(&a, 41_200, "launch"),
            base(&a, 41_600, "to"),
            base(&a, 42_000, "Friday"),
            base(&a, 42_400, "wait"),
            base(&a, 42_800, "OK."),
            base(&b, 43_200, "What?"),
            base(&a, 47_000, "Then"),
            base(&a, 47_400, "lunch."),
        ];
        let said = vec![
            heard(&a, 40_000, "lets", 0.9),
            heard(&a, 40_400, "move", 0.9),
            heard(&a, 40_800, "the", 0.9),
            heard(&a, 41_200, "launch", 0.9),
            heard(&a, 41_600, "to", 0.9),
            heard(&a, 42_000, "friday", 0.9),
            heard(&a, 42_800, "okay", 0.9),
            heard(&b, 42_400, "wait", 0.9),
            heard(&b, 43_200, "what", 0.95),
            heard(&b, 43_600, "so", 0.3),
        ];
        let overlap = Overlap {
            core: (41_800, 43_000),
            heard: said,
        };
        let (dropped, added) = splice(&base, &[overlap]);
        let mut words: Vec<(&SpeakerId, &str, u64, bool)> = base
            .iter()
            .zip(&dropped)
            .filter(|(_, dropped)| !**dropped)
            .map(|(w, _)| (&w.speaker, w.text.as_str(), w.start_ms, false))
            .chain(
                added
                    .iter()
                    .map(|w| (&w.speaker, w.text.as_str(), w.start_ms, w.heard_only)),
            )
            .collect();
        words.sort_by_key(|w| w.2);
        let expected = [
            (&a, "Let's", 40_000, false),
            (&a, "move", 40_400, false),
            (&a, "the", 40_800, false),
            (&a, "launch", 41_200, false),
            (&a, "to", 41_600, false),
            (&a, "Friday", 42_000, false),
            (&b, "wait", 42_400, true),
            (&a, "OK.", 42_800, false),
            (&b, "What?", 43_200, false),
            (&a, "Then", 47_000, false),
            (&a, "lunch.", 47_400, false),
        ];
        assert_eq!(words, expected);
    }

    #[test]
    fn a_speaker_the_model_heard_nothing_from_loses_the_words_inside_the_overlap() {
        let (a, b) = people();
        let base = vec![
            base(&a, 20_000, "right"),
            base(&b, 20_200, "yes"),
            base(&b, 25_000, "later"),
        ];
        let overlap = Overlap {
            core: (20_000, 20_600),
            heard: vec![heard(&a, 20_000, "right", 0.95)],
        };
        let (dropped, added) = splice(&base, &[overlap]);
        assert!(dropped[1], "B's word inside the overlap gives way");
        assert!(!dropped[2], "B's word far from it stays");
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].text, "right");
    }
}

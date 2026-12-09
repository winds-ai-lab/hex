//! The user's own voice in the call's audio: joined from a second device,
//! dialled in by phone, or sent back by someone's speakers. The microphone
//! already has those words as You, so nobody else may say them a moment later.
//!
//! The voice alone can't settle it: the diarizer often files the returned
//! speech under somebody else. The words do. The call repeats what the
//! microphone heard, in order, and always the same moment later.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use super::diarize::{DiarSegment, Piece};
use crate::meeting::entry::WordTiming;
use crate::meeting::{MeetingSource, TranscriptEntry};

/// Words the call must repeat before any of it counts.
const MIN_REPEATED: usize = 12;
/// Share of all words found on both tracks that came the same moment later.
/// Two people who merely use the same words do so at every delay.
const MIN_STEADY: f32 = 0.4;
/// The call returns the user's words between this much later and
/// [`MAX_DELAY_MS`]. A remote voice that the microphone picks up from the
/// speakers arrives the other way around.
const MIN_DELAY_MS: i64 = 100;
const MAX_DELAY_MS: i64 = 5_000;
/// How far word timings on two recordings of one voice are apart.
const JITTER_MS: i64 = 250;
/// Words between two repeated ones that the call heard differently.
const MAX_MISHEARD: usize = 3;
/// Repeated words a stretch needs, unless it is all a line says.
const MIN_RUN: usize = 3;
/// A voice with this share of repeated words is the user's altogether.
const OWN_SHARE: f32 = 0.6;

/// Removes from `pieces` what the user said into the microphone and the call
/// returned. A voice that was theirs throughout leaves `segments` too, and
/// what only the call heard of it, where the microphone missed a word or echo
/// removal dropped it, stays as the user's. Returns how many words it removed.
pub(super) fn remove(pieces: &mut Vec<Piece>, segments: &mut Vec<DiarSegment>) -> usize {
    let mut spoken: Vec<Word> = pieces
        .iter()
        .filter(|piece| piece.entry.source == MeetingSource::Microphone)
        .flat_map(|piece| &piece.words)
        .filter_map(Word::new)
        .collect();
    spoken.sort_by_key(|word| word.start_ms);
    let Some(delay) = steady_delay(pieces, &spoken) else {
        return 0;
    };

    // Which words of each piece the call repeated, and each voice's share.
    let repeated: Vec<Vec<bool>> = pieces
        .iter()
        .map(|piece| match piece.cluster {
            Some(_) => repeated(&piece.words, &spoken, delay),
            None => vec![false; piece.words.len()],
        })
        .collect();
    let mut shares: HashMap<u32, (usize, usize)> = HashMap::new();
    for (piece, repeated) in pieces.iter().zip(&repeated) {
        if let Some(cluster) = piece.cluster {
            let (own, all) = shares.entry(cluster).or_default();
            *own += repeated.iter().filter(|word| **word).count();
            *all += repeated.len();
        }
    }
    let theirs: HashSet<u32> = shares
        .into_iter()
        .filter(|(_, (own, all))| *own >= MIN_RUN && *own as f32 >= OWN_SHARE * *all as f32)
        .map(|(cluster, _)| cluster)
        .collect();

    let removed = repeated.iter().flatten().filter(|word| **word).count();
    let mut kept = Vec::with_capacity(pieces.len());
    for (piece, repeated) in pieces.drain(..).zip(repeated) {
        let own_voice = piece
            .cluster
            .is_some_and(|cluster| theirs.contains(&cluster));
        if own_voice || repeated.contains(&true) {
            kept.extend(without(piece, &repeated, own_voice.then_some(delay)));
        } else {
            kept.push(piece);
        }
    }
    kept.sort_by_key(|piece| piece.entry.start_ms);
    *pieces = kept;
    segments.retain(|segment| !theirs.contains(&segment.speaker_idx));
    removed
}

/// How much later the call repeats the microphone's words, if it does.
fn steady_delay(pieces: &[Piece], spoken: &[Word]) -> Option<i64> {
    let mut delays: Vec<i64> = Vec::new();
    for piece in pieces.iter().filter(|piece| piece.cluster.is_some()) {
        let words: Vec<Word> = piece.words.iter().filter_map(Word::new).collect();
        delays.extend(
            matches(&words, spoken, -500..=MAX_DELAY_MS)
                .into_iter()
                .map(|(word, mic)| words[word].start_ms - spoken[mic].start_ms),
        );
    }
    delays.sort_unstable();
    // The fullest stretch of delays as wide as the jitter allows.
    let (from, to) = (0..delays.len())
        .map(|from| {
            let to = delays.partition_point(|delay| *delay <= delays[from] + 2 * JITTER_MS);
            (from, to)
        })
        .max_by_key(|(from, to)| to - from)?;
    let steady = to - from;
    let delay = delays[from + steady / 2];
    (steady >= MIN_REPEATED
        && steady as f32 >= MIN_STEADY * delays.len() as f32
        && delay >= MIN_DELAY_MS)
        .then_some(delay)
}

/// Marks the words that the microphone heard `delay` earlier, with the few
/// between them that the call heard differently.
fn repeated(words: &[WordTiming], spoken: &[Word], delay: i64) -> Vec<bool> {
    let mut marked = vec![false; words.len()];
    let (index, heard): (Vec<usize>, Vec<Word>) = words
        .iter()
        .enumerate()
        .filter_map(|(index, word)| Some((index, Word::new(word)?)))
        .unzip();
    let found = matches(&heard, spoken, delay - JITTER_MS..=delay + JITTER_MS);
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for (word, _) in found {
        match runs.last_mut() {
            Some(run) if word - run[run.len() - 1] <= MAX_MISHEARD + 1 => run.push(word),
            _ => runs.push(vec![word]),
        }
    }
    for run in runs {
        let (first, last) = (run[0], run[run.len() - 1]);
        if run.len() >= MIN_RUN.min(heard.len()) && 2 * run.len() > last - first {
            marked[index[first]..=index[last]].fill(true);
        }
    }
    // What is left of a line around them is the same words misheard, while the
    // user was still talking.
    let talking = |word: &WordTiming| {
        let at = word.start_ms as i64 - delay;
        let next = spoken.partition_point(|mic| mic.start_ms < at - 2 * JITTER_MS);
        spoken
            .get(next)
            .is_some_and(|mic| mic.start_ms <= at + 2 * JITTER_MS)
    };
    if marked.contains(&true) {
        let mut from = 0;
        for run in marked.clone().chunk_by(|a, b| a == b) {
            let range = from..from + run.len();
            from = range.end;
            if !run[0] && run.len() <= MAX_MISHEARD && words[range.clone()].iter().all(talking) {
                marked[range].fill(true);
            }
        }
    }
    marked
}

/// The stretches of `piece` that were not repeated. With `own`, the delay of a
/// voice that is the user's, they are the user's, when they said them.
fn without(piece: Piece, repeated: &[bool], own: Option<i64>) -> Vec<Piece> {
    let Piece {
        entry,
        words,
        cluster,
    } = piece;
    let mut words = words.into_iter();
    repeated
        .chunk_by(|a, b| a == b)
        .filter_map(|run| {
            let mut kept: Vec<WordTiming> = words.by_ref().take(run.len()).collect();
            if run[0] {
                return None;
            }
            for word in &mut kept {
                let delay = own.unwrap_or(0);
                word.start_ms = word.start_ms.saturating_add_signed(-delay);
                word.end_ms = word.end_ms.saturating_add_signed(-delay);
            }
            let start_ms = kept[0].start_ms;
            let end_ms = kept[kept.len() - 1].end_ms.max(start_ms + 1);
            let text: Vec<&str> = kept.iter().map(|word| word.text.trim()).collect();
            let source = match own {
                Some(_) => MeetingSource::Microphone,
                None => entry.source,
            };
            Some(Piece {
                entry: TranscriptEntry::new(source, start_ms, end_ms, text.join(" ")),
                words: kept,
                cluster: cluster.filter(|_| own.is_none()),
            })
        })
        .collect()
}

struct Word {
    start_ms: i64,
    text: String,
}

impl Word {
    fn new(word: &WordTiming) -> Option<Self> {
        let text: String = word
            .text
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        (!text.is_empty()).then_some(Self {
            start_ms: word.start_ms as i64,
            text,
        })
    }
}

/// The most of `words` the microphone heard in the same order with one of
/// these `delays`, as pairs of indices into both.
fn matches(words: &[Word], spoken: &[Word], delays: RangeInclusive<i64>) -> Vec<(usize, usize)> {
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return Vec::new();
    };
    let from = spoken.partition_point(|mic| first.start_ms - mic.start_ms > *delays.end());
    let to = spoken.partition_point(|mic| last.start_ms - mic.start_ms >= *delays.start());
    let spoken = &spoken[from..to.max(from)];
    let same = |word: &Word, mic: &Word| {
        word.text == mic.text && delays.contains(&(word.start_ms - mic.start_ms))
    };
    // Longest common subsequence: `best[i][j]` is for words from i and spoken
    // from j on.
    let width = spoken.len() + 1;
    let mut best = vec![0_u32; (words.len() + 1) * width];
    for i in (0..words.len()).rev() {
        for j in (0..spoken.len()).rev() {
            best[i * width + j] = if same(&words[i], &spoken[j]) {
                best[(i + 1) * width + j + 1] + 1
            } else {
                best[(i + 1) * width + j].max(best[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut pairs = Vec::new();
    while i < words.len() && j < spoken.len() {
        if same(&words[i], &spoken[j]) {
            pairs.push((i, from + j));
            i += 1;
            j += 1;
        } else if best[(i + 1) * width + j] >= best[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::super::diarize::voices;
    use super::*;

    const SPEECH: &str = "so the release moves to thursday because the signing step failed twice \
                          and I would rather test it once more before we ship";

    fn piece(source: MeetingSource, cluster: Option<u32>, start_ms: u64, text: &str) -> Piece {
        let words: Vec<WordTiming> = text
            .split_whitespace()
            .enumerate()
            .map(|(index, word)| WordTiming {
                start_ms: start_ms + index as u64 * 300,
                end_ms: start_ms + index as u64 * 300 + 250,
                text: word.to_owned(),
            })
            .collect();
        let end_ms = words.last().unwrap().end_ms;
        Piece {
            entry: TranscriptEntry::new(source, start_ms, end_ms, text),
            words,
            cluster,
        }
    }

    fn segments(pieces: &[Piece]) -> Vec<DiarSegment> {
        pieces
            .iter()
            .filter_map(|piece| {
                Some(DiarSegment {
                    start_ms: piece.entry.start_ms,
                    end_ms: piece.entry.end_ms,
                    speaker_idx: piece.cluster?,
                })
            })
            .collect()
    }

    fn removed(mut pieces: Vec<Piece>) -> (usize, Vec<(MeetingSource, String)>, Vec<u32>) {
        let mut segments = segments(&pieces);
        let count = remove(&mut pieces, &mut segments);
        let lines = pieces
            .into_iter()
            .map(|piece| (piece.entry.source, piece.entry.text))
            .collect();
        (count, lines, voices(&segments))
    }

    #[test]
    fn the_users_voice_coming_back_is_not_a_speaker() {
        let (count, lines, voices) = removed(vec![
            piece(MeetingSource::Microphone, None, 1_000, SPEECH),
            piece(MeetingSource::System, Some(0), 1_400, SPEECH),
            piece(MeetingSource::System, Some(1), 9_000, "Sounds good to me"),
            piece(
                MeetingSource::Microphone,
                None,
                12_000,
                "great then thursday it is",
            ),
            piece(
                MeetingSource::System,
                Some(2),
                12_400,
                "great then thursday it is",
            ),
        ]);
        assert!(count > 20);
        assert_eq!(voices, [1]);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].1, "Sounds good to me");
    }

    #[test]
    fn words_only_the_call_heard_stay_the_users() {
        let (count, lines, _) = removed(vec![
            piece(
                MeetingSource::System,
                Some(0),
                1_400,
                "hello can you hear me",
            ),
            piece(MeetingSource::Microphone, None, 10_000, SPEECH),
            piece(MeetingSource::System, Some(0), 10_400, SPEECH),
        ]);
        assert!(count > 12);
        assert_eq!(
            lines,
            [
                (
                    MeetingSource::Microphone,
                    "hello can you hear me".to_owned()
                ),
                (MeetingSource::Microphone, SPEECH.to_owned()),
            ]
        );
    }

    #[test]
    fn the_rest_of_a_voice_it_was_mixed_into_stays() {
        let invoice = "the customer asked about that invoice again this morning and I told them \
                       we would send it once the numbers are final";
        let (_, lines, voices) = removed(vec![
            piece(MeetingSource::Microphone, None, 1_000, SPEECH),
            piece(MeetingSource::System, Some(0), 1_400, SPEECH),
            piece(MeetingSource::System, Some(0), 20_000, invoice),
            piece(MeetingSource::System, Some(0), 40_000, invoice),
        ]);
        assert_eq!(voices, [0]);
        assert_eq!(
            lines,
            [
                (MeetingSource::Microphone, SPEECH.to_owned()),
                (MeetingSource::System, invoice.to_owned()),
                (MeetingSource::System, invoice.to_owned()),
            ]
        );
    }

    #[test]
    fn a_remote_voice_from_the_speakers_stays_a_speaker() {
        // The microphone hears it after the call does.
        let (count, lines, voices) = removed(vec![
            piece(MeetingSource::System, Some(0), 1_000, SPEECH),
            piece(MeetingSource::Microphone, None, 1_080, SPEECH),
        ]);
        assert_eq!((count, lines.len()), (0, 2));
        assert_eq!(voices, [0]);
    }

    #[test]
    fn two_people_saying_different_things_are_both_kept() {
        let (count, lines, _) = removed(vec![
            piece(MeetingSource::Microphone, None, 1_000, SPEECH),
            piece(
                MeetingSource::System,
                Some(0),
                1_500,
                "I think the customer wants the invoice before the end of the month and they \
                 asked for it again",
            ),
        ]);
        assert_eq!((count, lines.len()), (0, 2));
    }
}

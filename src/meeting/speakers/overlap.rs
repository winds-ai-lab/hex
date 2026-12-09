//! What each person said while others talked too.
//!
//! Pandemonium (BUT-FIT, CC-BY-4.0), a Parakeet TDT 0.6B v3 fine-tune, hears a
//! stretch of the call once per speaker. The diarizer tells it who speaks when,
//! and each pass writes only that speaker's words. Those words replace the
//! mixed track's words of the same people around each overlap ([`splice`]).
//! The model runs in [`crate::transcription::target_speaker`].

mod splice;

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use color_eyre::eyre::Result;

use self::splice::{Added, Base, Heard, Overlap};
use super::SpeakerId;
use super::diarize::DiarSegment;
use super::voiceprints::wav::WavSpanReader;
use crate::desktop::process_exit::quitting;
use crate::meeting::entry::{TranscriptEntryKey, TranscriptQuality, WordTiming};
use crate::meeting::{MeetingSource, TranscriptEntry};
use crate::transcription::target_speaker::TargetSpeakerModel;

/// Shorter stretches of two people talking are left as they are.
const MIN_OVERLAP_MS: u64 = 200;
/// Overlaps closer than this count as one.
const MERGE_GAP_MS: u64 = 800;
/// Overlaps closer than this share a stretch, while it stays under
/// [`MAX_CORE_MS`].
const SHARE_GAP_MS: u64 = 4_000;
const MAX_CORE_MS: u64 = 25_000;
/// Audio the model hears on each side of an overlap.
const CONTEXT_MS: u64 = 8_000;
/// Its words are taken this far past the overlap.
const TAKE_MS: u64 = 4_000;
/// One activity value per encoder frame.
const FRAME_MS: u64 = 80;
/// The most speakers the model was trained to hear at once.
const MAX_SPEAKERS: usize = 8;

/// A stretch the model hears: `[start_ms, end_ms)` around the overlaps in
/// `core`, with the voices it holds.
#[derive(Debug, PartialEq)]
struct Stretch {
    start_ms: u64,
    end_ms: u64,
    core: (u64, u64),
    voices: Vec<u32>,
}

/// The stretches around every overlap in `segments`, within `[0, end_ms)`.
fn stretches(segments: &[DiarSegment], end_ms: u64) -> Vec<Stretch> {
    let mut cores: Vec<(u64, u64)> = Vec::new();
    for (start, end) in overlaps(segments) {
        match cores.last_mut() {
            Some(last)
                if start.saturating_sub(last.1) < SHARE_GAP_MS && end - last.0 < MAX_CORE_MS =>
            {
                last.1 = end;
            }
            _ => cores.push((start, end)),
        }
    }
    cores
        .into_iter()
        .map(|core| {
            let start = core.0.saturating_sub(CONTEXT_MS) / FRAME_MS * FRAME_MS;
            let end = (core.1 + CONTEXT_MS).min(end_ms).max(start + FRAME_MS);
            Stretch {
                start_ms: start,
                end_ms: end,
                core,
                voices: voices_in(segments, start, end),
            }
        })
        .collect()
}

/// When two or more voices talk at once, merged across short gaps.
fn overlaps(segments: &[DiarSegment]) -> Vec<(u64, u64)> {
    let mut edges: Vec<(u64, i32)> = segments
        .iter()
        .filter(|s| s.end_ms > s.start_ms)
        .flat_map(|s| [(s.start_ms, 1), (s.end_ms, -1)])
        .collect();
    edges.sort_unstable();
    let mut spans: Vec<(u64, u64)> = Vec::new();
    let (mut active, mut opened) = (0, None);
    for (at, change) in edges {
        active += change;
        match (active >= 2, opened) {
            (true, None) => opened = Some(at),
            (false, Some(start)) => {
                opened = None;
                if at > start {
                    spans.push((start, at));
                }
            }
            _ => {}
        }
    }
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (start, end) in spans.into_iter().filter(|(s, e)| e - s >= MIN_OVERLAP_MS) {
        match merged.last_mut() {
            Some(last) if start.saturating_sub(last.1) < MERGE_GAP_MS => last.1 = end,
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// The voices heard in `[start_ms, end_ms)`, most speech first, at most
/// [`MAX_SPEAKERS`].
fn voices_in(segments: &[DiarSegment], start_ms: u64, end_ms: u64) -> Vec<u32> {
    let mut speech: HashMap<u32, u64> = HashMap::new();
    for segment in segments {
        let heard = segment.overlaps(start_ms, end_ms);
        if heard > 0 {
            *speech.entry(segment.speaker_idx).or_default() += heard;
        }
    }
    let mut voices: Vec<(u32, u64)> = speech.into_iter().collect();
    voices.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    voices.truncate(MAX_SPEAKERS);
    voices.into_iter().map(|(voice, _)| voice).collect()
}

/// Row-major `[voice][frame]`: how much of each 80 ms frame the voice talks.
/// A lone voice gets a silent second row, as the model expects.
fn activity(segments: &[DiarSegment], stretch: &Stretch, samples: usize) -> (Vec<f32>, usize) {
    let frames = samples.div_ceil((FRAME_MS * 16) as usize);
    let rows = stretch.voices.len().max(2);
    let mut out = vec![0.0_f32; rows * frames];
    for (row, voice) in stretch.voices.iter().enumerate() {
        for segment in segments.iter().filter(|s| s.speaker_idx == *voice) {
            for frame in 0..frames {
                let at = stretch.start_ms + frame as u64 * FRAME_MS;
                let heard = segment.overlaps(at, at + FRAME_MS);
                out[row * frames + frame] += heard as f32 / FRAME_MS as f32;
            }
        }
    }
    for value in &mut out {
        *value = value.min(1.0);
    }
    (out, rows)
}

/// Hears every overlap of `system_wav` with the overlap model at `model`,
/// loaded only when there are overlaps, and splices each person's words into
/// `entries`. Returns how many stretches changed the transcript.
pub(super) fn recover(
    model: &Path,
    system_wav: &Path,
    segments: &[DiarSegment],
    cluster_to_id: &HashMap<u32, SpeakerId>,
    entries: &mut Vec<TranscriptEntry>,
    entry_words: &mut Vec<Vec<WordTiming>>,
) -> Result<usize> {
    // Without word timings the mixed track's words can't give way.
    if entry_words.len() != entries.len() || entry_words.iter().all(Vec::is_empty) {
        return Ok(0);
    }
    let Some(mut reader) = WavSpanReader::open(system_wav) else {
        return Ok(0);
    };
    let stretches = stretches(segments, reader.end_ms());
    if stretches.is_empty() {
        return Ok(0);
    }
    let model = TargetSpeakerModel::load(model)?;
    let heard = super::finalize::until_quitting(model.cancel_token(), || {
        hear_all(&model, &mut reader, segments, cluster_to_id, &stretches)
    })?;
    Ok(apply(entries, entry_words, &heard))
}

fn hear_all(
    model: &TargetSpeakerModel,
    reader: &mut WavSpanReader,
    segments: &[DiarSegment],
    cluster_to_id: &HashMap<u32, SpeakerId>,
    stretches: &[Stretch],
) -> Result<Vec<Overlap>> {
    let mut heard = Vec::with_capacity(stretches.len());
    for stretch in stretches {
        if !stretch.voices.iter().any(|v| cluster_to_id.contains_key(v)) {
            continue;
        }
        let Some(pcm) = reader.read_exact_ms(stretch.start_ms, stretch.end_ms) else {
            continue;
        };
        let (activity, rows) = activity(segments, stretch, pcm.len());
        let rows_heard = match model.hear(pcm, activity, rows) {
            Ok(rows) => rows,
            Err(error) if quitting() => return Err(error),
            Err(error) => {
                tracing::warn!(%error, "could not hear an overlap");
                continue;
            }
        };
        let (take_from, take_to) = (
            stretch.core.0.saturating_sub(TAKE_MS),
            stretch.core.1 + TAKE_MS,
        );
        let words = stretch
            .voices
            .iter()
            .zip(rows_heard)
            .filter_map(|(voice, words)| Some((cluster_to_id.get(voice)?, words)))
            .flat_map(|(speaker, words)| {
                words.into_iter().filter_map(move |w| {
                    let (start_ms, end_ms) =
                        (stretch.start_ms + w.start_ms, stretch.start_ms + w.end_ms);
                    let mid = start_ms + end_ms.saturating_sub(start_ms) / 2;
                    (take_from..=take_to).contains(&mid).then(|| Heard {
                        speaker: speaker.clone(),
                        start_ms,
                        end_ms,
                        text: w.text,
                        confidence: w.confidence,
                    })
                })
            })
            .collect();
        heard.push(Overlap {
            core: stretch.core,
            heard: words,
        });
    }
    Ok(heard)
}

/// Splices what was heard into the transcript. Returns how many overlaps
/// changed it.
fn apply(
    entries: &mut Vec<TranscriptEntry>,
    entry_words: &mut Vec<Vec<WordTiming>>,
    heard: &[Overlap],
) -> usize {
    let mut base: Vec<(usize, usize, Base)> = Vec::new();
    for (e, entry) in entries.iter().enumerate() {
        let Some(speaker) = &entry.speaker else {
            continue;
        };
        if entry.source != MeetingSource::System {
            continue;
        }
        for (w, word) in entry_words[e].iter().enumerate() {
            base.push((
                e,
                w,
                Base {
                    speaker: speaker.clone(),
                    start_ms: word.start_ms,
                    end_ms: word.end_ms,
                    text: word.text.clone(),
                },
            ));
        }
    }
    base.sort_by_key(|(e, w, b)| (b.start_ms + b.end_ms.saturating_sub(b.start_ms) / 2, *e, *w));
    let words: Vec<Base> = base.iter().map(|(_, _, b)| b.clone()).collect();
    let (dropped, added) = splice::splice(&words, heard);
    let changed = heard
        .iter()
        .filter(|o| {
            added
                .iter()
                .any(|a| a.heard_only && touches(o.core, a.start_ms, a.end_ms))
                || base
                    .iter()
                    .zip(&dropped)
                    .any(|((_, _, b), d)| *d && touches(o.core, b.start_ms, b.end_ms))
        })
        .count();
    if changed == 0 {
        return 0;
    }

    let mut gone: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); entries.len()];
    for ((e, w, _), d) in base.iter().zip(&dropped) {
        if *d {
            gone[*e].insert(*w);
        }
    }
    let mut lines: Vec<(TranscriptEntry, Vec<WordTiming>)> = Vec::with_capacity(entries.len());
    for ((entry, words), gone) in entries.drain(..).zip(entry_words.drain(..)).zip(gone) {
        if gone.is_empty() {
            lines.push((entry, words));
            continue;
        }
        let kept: Vec<WordTiming> = words
            .into_iter()
            .enumerate()
            .filter_map(|(i, w)| (!gone.contains(&i)).then_some(w))
            .collect();
        if kept.is_empty() {
            continue;
        }
        lines.push((retimed(entry, &kept), kept));
    }
    for run in runs(added) {
        place(&mut lines, run);
    }
    lines.sort_by_key(|(e, _)| (e.start_ms, e.end_ms));
    let mut keys = std::collections::HashSet::new();
    for (entry, _) in &mut lines {
        while !keys.insert(TranscriptEntryKey::of(entry)) {
            entry.end_ms += 1;
        }
    }
    for (entry, words) in lines {
        entries.push(entry);
        entry_words.push(words);
    }
    changed
}

fn touches((start, end): (u64, u64), word_start: u64, word_end: u64) -> bool {
    word_end + splice::PAD_MS >= start && word_start <= end + splice::PAD_MS
}

/// The line's text and span from its words.
fn retimed(mut entry: TranscriptEntry, words: &[WordTiming]) -> TranscriptEntry {
    entry.text = words
        .iter()
        .map(|w| w.text.trim())
        .collect::<Vec<_>>()
        .join(" ");
    entry.start_ms = words.first().map_or(entry.start_ms, |w| w.start_ms);
    entry.end_ms = words
        .last()
        .map_or(entry.end_ms, |w| w.end_ms.max(entry.start_ms + 1));
    entry
}

/// One speaker's added words, split where they pause for a second.
fn runs(added: Vec<Added>) -> Vec<Vec<Added>> {
    let mut by_speaker: Vec<Vec<Added>> = Vec::new();
    for word in added {
        match by_speaker
            .iter_mut()
            .find(|words| words[0].speaker == word.speaker)
        {
            Some(words) => words.push(word),
            None => by_speaker.push(vec![word]),
        }
    }
    let mut runs: Vec<Vec<Added>> = Vec::new();
    for mut words in by_speaker {
        words.sort_by_key(|w| (w.start_ms, w.end_ms));
        for word in words {
            match runs.last_mut() {
                Some(run)
                    if run[0].speaker == word.speaker
                        && word.start_ms < run[run.len() - 1].end_ms + 1_000 =>
                {
                    run.push(word);
                }
                _ => runs.push(vec![word]),
            }
        }
    }
    runs
}

/// Joins `run` to the same speaker's line it continues, or makes it a line.
fn place(lines: &mut Vec<(TranscriptEntry, Vec<WordTiming>)>, run: Vec<Added>) {
    let (start, end) = (run[0].start_ms, run[run.len() - 1].end_ms);
    let speaker = run[0].speaker.clone();
    let heard_only = run.iter().any(|w| w.heard_only);
    let words: Vec<WordTiming> = run
        .into_iter()
        .map(|w| WordTiming {
            start_ms: w.start_ms,
            end_ms: w.end_ms,
            text: w.text,
        })
        .collect();
    let joins = lines.iter().position(|(entry, words)| {
        entry.source == MeetingSource::System
            && entry.speaker.as_ref() == Some(&speaker)
            && !words.is_empty()
            && words[0].start_ms <= end + 1_000
            && start <= words[words.len() - 1].end_ms + 1_000
    });
    if let Some(at) = joins {
        let (entry, line_words) = lines.swap_remove(at);
        let mut merged = line_words;
        merged.extend(words);
        merged.sort_by_key(|w| (w.start_ms, w.end_ms));
        lines.push((retimed(entry, &merged), merged));
        return;
    }
    let entry = TranscriptEntry {
        speaker: Some(speaker),
        quality: heard_only.then_some(TranscriptQuality::Overlap),
        ..TranscriptEntry::new(MeetingSource::System, start, end.max(start + 1), "")
    };
    lines.push((retimed(entry, &words), words));
}

#[cfg(test)]
mod tests;

//! Acoustic multi-speaker diarization via `transcribe_cpp::DiarizeSession`,
//! word-level turn-boundary splitting with overlap turn-continuity, and
//! in-meeting linking of acoustic clusters to call-app ring-named speakers.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use color_eyre::eyre::{Result, eyre};

use super::campplus::{CampPlus, Embedding};
use super::voiceprints::wav::WavSpanReader;
use super::{NameSource, SpeakerId, SpeakerName, Speakers, SuggestedSpeaker};
use crate::meeting::entry::WordTiming;
use crate::meeting::{MeetingSource, TranscriptEntry};

/// One diarized speech segment on the recording clock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiarSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    /// Zero-based local speaker slot from the diarizer (e.g. `0..7` for Nemotron-3).
    pub speaker_idx: u32,
}

impl DiarSegment {
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    pub fn overlaps(&self, start_ms: u64, end_ms: u64) -> u64 {
        let lo = self.start_ms.max(start_ms);
        let hi = self.end_ms.min(end_ms);
        hi.saturating_sub(lo)
    }
}

const SAMPLE_RATE: usize = 16_000;

/// Diarizes a recording's system track: its segments on the meeting clock, so
/// they align with `TranscriptEntry`, `WordTiming`, and `WavSpanReader`, and
/// how many voices the model can tell apart. `cancel` ends it between chunks.
pub(super) fn diarize_wav(
    model_path: &Path,
    wav_path: &Path,
    cancel: &transcribe_cpp::CancelToken,
) -> Result<(Vec<DiarSegment>, usize)> {
    let model = transcribe_cpp::Model::load(model_path)
        .map_err(|e| eyre!("could not load diarization model: {e}"))?;
    let max_speakers = model
        .diarize_info()
        .map_err(|e| eyre!("model does not support the DIARIZE role: {e}"))?
        .max_speakers;
    let mut session = model
        .diarize_session_with(&transcribe_cpp::DiarizeSessionOptions { n_threads: 0 })
        .map_err(|e| eyre!("could not create diarize session: {e}"))?;
    session.set_cancel_token(cancel);
    let pcm = read_track(wav_path)?;
    if pcm.is_empty() {
        return Ok((Vec::new(), max_speakers.max(0) as usize));
    }
    let raw = session
        .run(&pcm, &transcribe_cpp::DiarizeOptions::default())
        .map_err(|e| eyre!("diarize run failed: {e}"))?;
    let offset_ms = super::voiceprints::wav::track_offset(wav_path);
    Ok((
        normalize_segments(raw, offset_ms),
        max_speakers.max(0) as usize,
    ))
}

fn normalize_segments(
    raw: Vec<transcribe_cpp::SpeakerSegment>,
    offset_ms: u64,
) -> Vec<DiarSegment> {
    let mut out: Vec<DiarSegment> = raw
        .into_iter()
        .filter_map(|seg| {
            // `speaker_id <= 0` means "no speaker row"; valid IDs are 1-based.
            if seg.speaker_id <= 0 {
                return None;
            }
            let start = seg.t0_ms.max(0) as u64 + offset_ms;
            let end = seg.t1_ms.max(0) as u64 + offset_ms;
            let spk = (seg.speaker_id - 1) as u32;
            (end > start).then_some(DiarSegment {
                start_ms: start,
                end_ms: end,
                speaker_idx: spk,
            })
        })
        .collect();
    out.sort_by_key(|s| (s.start_ms, s.end_ms, s.speaker_idx));
    out
}

/// The voices that speak in `segments`.
pub(super) fn voices(segments: &[DiarSegment]) -> Vec<u32> {
    let mut voices: Vec<u32> = segments.iter().map(|s| s.speaker_idx).collect();
    voices.sort_unstable();
    voices.dedup();
    voices
}

/// Compute solo (non-overlapping) millisecond intervals for `speaker_idx`,
/// trimmed inward by `edge_guard_ms` to avoid turn-boundary bleed.
pub fn solo_spans_for_speaker(
    segments: &[DiarSegment],
    speaker_idx: u32,
    edge_guard_ms: u64,
    min_dur_ms: u64,
) -> Vec<(u64, u64)> {
    let mine: Vec<(u64, u64)> = segments
        .iter()
        .filter(|s| s.speaker_idx == speaker_idx)
        .map(|s| (s.start_ms, s.end_ms))
        .collect();
    let others: Vec<(u64, u64)> = segments
        .iter()
        .filter(|s| s.speaker_idx != speaker_idx)
        .map(|s| (s.start_ms, s.end_ms))
        .collect();

    let mut solo = Vec::new();
    for (start, end) in mine {
        let mut pieces = vec![(start, end)];
        for &(oa, ob) in &others {
            let mut next = Vec::new();
            for (pa, pb) in pieces {
                if ob <= pa || oa >= pb {
                    next.push((pa, pb));
                } else {
                    if oa > pa {
                        next.push((pa, oa));
                    }
                    if ob < pb {
                        next.push((ob, pb));
                    }
                }
            }
            pieces = next;
            if pieces.is_empty() {
                break;
            }
        }
        for (pa, pb) in pieces {
            let a = pa.saturating_add(edge_guard_ms);
            let b = pb.saturating_sub(edge_guard_ms);
            if b.saturating_sub(a) >= min_dur_ms {
                solo.push((a, b));
            }
        }
    }
    solo.sort_by_key(|&(a, b)| (a, b));
    solo
}

/// One transcript line, cut where the voice changes, and the voice it is.
pub(super) struct Piece {
    pub entry: TranscriptEntry,
    pub words: Vec<WordTiming>,
    pub cluster: Option<u32>,
}

/// What is already known about a voice before its lines are labelled.
pub(super) enum ClusterLabel {
    /// A speaker the call app named.
    Known(SpeakerId),
    /// A saved voice, sure enough to name.
    Voiceprint(SpeakerName),
    /// Saved voices it may be, best first.
    Suggested(Vec<SuggestedSpeaker>),
}

/// Cuts each unnamed `System` line at native word-timing speaker handoffs and
/// gives every piece its voice, using **turn-continuity** during overlapped
/// speech (preferring the active turn holder rather than oscillating on brief
/// simultaneous backchannels). Lines the call app named are kept whole.
pub(super) fn split_by_cluster(
    entries: Vec<TranscriptEntry>,
    entry_words: &[Vec<WordTiming>],
    segments: &[DiarSegment],
) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::with_capacity(entries.len());
    let mut push = |entry, words, cluster| {
        pieces.push(Piece {
            entry,
            words,
            cluster,
        });
    };
    let mut active_turn_cluster: Option<u32> = None;
    let mut prev_end_ms: u64 = 0;

    for (idx, entry) in entries.into_iter().enumerate() {
        let raw_words = entry_words.get(idx).cloned().unwrap_or_default();
        if entry.source != MeetingSource::System || entry.speaker.is_some() {
            push(entry, raw_words, None);
            continue;
        }
        // Reset turn-continuity across genuine pauses (>= 800 ms).
        if entry.start_ms.saturating_sub(prev_end_ms) >= 800 {
            active_turn_cluster = None;
        }
        if !raw_words.is_empty() {
            let word_clusters: Vec<Option<u32>> = raw_words
                .iter()
                .map(|w| {
                    if w.start_ms.saturating_sub(prev_end_ms) >= 800 {
                        active_turn_cluster = None;
                    }
                    let chosen = cluster_at_with_continuity(
                        segments,
                        w.start_ms,
                        w.end_ms,
                        active_turn_cluster,
                    );
                    if chosen.is_some() {
                        active_turn_cluster = chosen;
                    }
                    prev_end_ms = w.end_ms.max(prev_end_ms);
                    chosen
                })
                .collect();

            let runs = group_word_runs(&raw_words, &word_clusters, segments);
            if runs.len() <= 1 {
                let cluster = runs.first().and_then(|r| r.2);
                push(entry, raw_words, cluster);
            } else {
                for (run_start, run_end, cluster, text, run_words) in runs {
                    if text.is_empty() {
                        continue;
                    }
                    let end_ms = run_end.max(run_start + 1);
                    push(
                        TranscriptEntry::new(MeetingSource::System, run_start, end_ms, text),
                        run_words,
                        cluster,
                    );
                }
            }
        } else {
            let cluster = cluster_at_with_continuity(
                segments,
                entry.start_ms,
                entry.end_ms,
                active_turn_cluster,
            );
            if cluster.is_some() {
                active_turn_cluster = cluster;
            }
            prev_end_ms = entry.end_ms.max(prev_end_ms);
            push(entry, raw_words, cluster);
        }
    }
    pieces
}

/// Gives each piece its speaker, numbering voices by first appearance and
/// registering them into `speakers`, and joins one speaker's pieces across a
/// brief pause. Returns the lines with their words in lockstep, and each
/// voice's speaker.
///
/// Voices with positive participant evidence (a label OR >= 2 s of clean solo
/// speech) receive a `"Speaker N"` participant slot; transient ones become
/// `"Unidentified voice N"` (`NameSource::Unidentified`), keeping 100% of their
/// words intact while separating them from confirmed participants.
pub(super) fn label_pieces(
    pieces: Vec<Piece>,
    segments: &[DiarSegment],
    speakers: &mut Speakers,
    mut labels: HashMap<u32, ClusterLabel>,
) -> (
    Vec<TranscriptEntry>,
    Vec<Vec<WordTiming>>,
    HashMap<u32, SpeakerId>,
) {
    let mut solo_ms_by_cluster: HashMap<u32, u64> = HashMap::new();
    for cl in voices(segments) {
        let solo_ms: u64 = solo_spans_for_speaker(segments, cl, 0, 200)
            .into_iter()
            .map(|(a, b)| b.saturating_sub(a))
            .sum();
        solo_ms_by_cluster.insert(cl, solo_ms);
    }

    let mut cluster_to_id: HashMap<u32, SpeakerId> = HashMap::new();
    let mut next_speaker_num: u32 = 1;
    let mut next_unidentified_num: u32 = 1;
    let mut out_entries: Vec<TranscriptEntry> = Vec::with_capacity(pieces.len());
    let mut out_words: Vec<Vec<WordTiming>> = Vec::with_capacity(pieces.len());

    let allocate_named = |speakers: &Speakers, prefix: &str, next_num: &mut u32| -> SpeakerName {
        loop {
            let cand = format!("{prefix} {}", *next_num);
            *next_num += 1;
            if !speakers.has_name(&cand)
                && let Some(parsed) = SpeakerName::parse(&cand)
            {
                break parsed;
            }
        }
    };

    for Piece {
        mut entry,
        words: words_for_entry,
        cluster,
    } in pieces
    {
        if let Some(cluster) = cluster {
            let id = cluster_to_id
                .entry(cluster)
                .or_insert_with(|| match labels.remove(&cluster) {
                    Some(ClusterLabel::Known(id)) => id,
                    // The call app may have named them on another line.
                    Some(ClusterLabel::Voiceprint(name)) => speakers
                        .find_id(name.as_str())
                        .unwrap_or_else(|| speakers.add(name, NameSource::Voiceprint)),
                    Some(ClusterLabel::Suggested(candidates)) => {
                        let label = allocate_named(speakers, "Speaker", &mut next_speaker_num);
                        speakers.add_suggested(label, NameSource::Diarizer, candidates)
                    }
                    None if solo_ms_by_cluster.get(&cluster).copied().unwrap_or(0) >= 2_000 => {
                        let label = allocate_named(speakers, "Speaker", &mut next_speaker_num);
                        speakers.add(label, NameSource::Diarizer)
                    }
                    None => {
                        let label = allocate_named(
                            speakers,
                            "Unidentified voice",
                            &mut next_unidentified_num,
                        );
                        speakers.add(label, NameSource::Unidentified)
                    }
                })
                .clone();
            entry.speaker = Some(id);
        }
        out_entries.push(entry);
        out_words.push(words_for_entry);
    }

    (out_entries, out_words, cluster_to_id)
}

/// Active speaker lookup for `[start_ms, end_ms]` with overlap turn-continuity:
/// - If exactly one speaker overlaps `[start_ms, end_ms]`, pick them.
/// - If 2+ speakers overlap simultaneously AND `prev_cluster` is one of them
///   with >= 30% of the dominant overlap, keep `prev_cluster` (continuity!).
/// - Otherwise pick the speaker with the most overlap; if none, nearest within 1 s.
fn cluster_at_with_continuity(
    segments: &[DiarSegment],
    start_ms: u64,
    end_ms: u64,
    prev_cluster: Option<u32>,
) -> Option<u32> {
    let hi = end_ms.max(start_ms + 10);
    let mut totals: BTreeMap<u32, u64> = BTreeMap::new();
    for seg in segments {
        let ov = seg.overlaps(start_ms, hi);
        if ov > 0 {
            *totals.entry(seg.speaker_idx).or_default() += ov;
        }
    }
    if !totals.is_empty() {
        let (&best_spk, &best_ms) = totals.iter().max_by_key(|&(_, ms)| ms)?;
        if totals.len() >= 2
            && let Some(prev) = prev_cluster
            && let Some(&prev_ms) = totals.get(&prev)
            && prev_ms * 10 >= best_ms * 3
        {
            return Some(prev);
        }
        return Some(best_spk);
    }

    // Fallback: nearest diarizer segment within 1 000 ms of `[start_ms, hi]`.
    // Measuring edge-to-edge distance (rather than midpoint) keeps a single
    // ASR word whose timestamp stretches across a pause attached to its
    // adjacent speaker instead of stranding it as `speaker: None`.
    segments
        .iter()
        .map(|s| {
            let dist = if hi < s.start_ms {
                s.start_ms - hi
            } else {
                start_ms.saturating_sub(s.end_ms)
            };
            (dist, s.speaker_idx)
        })
        .filter(|&(dist, _)| dist <= 1_000)
        .min_by_key(|&(dist, _)| dist)
        .map(|(_, spk)| spk)
}

type WordRun = (u64, u64, Option<u32>, String, Vec<WordTiming>);

/// Merge contiguous word runs assigned to the same speaker, collapsing brief
/// mid-phrase 1-word glitches sandwiched between identical speakers (while
/// preserving genuine isolated 1-word replies like `"Yes."` / `"Okay."`) and
/// snapping ambiguous handoff cuts cleanly to sentence punctuation (`.`, `?`, `!`).
fn group_word_runs(
    words: &[WordTiming],
    clusters: &[Option<u32>],
    segments: &[DiarSegment],
) -> Vec<WordRun> {
    let ends_sentence = |w: &WordTiming| -> bool {
        let t = w.text.trim();
        t.ends_with('.') || t.ends_with('?') || t.ends_with('!')
    };
    let mut smoothed = clusters.to_vec();
    for i in 1..smoothed.len().saturating_sub(1) {
        let Some(surr_cl) = smoothed[i - 1] else {
            continue;
        };
        if smoothed[i + 1] != Some(surr_cl) || smoothed[i] == Some(surr_cl) {
            continue;
        }
        // Never swallow genuine 1-word replies (e.g. `"My screen is visible,
        // right?"` -> `"Yes."` -> `"Alright."`) separated by sentence
        // punctuation, a >= 250 ms pause, or backed by a pure solo diarization
        // segment with zero overlap from the surrounding speaker.
        let punctuated = ends_sentence(&words[i - 1]) || ends_sentence(&words[i]);
        let paused = words[i].start_ms >= words[i - 1].end_ms.saturating_add(250)
            || words[i + 1].start_ms >= words[i].end_ms.saturating_add(250);
        let pure_solo_other = smoothed[i].is_some_and(|self_cl| {
            let hi = words[i].end_ms.max(words[i].start_ms + 10);
            let ov_self: u64 = segments
                .iter()
                .filter(|s| s.speaker_idx == self_cl)
                .map(|s| s.overlaps(words[i].start_ms, hi))
                .sum();
            let ov_surr: u64 = segments
                .iter()
                .filter(|s| s.speaker_idx == surr_cl)
                .map(|s| s.overlaps(words[i].start_ms, hi))
                .sum();
            ov_self >= 150 && ov_surr == 0
        });
        if !punctuated && !paused && !pure_solo_other {
            smoothed[i] = Some(surr_cl);
        }
    }

    // Snap speaker handoffs within 1..=2 words of terminal punctuation when the
    // boundary words overlap both speakers or sit in an inter-segment gap.
    let word_ambiguous = |w: &WordTiming, a: u32, b: u32| -> bool {
        let hi = w.end_ms.max(w.start_ms + 10);
        let ov_a: u64 = segments
            .iter()
            .filter(|s| s.speaker_idx == a)
            .map(|s| s.overlaps(w.start_ms, hi))
            .sum();
        let ov_b: u64 = segments
            .iter()
            .filter(|s| s.speaker_idx == b)
            .map(|s| s.overlaps(w.start_ms, hi))
            .sum();
        (ov_a > 0 && ov_b > 0) || (ov_a == 0 && ov_b == 0)
    };
    let n = smoothed.len();
    for i in 1..n {
        let (Some(prev_cl), Some(next_cl)) = (smoothed[i - 1], smoothed[i]) else {
            continue;
        };
        if prev_cl == next_cl || ends_sentence(&words[i - 1]) {
            continue;
        }
        // Case A: sentence actually ended 1-2 words earlier (trailing tail leaked into new speaker or prev speaker).
        if i >= 2
            && ends_sentence(&words[i - 2])
            && smoothed[i - 2] == Some(prev_cl)
            && word_ambiguous(&words[i - 1], prev_cl, next_cl)
        {
            smoothed[i - 1] = Some(next_cl);
            continue;
        }
        // Case B: sentence ends on word `i` (1 word after cut) and that word is ambiguous.
        if ends_sentence(&words[i])
            && i + 1 < n
            && smoothed[i + 1] == Some(next_cl)
            && word_ambiguous(&words[i], prev_cl, next_cl)
        {
            smoothed[i] = Some(prev_cl);
        }
    }

    let mut runs: Vec<WordRun> = Vec::new();
    for (w, &cl) in words.iter().zip(&smoothed) {
        let piece = w.text.trim();
        if piece.is_empty() {
            continue;
        }
        match runs.last_mut() {
            Some(last) if last.2 == cl => {
                last.1 = last.1.max(w.end_ms);
                if !last.3.is_empty() {
                    last.3.push(' ');
                }
                last.3.push_str(piece);
                last.4.push(w.clone());
            }
            _ => runs.push((w.start_ms, w.end_ms, cl, piece.to_owned(), vec![w.clone()])),
        }
    }
    runs
}

/// Links acoustic diarizer clusters to the speakers the call app named
/// (`CallApp`) by how long they talk at the same time.
pub(super) fn link_clusters_to_ring_names(
    entries: &[TranscriptEntry],
    existing_speakers: &Speakers,
    segments: &[DiarSegment],
) -> HashMap<u32, SpeakerId> {
    let mut result: HashMap<u32, SpeakerId> = HashMap::new();
    let named_remote: Vec<&TranscriptEntry> = entries
        .iter()
        .filter(|e| e.source == MeetingSource::System && e.speaker.is_some())
        .collect();
    if named_remote.is_empty() || segments.is_empty() {
        return result;
    }

    let mut overlap_ms: HashMap<u32, HashMap<SpeakerId, u64>> = HashMap::new();
    for entry in &named_remote {
        let Some(ref sid) = entry.speaker else {
            continue;
        };
        if existing_speakers.source(sid) != Some(NameSource::CallApp) {
            continue;
        }
        for seg in segments {
            let ov = seg.overlaps(entry.start_ms, entry.end_ms);
            if ov > 0 {
                *overlap_ms
                    .entry(seg.speaker_idx)
                    .or_default()
                    .entry(sid.clone())
                    .or_default() += ov;
            }
        }
    }

    let mut assigned_ids: Vec<SpeakerId> = Vec::new();
    let mut ranked_links: Vec<(u64, u32, SpeakerId)> = Vec::new();
    for (cluster, by_sid) in &overlap_ms {
        let total: u64 = by_sid.values().sum();
        if let Some((best_sid, &best_ms)) = by_sid.iter().max_by_key(|&(_, ms)| ms)
            && best_ms >= 1_500
            && best_ms * 100 >= total * 75
        {
            ranked_links.push((best_ms, *cluster, best_sid.clone()));
        }
    }
    ranked_links.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, cluster, sid) in ranked_links {
        if !result.contains_key(&cluster) && !assigned_ids.contains(&sid) {
            result.insert(cluster, sid.clone());
            assigned_ids.push(sid);
        }
    }

    result
}

/// Extract a robust L2-normalized embedding from the longest solo spans using
/// Hex's exact `WavSpanReader` + pure-Rust `CampPlus` (`tract-onnx`).
/// Returns `(embedding, total_used_speech_ms)`.
pub(super) fn embed_spans(
    reader: &mut WavSpanReader,
    camp: &CampPlus,
    spans: &[(u64, u64)],
    max_chunks: usize,
) -> Option<(Embedding, u64)> {
    if spans.is_empty() {
        return None;
    }
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.1 - a.0));

    let mut chunk_embs: Vec<(u64, Embedding)> = Vec::new();
    for (start_ms, end_ms) in sorted.into_iter().take(max_chunks) {
        let Some((samples, _)) = reader.read_range_ms(start_ms, end_ms) else {
            continue;
        };
        if samples.len() < 8_000 {
            continue;
        }
        if let Some(emb) = camp.embed(&samples) {
            let dur = end_ms.saturating_sub(start_ms).min(12_000);
            chunk_embs.push((dur, emb));
        }
    }
    if chunk_embs.is_empty() {
        return None;
    }

    // Outlier filtering when >= 4 chunks: reject spans far from cluster medoid.
    let kept: Vec<(u64, Embedding)> = if chunk_embs.len() >= 4 {
        let mut best_medoid = 0usize;
        let mut best_mean = f32::NEG_INFINITY;
        for i in 0..chunk_embs.len() {
            let mean: f32 = chunk_embs
                .iter()
                .map(|(_, e)| chunk_embs[i].1.cosine(e))
                .sum::<f32>()
                / chunk_embs.len() as f32;
            if mean > best_mean {
                best_mean = mean;
                best_medoid = i;
            }
        }
        let medoid = chunk_embs[best_medoid].1.clone();
        let sims: Vec<f32> = chunk_embs.iter().map(|(_, e)| e.cosine(&medoid)).collect();
        let mut sorted_sims = sims.clone();
        sorted_sims.sort_by(|a, b| a.total_cmp(b));
        let med = sorted_sims[sorted_sims.len() / 2];
        let floor = (med - 0.22).max(0.35);
        let filtered: Vec<(u64, Embedding)> = chunk_embs
            .iter()
            .zip(&sims)
            .filter(|&(_, &s)| s >= floor)
            .map(|(item, _)| item.clone())
            .collect();
        if filtered.len() >= 2 {
            filtered
        } else {
            chunk_embs
        }
    } else {
        chunk_embs
    };

    let dim = kept[0].1.dim();
    let mut sum = vec![0.0_f32; dim];
    let mut total_ms = 0u64;
    for (dur, emb) in &kept {
        let w = (*dur as f32).sqrt();
        for (acc, &v) in sum.iter_mut().zip(emb.as_slice()) {
            *acc += v * w;
        }
        total_ms = total_ms.saturating_add(*dur);
    }
    Embedding::from_raw(sum).map(|e| (e, total_ms))
}

/// A track as the recorder writes it: 16 kHz mono.
fn read_track(path: &Path) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::open(path)
        .map_err(|e| eyre!("could not open WAV {}: {e}", path.display()))?;
    let spec = reader.spec();
    if spec.sample_rate != SAMPLE_RATE as u32 || spec.channels != 1 {
        return Err(eyre!("{} is not 16 kHz mono", path.display()));
    }
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let max = (1_i64 << spec.bits_per_sample.saturating_sub(1)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|sample| sample as f32 / max))
                .collect::<Result<_, _>>()?
        }
    };
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start_ms: u64, end_ms: u64, speaker_idx: u32) -> DiarSegment {
        DiarSegment {
            start_ms,
            end_ms,
            speaker_idx,
        }
    }

    fn label(
        entries: Vec<TranscriptEntry>,
        words: &[Vec<WordTiming>],
        segments: &[DiarSegment],
        speakers: &mut Speakers,
        labels: HashMap<u32, ClusterLabel>,
    ) -> (
        Vec<TranscriptEntry>,
        Vec<Vec<WordTiming>>,
        HashMap<u32, SpeakerId>,
    ) {
        let pieces = split_by_cluster(entries, words, segments);
        label_pieces(pieces, segments, speakers, labels)
    }

    #[test]
    fn solo_spans_exclude_overlap_and_apply_guard() {
        let segs = vec![seg(0, 5_000, 0), seg(2_000, 3_000, 1)];
        let solo = solo_spans_for_speaker(&segs, 0, 100, 500);
        assert_eq!(solo, vec![(100, 1_900), (3_100, 4_900)]);
    }

    #[test]
    fn overlap_continuity_keeps_active_speaker_during_backchannel() {
        let segs = vec![seg(0, 6_000, 0), seg(2_000, 3_000, 1)];
        // Word inside overlap where speaker 0 holds turn and speaker 1 backchannels.
        let chosen = cluster_at_with_continuity(&segs, 2_100, 2_800, Some(0));
        assert_eq!(chosen, Some(0));
    }

    #[test]
    fn word_level_splitting_breaks_two_speaker_handoff_cleanly() {
        let segs = vec![seg(0, 2_000, 0), seg(2_100, 4_500, 1)];
        let entries = vec![TranscriptEntry {
            source: MeetingSource::System,
            start_ms: 100,
            end_ms: 4_200,
            text: "Hello there how are you".into(),
            speaker: None,
            quality: None,
        }];
        let words = vec![vec![
            WordTiming {
                start_ms: 100,
                end_ms: 800,
                text: "Hello".into(),
            },
            WordTiming {
                start_ms: 900,
                end_ms: 1_800,
                text: "there".into(),
            },
            WordTiming {
                start_ms: 2_200,
                end_ms: 2_800,
                text: "how".into(),
            },
            WordTiming {
                start_ms: 2_900,
                end_ms: 3_500,
                text: "are".into(),
            },
            WordTiming {
                start_ms: 3_600,
                end_ms: 4_200,
                text: "you".into(),
            },
        ]];
        let mut speakers = Speakers::default();
        let (out, _, map) = label(entries, &words, &segs, &mut speakers, HashMap::new());
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, "Hello there");
        assert_eq!(out[1].text, "how are you");
        assert_ne!(out[0].speaker, out[1].speaker);
        assert_eq!(map.len(), 2);
        assert_eq!(
            speakers
                .name(out[0].speaker.as_ref().unwrap())
                .unwrap()
                .as_str(),
            "Speaker 1"
        );
        assert_eq!(
            speakers
                .name(out[1].speaker.as_ref().unwrap())
                .unwrap()
                .as_str(),
            "Speaker 2"
        );
    }

    #[test]
    fn a_suggested_cluster_and_an_earlier_unmatched_one_never_share_a_label() {
        // Cluster 7 speaks first and matches nobody; cluster 3 only has a
        // suggestion (Alice), so it also needs a placeholder; cluster 5 too.
        let segs = vec![
            seg(0, 2_000, 7),
            seg(5_000, 7_000, 3),
            seg(10_000, 12_000, 5),
            seg(15_000, 17_000, 7),
        ];
        let line = |start_ms: u64, text: &str| {
            TranscriptEntry::new(MeetingSource::System, start_ms, start_ms + 2_000, text)
        };
        let entries = vec![
            line(0, "Morning, everyone."),
            line(5_000, "Hi, quick update first."),
            line(10_000, "Go ahead."),
            line(15_000, "Thanks."),
        ];
        let alice = SpeakerName::parse("Alice").unwrap();
        let suggestion = SuggestedSpeaker {
            name: alice,
            confidence: 0.61,
        };
        let labels = HashMap::from([(3, ClusterLabel::Suggested(vec![suggestion.clone()]))]);
        let mut speakers = Speakers::default();
        let (out, _, map) = label(entries, &[], &segs, &mut speakers, labels);

        let name = |entry: &TranscriptEntry| {
            speakers
                .name(entry.speaker.as_ref().unwrap())
                .unwrap()
                .as_str()
                .to_owned()
        };
        assert_eq!(
            out.iter().map(name).collect::<Vec<_>>(),
            ["Speaker 1", "Speaker 2", "Speaker 3", "Speaker 1"]
        );
        assert_eq!(map.len(), 3);
        let mut names: Vec<_> = speakers
            .rows()
            .iter()
            .map(|row| row.name.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), speakers.rows().len());
        let suggested = speakers
            .rows()
            .iter()
            .find(|row| Some(&row.id) == map.get(&3))
            .unwrap();
        assert_eq!(suggested.name.as_str(), "Speaker 2");
        assert_eq!(suggested.suggestions, [suggestion]);
    }

    #[test]
    fn a_voice_the_call_app_named_keeps_its_one_speaker() {
        let mut speakers = Speakers::default();
        let sarah_id = speakers.add(SpeakerName::parse("Sarah").unwrap(), NameSource::CallApp);
        let entries = vec![
            TranscriptEntry {
                source: MeetingSource::System,
                start_ms: 1_000,
                end_ms: 4_000,
                text: "Let's start".into(),
                speaker: Some(sarah_id.clone()),
                quality: None,
            },
            TranscriptEntry {
                source: MeetingSource::System,
                start_ms: 10_000,
                end_ms: 13_000,
                text: "Sounds good".into(),
                speaker: None,
                quality: None,
            },
        ];
        let segs = vec![seg(800, 4_200, 0), seg(9_800, 13_200, 0)];
        let linked = link_clusters_to_ring_names(&entries, &speakers, &segs);
        assert_eq!(linked.get(&0), Some(&sarah_id));
        let labels = linked
            .into_iter()
            .map(|(cluster, id)| (cluster, ClusterLabel::Known(id)))
            .collect();
        let (out, _, _) = label(entries.clone(), &[], &segs, &mut speakers, labels);
        assert!(
            out.iter()
                .all(|line| line.speaker == Some(sarah_id.clone()))
        );
        assert_eq!(speakers.rows().len(), 1);
        // A saved voice with that name is them too.
        let labels = HashMap::from([(
            0,
            ClusterLabel::Voiceprint(SpeakerName::parse("sarah").unwrap()),
        )]);
        let (out, _, _) = label(entries, &[], &segs, &mut speakers, labels);
        assert!(
            out.iter()
                .all(|line| line.speaker == Some(sarah_id.clone()))
        );
        assert_eq!(speakers.rows().len(), 1);
    }

    #[test]
    fn preserves_isolated_single_word_reply_between_same_speaker_turns() {
        // Reproduces Case #22: Speaker A asks "My screen is visible, right?",
        // Speaker B answers "Yes." in a clean 410 ms solo span, Speaker A replies "Alright."
        let segs = vec![
            seg(119_330, 120_690, 3),
            seg(121_070, 121_480, 0),
            seg(123_550, 124_040, 3),
        ];
        let words = vec![vec![
            WordTiming {
                start_ms: 119_350,
                end_ms: 119_600,
                text: "My".into(),
            },
            WordTiming {
                start_ms: 119_600,
                end_ms: 119_900,
                text: "screen".into(),
            },
            WordTiming {
                start_ms: 119_900,
                end_ms: 120_050,
                text: "is".into(),
            },
            WordTiming {
                start_ms: 120_050,
                end_ms: 120_400,
                text: "visible,".into(),
            },
            WordTiming {
                start_ms: 120_400,
                end_ms: 120_680,
                text: "right?".into(),
            },
            WordTiming {
                start_ms: 121_090,
                end_ms: 121_450,
                text: "Yes.".into(),
            },
            WordTiming {
                start_ms: 123_560,
                end_ms: 124_000,
                text: "Alright.".into(),
            },
        ]];
        let entries = vec![TranscriptEntry::new(
            MeetingSource::System,
            119_350,
            124_000,
            "My screen is visible, right? Yes. Alright.",
        )];
        let mut speakers = Speakers::default();
        let (out, out_words, map) = label(entries, &words, &segs, &mut speakers, HashMap::new());
        assert_eq!(out.len(), 3);
        assert_eq!(out_words.len(), 3);
        assert_eq!(out[0].text, "My screen is visible, right?");
        assert_eq!(out[1].text, "Yes.");
        assert_eq!(out[2].text, "Alright.");
        assert_eq!(out[0].speaker, map.get(&3).cloned());
        assert_eq!(out[1].speaker, map.get(&0).cloned());
        assert_eq!(out[2].speaker, map.get(&3).cloned());
        assert_eq!(out_words[1].len(), 1);
        assert_eq!(out_words[1][0].text, "Yes.");
    }

    #[test]
    fn transient_voice_under_two_seconds_becomes_unidentified_voice_keeping_all_words() {
        // Speaker 0 speaks 5 s solo (participant); speaker 1 speaks only 0.6 s solo ("Thank you.").
        // Both keep 100% of their words, while speaker 1 becomes "Unidentified voice 1"
        // (excluded from participant slots, 1-click promotable by rename).
        let segs = vec![seg(0, 5_000, 0), seg(6_000, 6_600, 1)];
        let entries = vec![
            TranscriptEntry::new(
                MeetingSource::System,
                0,
                5_000,
                "Thanks everyone, see you Monday.",
            ),
            TranscriptEntry::new(MeetingSource::System, 6_000, 6_600, "Thank you."),
        ];
        let mut speakers = Speakers::default();
        let (out, _, map) = label(entries, &[], &segs, &mut speakers, HashMap::new());
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].text, "Thank you.");
        let s0 = map.get(&0).unwrap();
        let s1 = map.get(&1).unwrap();
        assert_eq!(speakers.name(s0).unwrap().as_str(), "Speaker 1");
        assert_eq!(speakers.source(s0), Some(NameSource::Diarizer));
        assert_eq!(speakers.name(s1).unwrap().as_str(), "Unidentified voice 1");
        assert_eq!(speakers.source(s1), Some(NameSource::Unidentified));
        // Promoting via user rename turns it into a confirmed participant.
        speakers.rename(s1, SpeakerName::parse("Sam").unwrap());
        assert_eq!(speakers.source(s1), Some(NameSource::User));
    }
}

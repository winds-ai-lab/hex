//! Same-meeting acoustic over-split consolidation and clock alignment for
//! diarization segments.
//!
//! Streaming neural diarizers (including Nemotron-3 8-speaker) maintain a fixed
//! speaker cache (~21 s across all slots). On 15+ minute meetings, a speaker
//! whose voice falls out of the rolling cache can occasionally be assigned a
//! fresh slot near a 27.2 s chunk boundary, splitting one real human into two
//! clusters (and sometimes emitting a brief phantom self-overlap during slot
//! handoff).
//!
//! This module runs immediately after `diarize_wav` + clock alignment — BEFORE
//! ring linking, voiceprint matching, word assignment, and overlap separation —
//! and merges over-split clusters only when strict two-tier acoustic and
//! temporal safety gates pass:
//! - **Tier 1 (High-confidence acoustic identity):** `CampPlus` cosine >= 0.84,
//!   mutual nearest neighbors, margin >= 0.10 over any third cluster, and low
//!   mutual overlap (< 8% of the shorter cluster's speech).
//! - **Tier 2 (Temporally disjoint slot-drift):** `CampPlus` cosine >= 0.74,
//!   mutual nearest neighbors, margin >= 0.10 over any third cluster, virtually
//!   no mutual overlap (< 2%), and changepoint / non-interleaved timeline
//!   (`<= 2` alternations or `<= 5 s` speech across the other cluster's span).

use std::collections::{BTreeMap, HashMap};

use super::campplus::Embedding;
use super::diarize::DiarSegment;

/// Minimum solo speech (ms) per cluster required before considering a merge.
const MIN_CLUSTER_SPEECH_MS: u64 = 2_000;
/// Tier 1 (high-confidence identity): catches mid-call slot oscillation (e.g.
/// `cos=0.914`, brief 5% phantom transition overlap) while staying >+0.20 above
/// real distinct speakers (`<= 0.635`).
const TIER1_MIN_COSINE: f32 = 0.84;
const TIER1_MAX_OVERLAP_RATIO: f32 = 0.08;
/// Tier 2 (temporally disjoint 27.2 s chunk slot-drift): catches pure
/// changepoint drifts (`cos=0.776`, `0%` overlap, `1` alternation) while
/// blocking interleaved coworkers.
const TIER2_MIN_COSINE: f32 = 0.74;
const TIER2_MAX_OVERLAP_RATIO: f32 = 0.02;
const TIER2_MAX_ALTERNATIONS: usize = 2;
const TIER2_MAX_CROSS_SPEECH_MS: u64 = 5_000;
/// Minimum cosine gap above any third cluster to avoid ambiguous chain merges.
const MIN_THIRD_MARGIN: f32 = 0.10;

/// Consolidates over-split same-meeting clusters from each one's `CampPlus`
/// solo-speech `(embedding, speech_ms)` and temporal overlap/interleaving
/// guards. Each absorbed cluster takes the surviving one's `speaker_idx`.
pub(super) fn consolidate_with_embeddings(
    mut segments: Vec<DiarSegment>,
    cluster_embs: &BTreeMap<u32, (Embedding, u64)>,
) -> Vec<DiarSegment> {
    let cluster_embs: BTreeMap<u32, &Embedding> = cluster_embs
        .iter()
        .filter(|(_, (_, speech_ms))| *speech_ms >= MIN_CLUSTER_SPEECH_MS)
        .map(|(cluster, (embedding, _))| (*cluster, embedding))
        .collect();
    if cluster_embs.len() < 2 {
        return segments;
    }

    // Total speech per cluster (to keep the larger cluster as canonical target).
    let mut totals: HashMap<u32, u64> = HashMap::new();
    for seg in &segments {
        *totals.entry(seg.speaker_idx).or_default() += seg.duration_ms();
    }

    let clusters: Vec<u32> = cluster_embs.keys().copied().collect();
    let mut sim: HashMap<(u32, u32), f32> = HashMap::new();
    for (i, &a) in clusters.iter().enumerate() {
        let ea = cluster_embs[&a];
        for &b in &clusters[i + 1..] {
            let eb = cluster_embs[&b];
            let c = ea.cosine(eb);
            sim.insert((a, b), c);
            sim.insert((b, a), c);
        }
    }

    // Best neighbor per cluster for mutual-nearest-neighbor + third-party margin checks.
    let best_neighbor = |x: u32| -> Option<(u32, f32, f32)> {
        let mut ranked: Vec<(u32, f32)> = clusters
            .iter()
            .copied()
            .filter(|&y| y != x)
            .map(|y| (y, sim.get(&(x, y)).copied().unwrap_or(-1.0)))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (top_id, top_sim) = *ranked.first()?;
        let second_sim = ranked.get(1).map_or(-1.0, |p| p.1);
        Some((top_id, top_sim, second_sim))
    };

    let mut candidates: Vec<(f32, u32, u32)> = Vec::new();
    for (i, &a) in clusters.iter().enumerate() {
        let Some((na, sa, second_a)) = best_neighbor(a) else {
            continue;
        };
        for &b in &clusters[i + 1..] {
            if na != b {
                continue;
            }
            let Some((nb, sb, second_b)) = best_neighbor(b) else {
                continue;
            };
            if nb != a {
                continue;
            }
            let cos = sa.min(sb);
            let third_best = second_a.max(second_b);
            if clusters.len() >= 3 && (cos - third_best) < MIN_THIRD_MARGIN {
                continue;
            }

            let stats = pair_temporal_stats(&segments, a, b);
            let tier1 = cos >= TIER1_MIN_COSINE && stats.overlap_ratio < TIER1_MAX_OVERLAP_RATIO;
            let tier2 = cos >= TIER2_MIN_COSINE
                && stats.overlap_ratio < TIER2_MAX_OVERLAP_RATIO
                && (stats.alternations <= TIER2_MAX_ALTERNATIONS
                    || stats.min_cross_speech_ms <= TIER2_MAX_CROSS_SPEECH_MS);

            if tier1 || tier2 {
                candidates.push((cos, a, b));
            }
        }
    }

    if candidates.is_empty() {
        return segments;
    }

    // Apply merges greedily from highest cosine downward (each cluster merged at most once).
    candidates.sort_by(|x, y| y.0.total_cmp(&x.0));
    let mut merged_from: HashMap<u32, u32> = HashMap::new();
    let mut touched: Vec<u32> = Vec::new();
    for (_, a, b) in candidates {
        if touched.contains(&a) || touched.contains(&b) {
            continue;
        }
        let dur_a = totals.get(&a).copied().unwrap_or(0);
        let dur_b = totals.get(&b).copied().unwrap_or(0);
        let (keep, drop) = if dur_a >= dur_b { (a, b) } else { (b, a) };
        merged_from.insert(drop, keep);
        touched.push(a);
        touched.push(b);
    }

    for seg in &mut segments {
        if let Some(&target) = merged_from.get(&seg.speaker_idx) {
            seg.speaker_idx = target;
        }
    }
    segments.sort_by_key(|s| (s.start_ms, s.end_ms, s.speaker_idx));
    merge_overlapping_same_speaker(segments, 150)
}

#[derive(Clone, Copy, Debug)]
struct PairTemporalStats {
    overlap_ratio: f32,
    alternations: usize,
    min_cross_speech_ms: u64,
}

fn pair_temporal_stats(segments: &[DiarSegment], a: u32, b: u32) -> PairTemporalStats {
    let sa: Vec<&DiarSegment> = segments.iter().filter(|s| s.speaker_idx == a).collect();
    let sb: Vec<&DiarSegment> = segments.iter().filter(|s| s.speaker_idx == b).collect();
    let dur_a: u64 = sa.iter().map(|s| s.duration_ms()).sum();
    let dur_b: u64 = sb.iter().map(|s| s.duration_ms()).sum();
    let min_dur = dur_a.min(dur_b).max(1);

    let mut overlap_ms: u64 = 0;
    for x in &sa {
        for y in &sb {
            overlap_ms += x.overlaps(y.start_ms, y.end_ms);
        }
    }
    let overlap_ratio = overlap_ms as f32 / min_dur as f32;

    // Count substantive (>= 400 ms) alternations and cross-span speech.
    let mut seq: Vec<(u64, u64, u32)> = segments
        .iter()
        .filter(|s| (s.speaker_idx == a || s.speaker_idx == b) && s.duration_ms() >= 400)
        .map(|s| (s.start_ms, s.end_ms, s.speaker_idx))
        .collect();
    seq.sort_by_key(|&(s, e, _)| (s, e));
    let alternations = seq.windows(2).filter(|w| w[0].2 != w[1].2).count();

    let first_b = sb.iter().map(|s| s.start_ms).min().unwrap_or(u64::MAX);
    let last_a = sa.iter().map(|s| s.end_ms).max().unwrap_or(0);
    let first_a = sa.iter().map(|s| s.start_ms).min().unwrap_or(u64::MAX);
    let last_b = sb.iter().map(|s| s.end_ms).max().unwrap_or(0);

    let a_after_b: u64 = sa
        .iter()
        .filter(|s| s.start_ms >= first_b)
        .map(|s| s.duration_ms())
        .sum();
    let b_before_a: u64 = sb
        .iter()
        .filter(|s| s.end_ms <= last_a)
        .map(|s| s.duration_ms())
        .sum();
    let b_after_a: u64 = sb
        .iter()
        .filter(|s| s.start_ms >= first_a)
        .map(|s| s.duration_ms())
        .sum();
    let a_before_b: u64 = sa
        .iter()
        .filter(|s| s.end_ms <= last_b)
        .map(|s| s.duration_ms())
        .sum();

    let min_cross_speech_ms = a_after_b.min(b_before_a).min(b_after_a).min(a_before_b);

    PairTemporalStats {
        overlap_ratio,
        alternations,
        min_cross_speech_ms,
    }
}

fn merge_overlapping_same_speaker(segments: Vec<DiarSegment>, max_gap_ms: u64) -> Vec<DiarSegment> {
    let mut by_spk: BTreeMap<u32, Vec<DiarSegment>> = BTreeMap::new();
    for seg in segments {
        by_spk.entry(seg.speaker_idx).or_default().push(seg);
    }
    let mut out = Vec::new();
    for (_, mut list) in by_spk {
        list.sort_by_key(|s| (s.start_ms, s.end_ms));
        let mut merged: Vec<DiarSegment> = Vec::new();
        for seg in list {
            if let Some(last) = merged.last_mut()
                && seg.start_ms <= last.end_ms.saturating_add(max_gap_ms)
            {
                last.end_ms = last.end_ms.max(seg.end_ms);
            } else {
                merged.push(seg);
            }
        }
        out.extend(merged);
    }
    out.sort_by_key(|s| (s.start_ms, s.end_ms, s.speaker_idx));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_emb(v: [f32; 4]) -> Embedding {
        let mut full = vec![0.0_f32; 192];
        full[..4].copy_from_slice(&v);
        Embedding::from_raw(full).expect("non-zero embedding")
    }

    fn seg(start_ms: u64, end_ms: u64, speaker_idx: u32) -> DiarSegment {
        DiarSegment {
            start_ms,
            end_ms,
            speaker_idx,
        }
    }

    fn voices(segments: Vec<DiarSegment>) -> Vec<u32> {
        crate::meeting::speakers::diarize::voices(&segments)
    }

    #[test]
    fn tier1_merges_high_cosine_oscillating_oversplit_with_brief_phantom_overlap() {
        // One voice split in two slots: cos ~0.92, a brief 5% phantom overlap at the
        // transition, 3 alternations.
        let segs = vec![
            seg(0, 10_000, 0),
            seg(11_000, 31_000, 1),
            seg(30_000, 50_000, 4), // 1 s overlap / 20 s = 5%
            seg(51_000, 61_000, 1),
            seg(62_000, 72_000, 4),
        ];
        let mut embs = BTreeMap::new();
        embs.insert(0, (unit_emb([1.0, 0.0, 0.0, 0.0]), 10_000));
        embs.insert(1, (unit_emb([0.0, 1.0, 0.0, 0.0]), 30_000));
        embs.insert(4, (unit_emb([0.0, 0.92, 0.39, 0.0]), 30_000)); // cos = 0.92

        assert_eq!(voices(consolidate_with_embeddings(segs, &embs)), [0, 1]);
    }

    #[test]
    fn tier2_merges_disjoint_chunk_drift_oversplit() {
        // One voice that changed slot at a changepoint: cos ~0.78, no overlap,
        // 1 alternation.
        let segs = vec![
            seg(0, 30_000, 0),
            seg(31_000, 60_000, 1),
            seg(680_000, 710_000, 5),
        ];
        let mut embs = BTreeMap::new();
        embs.insert(0, (unit_emb([1.0, 0.0, 0.0, 0.0]), 30_000));
        embs.insert(1, (unit_emb([0.0, 1.0, 0.0, 0.0]), 29_000));
        embs.insert(5, (unit_emb([0.0, 0.78, 0.625, 0.0]), 30_000)); // cos = 0.78

        assert_eq!(voices(consolidate_with_embeddings(segs, &embs)).len(), 2);
    }

    #[test]
    fn never_merges_interleaved_similar_coworkers_with_real_overlap() {
        // Two distinct people with similar voices (cos 0.64, interleaved, real overlap).
        let segs = vec![
            seg(0, 10_000, 0),
            seg(9_500, 20_000, 3),
            seg(20_500, 30_000, 0),
            seg(29_500, 40_000, 3),
            seg(40_500, 50_000, 0),
            seg(49_500, 60_000, 3),
        ];
        let mut embs = BTreeMap::new();
        embs.insert(0, (unit_emb([1.0, 0.0, 0.0, 0.0]), 30_000));
        embs.insert(3, (unit_emb([0.76, 0.65, 0.0, 0.0]), 30_000)); // even at 0.76, interleaved + overlap blocks merge!

        assert_eq!(voices(consolidate_with_embeddings(segs, &embs)), [0, 3]);
    }
}

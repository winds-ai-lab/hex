//! Labs › Tell meeting speakers apart: the part of a meeting's final pass that
//! tells the remote voices apart, recognizes saved ones (Labs › Remember
//! meeting speakers), and separates people who talk over each other.
//!
//! A transcript never depends on it: whatever it can't do leaves the lines as
//! they were, with a [`SpeakerNote`] saying why. Only quitting fails the pass,
//! so that the next launch does it whole. Neither names nor embeddings are
//! ever logged.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, TryLockError};
use std::time::Duration;

use color_eyre::eyre::{Result, bail};
use serde::{Deserialize, Serialize};

use super::campplus::{CampPlus, Embedding};
use super::diarize::{
    ClusterLabel, DiarSegment, diarize_wav, embed_spans, label_pieces, link_clusters_to_ring_names,
    solo_spans_for_speaker, split_by_cluster, voices,
};
use super::voiceprint_store::{MatchDecision, MatchThresholds, VoiceprintStore};
use super::voiceprints::wav::WavSpanReader;
use super::{SpeakerId, consolidate, model, overlap, own_voice};
use crate::desktop::process_exit::quitting;
use crate::meeting::entry::WordTiming;
use crate::meeting::{MeetingManifest, TranscriptEntry, recovery};

const SOLO_GUARD_MS: u64 = 200;
const SOLO_MIN_SPAN_MS: u64 = 1_100;
/// Enough of a voice's longest turns to know it by.
const SOLO_MAX_CHUNKS: usize = 8;
const DICTATION_WAIT: Duration = Duration::from_secs(30);

/// What kept a meeting's speakers from being told apart, or from being sure.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakerNote {
    /// Some of the lab's models were still downloading.
    #[serde(alias = "overlap_model_missing")]
    ModelMissing,
    /// Telling voices apart failed.
    Failed,
    /// Hex stopped twice while working on this meeting, so it was left out.
    Skipped,
    /// The call had at least as many voices as Hex can tell apart: one speaker
    /// may be several people.
    TooManyVoices,
}

impl SpeakerNote {
    #[cfg(test)]
    pub const ALL: [Self; 4] = [
        Self::ModelMissing,
        Self::Failed,
        Self::Skipped,
        Self::TooManyVoices,
    ];

    /// What the person reads above the speakers.
    pub fn message(self) -> &'static str {
        match self {
            Self::ModelMissing => {
                "Speakers may not be fully told apart: some speaker models were still downloading"
            }
            Self::Failed => "Speakers not told apart: something went wrong",
            Self::Skipped => {
                "Speakers not told apart: Hex stopped twice while working on this meeting"
            }
            Self::TooManyVoices => {
                "This call had as many voices as Hex can tell apart, or more. One speaker may be several people, so their voices aren't saved."
            }
        }
    }
}

/// One meeting at a time: each pass holds its whole recording in memory.
static PASS: Mutex<()> = Mutex::new(());

/// Tells the remote speakers of `directory`'s recording apart when the lab is
/// on. `entry_words` are each line's word timings. Fails only when Hex quits.
pub(in crate::meeting) fn finalize_diarization(
    directory: &Path,
    manifest: &mut MeetingManifest,
    entries: Vec<TranscriptEntry>,
    entry_words: &[Vec<WordTiming>],
) -> Result<Vec<TranscriptEntry>> {
    manifest.speaker_note = None;
    let system_wav = directory.join(&manifest.system.file);
    if !crate::labs::meeting_diarization()
        || entries.is_empty()
        || manifest.system.samples == 0
        || !system_wav.is_file()
    {
        return Ok(entries);
    }
    if recovery::last_attempt(directory) {
        tracing::warn!(meeting = %manifest.id, "meeting diarization skipped on the last recovery attempt");
        manifest.speaker_note = Some(SpeakerNote::Skipped);
        return Ok(entries);
    }
    let Some(model) = model::diarization_model_path() else {
        tracing::info!(meeting = %manifest.id, "meeting diarization skipped: its model is not installed");
        manifest.speaker_note = Some(SpeakerNote::ModelMissing);
        return Ok(entries);
    };
    let _pass = my_turn()?;
    crate::transcription::background_priority::deprioritize_background_thread();
    wait_for_dictation();

    let cancel = transcribe_cpp::CancelToken::new();
    let diarized = until_quitting(&cancel, || diarize_wav(&model, &system_wav, &cancel));
    stop_if_quitting()?;
    let (segments, max_voices) = match diarized {
        Ok(diarized) => diarized,
        Err(error) => {
            tracing::warn!(meeting = %manifest.id, %error, "meeting diarization failed");
            manifest.speaker_note = Some(SpeakerNote::Failed);
            return Ok(entries);
        }
    };
    if segments.is_empty() {
        return Ok(entries);
    }
    let camp = model::installed_or_kick_background().and_then(|path| {
        CampPlus::from_path(&path)
            .inspect_err(
                |error| tracing::warn!(meeting = %manifest.id, %error, "could not load the voice model"),
            )
            .ok()
    });
    if camp.is_none() {
        manifest.speaker_note = Some(SpeakerNote::ModelMissing);
    }

    let store = crate::labs::persistent_voiceprints()
        .then(VoiceprintStore::default_path)
        .and_then(Result::ok);
    let mut told = tell_apart(
        &system_wav,
        manifest,
        entries,
        entry_words,
        segments,
        max_voices,
        camp.as_ref(),
        store.as_deref(),
    );
    stop_if_quitting()?;
    let overlaps = recover_overlaps(&system_wav, manifest, &mut told);
    stop_if_quitting()?;

    tracing::info!(
        meeting = %manifest.id,
        segments = told.segments.len(),
        speakers = told.cluster_to_id.len(),
        own_words = told.own_words,
        auto_assigned = told.auto_assigned,
        suggested = told.suggested,
        overlaps_separated = overlaps,
        "meeting acoustic diarization finished"
    );
    Ok(told.entries)
}

fn stop_if_quitting() -> Result<()> {
    if quitting() {
        bail!("Hex quit while telling the speakers apart");
    }
    Ok(())
}

fn my_turn() -> Result<std::sync::MutexGuard<'static, ()>> {
    loop {
        match PASS.try_lock() {
            Ok(pass) => return Ok(pass),
            Err(TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
            Err(TryLockError::WouldBlock) => {}
        }
        stop_if_quitting()?;
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Lets a dictation under way finish before this takes the processor.
fn wait_for_dictation() {
    let started = std::time::Instant::now();
    while crate::transcription::engine::dictation_busy()
        && started.elapsed() < DICTATION_WAIT
        && !quitting()
    {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs `work`, which may take minutes on a long meeting, cancelling it
/// through `cancel` when Hex quits.
pub(super) fn until_quitting<R>(
    cancel: &transcribe_cpp::CancelToken,
    work: impl FnOnce() -> R,
) -> R {
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !finished.load(Ordering::Acquire) {
                if quitting() {
                    cancel.cancel();
                    return;
                }
                std::thread::park_timeout(Duration::from_millis(200));
            }
        });
        let done = work();
        finished.store(true, Ordering::Release);
        done
    })
}

/// A transcript whose remote lines have their speakers.
struct ToldApart {
    entries: Vec<TranscriptEntry>,
    entry_words: Vec<Vec<WordTiming>>,
    segments: Vec<DiarSegment>,
    cluster_to_id: HashMap<u32, SpeakerId>,
    solo_embeddings: HashMap<u32, Embedding>,
    own_words: usize,
    auto_assigned: usize,
    suggested: usize,
}

#[allow(clippy::too_many_arguments)]
fn tell_apart(
    system_wav: &Path,
    manifest: &mut MeetingManifest,
    entries: Vec<TranscriptEntry>,
    entry_words: &[Vec<WordTiming>],
    segments: Vec<DiarSegment>,
    max_voices: usize,
    camp: Option<&CampPlus>,
    store: Option<&Path>,
) -> ToldApart {
    let mut voiceprints = embed_voices(system_wav, &segments, camp);
    let before = voices(&segments).len();
    let mut segments = consolidate::consolidate_with_embeddings(segments, &voiceprints);
    if voices(&segments).len() < before {
        voiceprints = embed_voices(system_wav, &segments, camp);
    }
    let crowded = max_voices > 0 && voices(&segments).len() >= max_voices;
    if crowded {
        manifest.speaker_note = Some(SpeakerNote::TooManyVoices);
    }
    let named = link_clusters_to_ring_names(&entries, &manifest.speakers, &segments);
    let mut pieces = split_by_cluster(entries, entry_words, &segments);

    let own_words = own_voice::remove(&mut pieces, &mut segments);
    let remaining = voices(&segments);
    let unnamed: BTreeMap<u32, (Embedding, u64)> = voiceprints
        .iter()
        .filter(|(cluster, _)| remaining.contains(cluster) && !named.contains_key(cluster))
        .map(|(cluster, voice)| (*cluster, voice.clone()))
        .collect();
    let solo_embeddings: HashMap<u32, Embedding> = voiceprints
        .into_iter()
        .map(|(cluster, (embedding, _))| (cluster, embedding))
        .collect();

    let mut labels: HashMap<u32, ClusterLabel> = named
        .into_iter()
        .map(|(cluster, id)| (cluster, ClusterLabel::Known(id)))
        .collect();
    let (mut auto_assigned, mut suggested) = (0, 0);
    if let Some(store) = store {
        match recognize(store, &unnamed, crowded) {
            Ok(decisions) => {
                for (cluster, decision) in decisions {
                    let label = match decision {
                        MatchDecision::AutoAssign { name, .. } => {
                            auto_assigned += 1;
                            ClusterLabel::Voiceprint(name)
                        }
                        MatchDecision::Suggest(candidates) => {
                            suggested += 1;
                            ClusterLabel::Suggested(candidates)
                        }
                        MatchDecision::Unknown => continue,
                    };
                    labels.insert(cluster, label);
                }
            }
            Err(error) => {
                tracing::warn!(meeting = %manifest.id, %error, "could not use the saved voices");
            }
        }
    }

    let (entries, entry_words, cluster_to_id) =
        label_pieces(pieces, &segments, &mut manifest.speakers, labels);
    ToldApart {
        entries,
        entry_words,
        segments,
        cluster_to_id,
        solo_embeddings,
        own_words,
        auto_assigned,
        suggested,
    }
}

/// Each voice's fingerprint from its longest turns alone, with the speech
/// behind it.
fn embed_voices(
    system_wav: &Path,
    segments: &[DiarSegment],
    camp: Option<&CampPlus>,
) -> BTreeMap<u32, (Embedding, u64)> {
    let (Some(camp), Some(mut reader)) = (camp, WavSpanReader::open(system_wav)) else {
        return BTreeMap::new();
    };
    voices(segments)
        .into_iter()
        .filter_map(|cluster| {
            let spans = solo_spans_for_speaker(segments, cluster, SOLO_GUARD_MS, SOLO_MIN_SPAN_MS);
            Some((
                cluster,
                embed_spans(&mut reader, camp, &spans, SOLO_MAX_CHUNKS)?,
            ))
        })
        .collect()
}

/// Matches the meeting's unnamed voices with the saved ones. In a `crowded`
/// call, where one voice may be two people, saved voices are only suggested.
fn recognize(
    store: &Path,
    unnamed: &BTreeMap<u32, (Embedding, u64)>,
    crowded: bool,
) -> Result<HashMap<u32, MatchDecision>> {
    if unnamed.is_empty() {
        return Ok(HashMap::new());
    }
    let thresholds = MatchThresholds {
        allow_auto_assign: !crowded,
        ..MatchThresholds::default()
    };
    Ok(VoiceprintStore::open(store)?.match_meeting_clusters(unnamed, thresholds))
}

/// Hears what each person said while others talked too. Returns how many
/// overlaps changed the transcript.
fn recover_overlaps(
    system_wav: &Path,
    manifest: &mut MeetingManifest,
    told: &mut ToldApart,
) -> usize {
    let Some(path) = model::overlap_model_path() else {
        manifest
            .speaker_note
            .get_or_insert(SpeakerNote::ModelMissing);
        return 0;
    };
    overlap::recover(
        &path,
        system_wav,
        &told.segments,
        &told.cluster_to_id,
        &mut told.entries,
        &mut told.entry_words,
    )
    .inspect_err(|error| tracing::warn!(meeting = %manifest.id, %error, "overlap recovery failed"))
    .unwrap_or(0)
}

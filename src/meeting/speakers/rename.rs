//! Naming a finished meeting's remote speakers, and with Labs › Remember
//! meeting speakers, learning their voices for later meetings.

use std::path::Path;
use std::sync::Mutex;

use color_eyre::eyre::{Result, bail, eyre};
use serde::{Deserialize, Serialize};

use super::campplus::{CampPlus, Embedding};
use super::diarize::embed_spans;
use super::finalize::SpeakerNote;
use super::voiceprint_store::{EnrollOutcome, Voice, VoiceprintStore};
use super::voiceprints::wav::WavSpanReader;
use super::{NameSource, SpeakerId, SpeakerName, Speakers};
use crate::meeting::notes::InProgress;
use crate::meeting::{
    FINAL_PENDING_FILE, MeetingManifest, MeetingSource, MeetingStatus, TranscriptEntry,
    final_transcript_exists, meeting_is_active, notes, notes_file, publish_transcript_files,
    read_manifest, read_ndjson, write_manifest,
};

/// Turns a saved voice is taken from. Many, so that someone who only gives
/// short answers can still be learned.
const ENROLL_CHUNKS: usize = 24;
const ENROLL_GUARD_MS: u64 = 150;
const ENROLL_MIN_SPAN_MS: u64 = 1_200;

/// Why a named speaker's voice was not saved for later meetings.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceNote {
    /// They said too little on their own.
    TooLittleSpeech,
    /// The voice saved under that name sounds like someone else.
    SoundsDifferent,
    /// The recording is gone.
    NoRecording,
}

impl VoiceNote {
    #[cfg(test)]
    pub const ALL: [Self; 3] = [
        Self::TooLittleSpeech,
        Self::SoundsDifferent,
        Self::NoRecording,
    ];

    /// What the person reads beside the speaker.
    pub fn message(self) -> &'static str {
        match self {
            Self::TooLittleSpeech => "Voice not saved: too little clear speech",
            Self::SoundsDifferent => {
                "Voice not saved: it sounds different from the one saved under this name"
            }
            Self::NoRecording => "Voice not saved: the recording is gone",
        }
    }
}

/// What naming a speaker did for later meetings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Learned {
    Saved,
    NotSaved(VoiceNote),
    /// Named again meanwhile, or in a call whose speakers may each be several
    /// people ([`SpeakerNote::TooManyVoices`]).
    LeftAlone,
}

/// A speaker just named.
pub(super) struct Renamed {
    pub id: SpeakerId,
    pub name: SpeakerName,
}

/// The meeting folder's manifest, once no other work holds it and its final
/// transcript is published. Keep the claim while changing the folder.
pub(super) fn finished(directory: &Path) -> Result<(InProgress, MeetingManifest)> {
    let id = directory
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let claim = InProgress::claim(id)
        .ok_or_else(|| eyre!("Wait for the notes to finish before naming speakers"))?;
    let manifest = read_manifest(directory)?;
    match meeting_is_active(directory) {
        Some(false) => {}
        Some(true) => bail!("Wait for the meeting to finish before naming speakers"),
        None => bail!("Hex is still working on this meeting"),
    }
    if directory.join(FINAL_PENDING_FILE).exists() {
        bail!("Wait for its final transcript before naming speakers");
    }
    if manifest.status != MeetingStatus::Complete || !final_transcript_exists(directory) {
        bail!("Only a finished transcript can have its speakers named");
    }
    Ok((claim, manifest))
}

/// Names `speaker` (an id such as `s1`, or what they are called now) in the
/// manifest, the transcript files, and the exported Markdown.
pub(super) fn rename(directory: &Path, speaker: &str, name: &str) -> Result<Renamed> {
    let name = SpeakerName::parse(name).ok_or_else(|| eyre!("That can't be a speaker's name"))?;
    let (_claim, mut manifest) = finished(directory)?;
    let id = manifest
        .speakers
        .find_id(speaker)
        .ok_or_else(|| eyre!("This meeting has no speaker \"{speaker}\""))?;
    manifest
        .speakers
        .rename(&id, name.clone())
        .ok_or_else(|| eyre!("This meeting has no speaker \"{speaker}\""))?;
    let entries = read_ndjson::<TranscriptEntry>(&directory.join("transcript.ndjson"))?;
    publish_transcript_files(directory, &manifest, &entries)?;
    let exported = manifest
        .export_path
        .as_ref()
        .is_some_and(|path| path.exists());
    match notes::rewrite_export_transcript(&mut manifest, &entries) {
        Ok(true) if exported => manifest.export_error = None,
        Ok(true) => {}
        Ok(false) => {
            manifest.export_error =
                Some("You changed the exported file, so it keeps the old speaker names".into());
        }
        Err(error) => {
            tracing::warn!(%error, meeting = manifest.id, "could not update meeting Markdown");
            manifest.export_error = Some(error.to_string());
        }
    }
    notes_file::refresh(&mut manifest);
    write_manifest(directory, &manifest)?;
    Ok(Renamed { id, name })
}

/// The speaker's name as it is, to save their voice for after all.
pub(super) fn named(directory: &Path, speaker: &str) -> Result<Renamed> {
    let manifest = read_manifest(directory)?;
    let row = manifest
        .speakers
        .find_id(speaker)
        .and_then(|id| manifest.speakers.rows().iter().find(|row| row.id == id))
        .filter(|row| row.from == NameSource::User)
        .ok_or_else(|| eyre!("This meeting has no named speaker \"{speaker}\""))?;
    Ok(Renamed {
        id: row.id.clone(),
        name: row.name.clone(),
    })
}

/// Saves a just-named speaker's voice to `store`, or notes on their row why
/// not. `force` saves one that sounds unlike the voice already under the name.
/// It reads the recording, so it belongs off the window's thread.
pub(super) fn learn_voice(
    directory: &Path,
    speaker: &Renamed,
    store: &Path,
    camp: &CampPlus,
    force: bool,
) -> Result<Learned> {
    let manifest = read_manifest(directory)?;
    if manifest.speaker_note == Some(SpeakerNote::TooManyVoices) {
        return Ok(Learned::LeftAlone);
    }
    let entries = read_ndjson::<TranscriptEntry>(&directory.join("transcript.ndjson"))?;
    let spans = clean_solo_spans(&entries, &speaker.id);
    let voice: Option<(Embedding, u64)> =
        match WavSpanReader::open(&directory.join(&manifest.system.file)) {
            Some(mut reader) => embed_spans(&mut reader, camp, &spans, ENROLL_CHUNKS),
            None => {
                return noted(
                    directory,
                    speaker,
                    Learned::NotSaved(VoiceNote::NoRecording),
                );
            }
        };
    let learned = VoiceprintStore::with_locked_mut(store, |store| {
        // Named again meanwhile: that name's turn comes.
        if read_manifest(directory)?.speakers.name(&speaker.id) != Some(&speaker.name) {
            return Ok(Learned::LeftAlone);
        }
        let row = speaker.id.to_string();
        let outcome = match &voice {
            Some((embedding, speech_ms)) => store.learn(
                &speaker.name,
                &Voice {
                    meeting_id: &manifest.id,
                    speaker: &row,
                    embedding,
                    speech_ms: *speech_ms,
                },
                crate::desktop::events::now_ms(),
                force,
            ),
            None => {
                store.retract(&manifest.id, &row);
                EnrollOutcome::TooLittleSpeech
            }
        };
        store.save()?;
        Ok(match outcome {
            EnrollOutcome::Enrolled => Learned::Saved,
            EnrollOutcome::TooLittleSpeech => Learned::NotSaved(VoiceNote::TooLittleSpeech),
            EnrollOutcome::SoundsDifferent => Learned::NotSaved(VoiceNote::SoundsDifferent),
        })
    })?;
    noted(directory, speaker, learned)
}

/// Writes on the speaker's row why their voice was not saved, if it wasn't.
fn noted(directory: &Path, speaker: &Renamed, learned: Learned) -> Result<Learned> {
    let note = match learned {
        Learned::Saved => None,
        Learned::NotSaved(note) => Some(note),
        Learned::LeftAlone => return Ok(learned),
    };
    let (_claim, mut manifest) = finished(directory)?;
    if manifest.speakers.name(&speaker.id) == Some(&speaker.name)
        && manifest.speakers.set_voice_note(&speaker.id, note)
    {
        write_manifest(directory, &manifest)?;
    }
    Ok(learned)
}

/// Where `speaker` talks alone: their lines, without the parts near anyone
/// else's, and none marked as overlapping.
fn clean_solo_spans(entries: &[TranscriptEntry], speaker: &SpeakerId) -> Vec<(u64, u64)> {
    let remote = || {
        entries
            .iter()
            .filter(|entry| entry.source == MeetingSource::System)
    };
    let theirs = |entry: &&TranscriptEntry| {
        entry.speaker.as_ref() == Some(speaker) && entry.quality.is_none()
    };
    let others: Vec<(u64, u64)> = remote()
        .filter(|entry| !theirs(entry))
        .map(|entry| {
            (
                entry.start_ms.saturating_sub(ENROLL_GUARD_MS),
                entry.end_ms + ENROLL_GUARD_MS,
            )
        })
        .collect();
    let mut clean = Vec::new();
    for entry in remote().filter(theirs) {
        let mut spans = vec![(entry.start_ms, entry.end_ms)];
        for &(from, to) in &others {
            spans = spans
                .into_iter()
                .flat_map(|(start, end)| {
                    if to <= start || from >= end {
                        vec![(start, end)]
                    } else {
                        vec![(start, from), (to, end)]
                    }
                })
                .filter(|(start, end)| end > start)
                .collect();
        }
        clean.extend(
            spans
                .into_iter()
                .filter(|(start, end)| end - start >= ENROLL_MIN_SPAN_MS),
        );
    }
    clean
}

/// Names a speaker from the Meetings pane, then learns their voice on its own
/// thread when Labs › Remember meeting speakers is on.
pub(in crate::meeting) fn rename_from_app(
    directory: &Path,
    speaker: &str,
    name: &str,
) -> Result<()> {
    let renamed = rename(directory, speaker, name)?;
    learn_in_background(directory, renamed, false);
    Ok(())
}

/// Saves a named speaker's voice although it sounds unlike the one already
/// saved under that name.
pub(in crate::meeting) fn save_voice_from_app(directory: &Path, speaker: &str) -> Result<()> {
    learn_in_background(directory, named(directory, speaker)?, true);
    Ok(())
}

fn learn_in_background(directory: &Path, speaker: Renamed, force: bool) {
    /// One at a time: each loads the voice model.
    static LEARNING: Mutex<()> = Mutex::new(());
    if !crate::labs::persistent_voiceprints() {
        return;
    }
    let directory = directory.to_path_buf();
    let started = std::thread::Builder::new()
        .name("speaker-voice".into())
        .spawn(move || {
            crate::transcription::background_priority::deprioritize_background_thread();
            let _one = LEARNING.lock().unwrap_or_else(|error| error.into_inner());
            if let Err(error) = learn_with_installed_model(&directory, &speaker, force) {
                tracing::warn!(%error, "could not save a speaker's voice");
            }
        });
    if let Err(error) = started {
        tracing::warn!(%error, "could not start saving a speaker's voice");
    }
}

/// [`learn_voice`] into the default store with the installed voice model.
pub(super) fn learn_with_installed_model(
    directory: &Path,
    speaker: &Renamed,
    force: bool,
) -> Result<Learned> {
    let model = super::model::installed_or_kick_background()
        .ok_or_else(|| eyre!("the voice model isn't installed yet"))?;
    let camp = CampPlus::from_path(&model).map_err(|error| eyre!("{error}"))?;
    learn_voice(
        directory,
        speaker,
        &VoiceprintStore::default_path()?,
        &camp,
        force,
    )
}

/// Deletes `name`'s saved voice, and takes the name off the suggestions of
/// saved meetings. True when a voice was saved under it.
pub(super) fn forget(root: &Path, store: &Path, name: &str) -> Result<bool> {
    let forgotten = VoiceprintStore::with_locked_mut(store, |store| {
        let forgotten = store.forget_person(name);
        if forgotten {
            store.save()?;
        }
        Ok(forgotten)
    })?;
    clear_suggestions(root, |speakers| speakers.forget_suggestion(name));
    Ok(forgotten)
}

/// Deletes every saved voice and every suggestion made from them.
pub(super) fn wipe(root: &Path, store: &Path) -> Result<()> {
    VoiceprintStore::with_locked_mut(store, VoiceprintStore::wipe_all)?;
    clear_suggestions(root, Speakers::forget_suggestions);
    Ok(())
}

/// Applies `clear`, which says whether it changed a table, to each finished
/// meeting's speakers.
fn clear_suggestions(root: &Path, clear: impl Fn(&mut Speakers) -> bool) {
    let Ok(meetings) = std::fs::read_dir(root) else {
        return;
    };
    for directory in meetings.flatten().map(|meeting| meeting.path()) {
        let suggested =
            read_manifest(&directory).is_ok_and(|mut manifest| clear(&mut manifest.speakers));
        if !suggested {
            continue;
        }
        let cleared = finished(&directory).and_then(|(_claim, mut manifest)| {
            clear(&mut manifest.speakers);
            write_manifest(&directory, &manifest)
        });
        if let Err(error) = cleared {
            tracing::warn!(%error, "could not clear a meeting's speaker suggestions");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting::entry::TranscriptQuality;

    #[test]
    fn a_voice_is_learned_only_where_it_speaks_alone() {
        let mut speakers = Speakers::default();
        let alice = speakers.add(SpeakerName::parse("Alice").unwrap(), NameSource::Diarizer);
        let bob = speakers.add(SpeakerName::parse("Bob").unwrap(), NameSource::Diarizer);
        let line = |speaker: &SpeakerId, start_ms, end_ms, quality| TranscriptEntry {
            speaker: Some(speaker.clone()),
            quality,
            ..TranscriptEntry::new(MeetingSource::System, start_ms, end_ms, "words")
        };
        let overlap = Some(TranscriptQuality::Overlap);
        let entries = [
            line(&alice, 1_000, 10_000, None),
            line(&bob, 4_000, 5_500, overlap),
            line(&alice, 12_000, 15_000, overlap),
        ];
        assert_eq!(
            clean_solo_spans(&entries, &alice),
            [(1_000, 3_850), (5_650, 10_000)]
        );
    }

    fn temp_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("hex-speakers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    /// A finished meeting with one remote speaker, a summary, and an export.
    fn finished_meeting(root: &Path, id: &str) -> std::path::PathBuf {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/meetings/1790000000000-1001");
        let directory = root.join(id);
        std::fs::create_dir_all(&directory).unwrap();
        for file in ["manifest.json", "transcript.ndjson", "transcript.md"] {
            std::fs::copy(source.join(file), directory.join(file)).unwrap();
        }
        let mut manifest = read_manifest(&directory).unwrap();
        manifest.id = id.into();
        manifest.notes = Some(
            serde_json::from_value(serde_json::json!({
                "title": manifest.title, "summary": "We ship on Thursday.",
                "generated_at_ms": manifest.created_at_ms,
            }))
            .unwrap(),
        );
        let suggestion = |name: &str, confidence| super::super::SuggestedSpeaker {
            name: SpeakerName::parse(name).unwrap(),
            confidence,
        };
        let speaker = manifest.speakers.add_suggested(
            SpeakerName::parse("Speaker 1").unwrap(),
            NameSource::Diarizer,
            vec![suggestion("Alice", 0.7), suggestion("Bob", 0.6)],
        );
        let mut entries: Vec<TranscriptEntry> =
            read_ndjson(&directory.join("transcript.ndjson")).unwrap();
        for entry in &mut entries {
            if entry.source == MeetingSource::System {
                entry.speaker = Some(speaker.clone());
            }
        }
        publish_transcript_files(&directory, &manifest, &entries).unwrap();
        let export = root.join(format!("{id}.md"));
        std::fs::write(&export, "").unwrap();
        manifest.export_sha256 = crate::meeting::file_sha256(&export);
        manifest.export_path = Some(export);
        notes::rewrite_export_transcript(&mut manifest, &entries).unwrap();
        write_manifest(&directory, &manifest).unwrap();
        directory
    }

    #[test]
    fn naming_a_speaker_updates_the_export_and_keeps_its_summary() {
        let root = temp_root("export");
        let directory = finished_meeting(&root, "1790000000200-3001");
        let export = root.join("1790000000200-3001.md");
        assert!(
            std::fs::read_to_string(&export)
                .unwrap()
                .contains("Speaker 1")
        );

        rename(&directory, "Speaker 1", "  Carol ").unwrap();
        let markdown = std::fs::read_to_string(&export).unwrap();
        assert!(markdown.contains("Carol") && !markdown.contains("Speaker 1"));
        assert!(markdown.contains("We ship on Thursday."));
        let manifest = read_manifest(&directory).unwrap();
        assert_eq!(manifest.export_error, None);
        let row = &manifest.speakers.rows()[0];
        assert_eq!((row.name.as_str(), row.from), ("Carol", NameSource::User));
        assert!(row.suggestions.is_empty());

        // A copy the user edited stays, and Hex says so.
        std::fs::write(&export, "my own notes").unwrap();
        rename(&directory, "s1", "Dana").unwrap();
        assert_eq!(std::fs::read_to_string(&export).unwrap(), "my own notes");
        assert!(read_manifest(&directory).unwrap().export_error.is_some());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_meeting_being_worked_on_keeps_its_speakers() {
        let root = temp_root("busy");
        let id = "1790000000200-3002";
        let directory = finished_meeting(&root, id);
        let notes = InProgress::claim(id).unwrap();
        assert!(rename(&directory, "s1", "Carol").is_err());
        drop(notes);
        std::fs::write(directory.join(FINAL_PENDING_FILE), b"").unwrap();
        assert!(rename(&directory, "s1", "Carol").is_err());
        std::fs::remove_file(directory.join(FINAL_PENDING_FILE)).unwrap();
        assert!(rename(&directory, "s1", "Carol").is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_forgotten_person_is_no_longer_suggested() {
        let root = temp_root("forget");
        let meetings = root.join("meetings");
        let directory = finished_meeting(&meetings, "1790000000200-3003");
        let store = root.join("voiceprints/bank.json");
        let suggested = || -> Vec<String> {
            read_manifest(&directory).unwrap().speakers.rows()[0]
                .suggestions
                .iter()
                .map(|s| s.name.as_str().to_owned())
                .collect()
        };
        assert!(!forget(&meetings, &store, "alice").unwrap());
        assert_eq!(suggested(), ["Bob"]);
        wipe(&meetings, &store).unwrap();
        assert!(suggested().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}

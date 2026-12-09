//! The final naming pass keeps each line's native word timings beside it when
//! a two-speaker handoff line is split, so acoustic diarization downstream
//! reads the same words the line shows.

use std::fs;

use super::name_transcript_timed_inner;
use crate::meeting::entry::WordTiming;
use crate::meeting::speakers::SpeakerName;
use crate::meeting::speakers::evidence::{self, Evidence, Participant, ParticipantKey};
use crate::meeting::{Labels, MeetingManifest, MeetingSource, TranscriptEntry};

/// Carol, who is recording, in a huddle with Alice and Bob.
const CAROL: u32 = 1;
const ALICE: u32 = 2;
const BOB: u32 = 3;
/// How often the reader looks.
const POLL: u64 = 500;

fn person(number: u32, name: &str, is_local: bool) -> Evidence {
    Evidence::Participant(Participant {
        key: ParticipantKey::numbered(number),
        name: SpeakerName::parse(name),
        is_local,
        at_ms: 0,
    })
}

/// Alice holds the floor from 1 s to 4.5 s as the app shows it, then Bob
/// from 5 s to 8.5 s.
fn handoff_looks() -> Vec<Evidence> {
    let mut evidence = vec![
        person(CAROL, "Carol", true),
        person(ALICE, "Alice", false),
        person(BOB, "Bob", false),
    ];
    evidence.extend((0..=9_000 / POLL).map(|look| Evidence::Floor {
        at_ms: look * POLL,
        holder: match look * POLL {
            1_000..=4_500 => Some(ParticipantKey::numbered(ALICE)),
            5_000..=8_500 => Some(ParticipantKey::numbered(BOB)),
            _ => None,
        },
        local_speaking: false,
        took_ms: 0,
    }));
    evidence
}

fn manifest() -> MeetingManifest {
    let track = |file: &str| {
        serde_json::json!({
            "file": file, "sample_rate": 16_000, "first_pts_us": null, "last_pts_us": null,
            "first_arrival_us": null, "samples": 0, "dropped_packets": 0,
        })
    };
    serde_json::from_value(serde_json::json!({
        "schema_version": 1, "id": "split-words", "title": "Slack huddle",
        "status": "transcribing", "created_at_ms": 0, "ended_at_ms": null,
        "duration_ms": null, "system": track("system.wav"),
        "microphone": track("microphone.wav"), "error": null,
    }))
    .unwrap()
}

fn word(start_ms: u64, end_ms: u64, text: &str) -> WordTiming {
    WordTiming {
        start_ms,
        end_ms,
        text: text.to_owned(),
    }
}

#[test]
fn a_split_handoff_keeps_every_lines_word_timings_beside_it() {
    let folder = std::env::temp_dir().join(format!(
        "hex-speaker-naming-split-words-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    evidence::append(&folder, &handoff_looks()).unwrap();
    let mut manifest = manifest();
    let handoff = vec![
        word(1_200, 1_800, "Yeah"),
        word(1_850, 2_500, "that"),
        word(2_550, 3_300, "makes"),
        word(3_350, 4_100, "sense,"),
        word(4_360, 4_900, "and"),
        word(4_950, 5_600, "I"),
        word(5_650, 6_400, "can"),
        word(6_450, 7_400, "ship"),
        word(7_450, 8_000, "Thursday."),
    ];
    let heard = vec![
        TranscriptEntry::new(
            MeetingSource::System,
            1_200,
            8_000,
            "Yeah that makes sense, and I can ship Thursday.",
        ),
        TranscriptEntry::new(MeetingSource::Microphone, 9_000, 10_000, "Great, thanks."),
    ];

    let (entries, aligned_words) = name_transcript_timed_inner(
        &folder,
        &mut manifest,
        heard,
        &[handoff, Vec::new()],
        true,
        None,
    );

    let labels = Labels::by_track(&manifest.speakers);
    let called: Vec<_> = entries
        .iter()
        .map(|entry| labels.of(entry).as_str())
        .collect();
    assert_eq!(called, ["Alice", "Bob", "You"]);
    assert_eq!(aligned_words.len(), entries.len());
    let spoken: Vec<Vec<&str>> = aligned_words
        .iter()
        .map(|words| words.iter().map(|word| word.text.as_str()).collect())
        .collect();
    assert_eq!(
        spoken,
        [
            vec!["Yeah", "that", "makes", "sense,"],
            vec!["and", "I", "can", "ship", "Thursday."],
            vec![],
        ]
    );
    for (entry, words) in entries.iter().zip(&aligned_words) {
        assert!(
            words
                .iter()
                .all(|word| word.start_ms >= entry.start_ms && word.end_ms <= entry.end_ms)
        );
    }
    fs::remove_dir_all(folder).unwrap();
}

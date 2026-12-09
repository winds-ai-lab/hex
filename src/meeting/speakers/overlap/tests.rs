use super::*;
use crate::meeting::speakers::{NameSource, SpeakerName, Speakers};

fn seg(start_ms: u64, end_ms: u64, speaker_idx: u32) -> DiarSegment {
    DiarSegment {
        start_ms,
        end_ms,
        speaker_idx,
    }
}

#[test]
fn stretches_pad_each_overlap_and_join_close_ones() {
    let segments = vec![
        seg(10_000, 20_000, 0),
        seg(14_000, 15_000, 1),
        seg(17_000, 17_500, 1),
        seg(60_000, 61_000, 0),
        seg(60_500, 60_600, 1),
    ];
    let found = stretches(&segments, 100_000);
    assert_eq!(found.len(), 1, "the 100 ms overlap is too short");
    assert_eq!(found[0].core, (14_000, 17_500));
    assert_eq!((found[0].start_ms, found[0].end_ms), (6_000, 25_500));
    assert_eq!(found[0].voices, vec![0, 1]);
}

#[test]
fn activity_is_the_share_of_each_frame_a_voice_talks() {
    let segments = vec![seg(0, 160, 0), seg(40, 80, 1)];
    let stretch = Stretch {
        start_ms: 0,
        end_ms: 160,
        core: (40, 80),
        voices: vec![0, 1],
    };
    let (rows, n) = activity(&segments, &stretch, 160 * 16);
    assert_eq!(n, 2);
    assert_eq!(rows, vec![1.0, 1.0, 0.5, 0.0]);
}

#[test]
fn a_lone_voice_gets_a_silent_second_row() {
    let stretch = Stretch {
        start_ms: 0,
        end_ms: 80,
        core: (0, 80),
        voices: vec![3],
    };
    let (rows, n) = activity(&[seg(0, 80, 3)], &stretch, 80 * 16);
    assert_eq!((n, rows), (2, vec![1.0, 0.0]));
}

#[test]
fn heard_words_join_the_speakers_lines_and_new_ones_are_marked() {
    let mut s = Speakers::default();
    let a = s.add(
        SpeakerName::parse("Speaker 1").unwrap(),
        NameSource::Diarizer,
    );
    let b = s.add(
        SpeakerName::parse("Speaker 2").unwrap(),
        NameSource::Diarizer,
    );
    let word = |start_ms, text: &str| WordTiming {
        start_ms,
        end_ms: start_ms + 300,
        text: text.into(),
    };
    let mut entries = vec![TranscriptEntry {
        speaker: Some(a.clone()),
        ..TranscriptEntry::new(
            MeetingSource::System,
            9_000,
            10_900,
            "We should update. Sounds",
        )
    }];
    let mut words = vec![vec![
        word(9_000, "We"),
        word(9_400, "should"),
        word(9_800, "update."),
        word(10_600, "Sounds"),
    ]];
    let heard = |speaker: &SpeakerId, start_ms, text: &str| Heard {
        speaker: speaker.clone(),
        start_ms,
        end_ms: start_ms + 300,
        text: text.into(),
        confidence: 0.9,
    };
    let overlap = Overlap {
        core: (10_400, 11_200),
        heard: vec![
            heard(&a, 9_000, "we"),
            heard(&a, 9_400, "should"),
            heard(&a, 9_800, "update"),
            heard(&b, 10_600, "sounds"),
            heard(&b, 11_000, "good"),
        ],
    };
    assert_eq!(apply(&mut entries, &mut words, &[overlap]), 1);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].text, "We should update.");
    assert_eq!(entries[0].speaker.as_ref(), Some(&a));
    assert_eq!(entries[1].text, "sounds good");
    assert_eq!(entries[1].speaker.as_ref(), Some(&b));
    assert_eq!(entries[1].quality, Some(TranscriptQuality::Overlap));
    assert_eq!(words[1].len(), 2);
}

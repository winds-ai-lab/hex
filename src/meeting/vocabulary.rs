//! The names a meeting already knows, its calendar guests and the speakers a
//! person or the call app named, which its chunks are transcribed with after
//! the saved vocabulary (`dictation::vocabulary::for_meeting`). Names are
//! personal: nothing here logs them.

use std::collections::HashSet;

use super::MeetingManifest;
use super::speakers::{NameSource, SpeakerName};

/// Most names one meeting adds, well inside the engine's 128-term budget that
/// saved terms fill first.
const MAX_TERMS: usize = 32;
/// Shortest single word biased on its own. Shorter first names ("Mark",
/// "May", "Will") are everyday words a transcript would wrongly capitalize.
const MIN_WORD_CHARS: usize = 5;

/// The meeting's names while Labs › Tell meeting speakers apart is on; empty
/// otherwise.
pub(super) fn terms(manifest: &MeetingManifest) -> Vec<String> {
    if !crate::labs::meeting_diarization() {
        return Vec::new();
    }
    terms_from_manifest(manifest)
}

/// Each known name in full, then its long words alone, once in any case.
fn terms_from_manifest(manifest: &MeetingManifest) -> Vec<String> {
    let guests = manifest
        .calendar
        .as_ref()
        .map(|calendar| calendar.attendees.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|attendee| guest_name(attendee));
    let speakers = manifest
        .speakers
        .rows()
        .iter()
        .filter(|row| !matches!(row.from, NameSource::Diarizer | NameSource::Unidentified))
        .map(|row| row.name.as_str().to_owned());
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    for raw in guests.chain(speakers) {
        let Some(name) = SpeakerName::parse(&raw) else {
            continue;
        };
        let name = name.as_str();
        if is_numbered_speaker(name) {
            continue;
        }
        let words = name.split_whitespace().filter(|word| is_long_word(word));
        let whole = name.contains(' ').then_some(name);
        for term in whole.into_iter().chain(words) {
            if terms.len() == MAX_TERMS {
                return terms;
            }
            if seen.insert(term.to_lowercase()) {
                terms.push(term.to_owned());
            }
        }
    }
    terms
}

/// A guest as listed, or the name an address spells (`ana.ruiz@` is "Ana
/// Ruiz"); `None` for an address that spells no full name (`jdoe@`, `sales@`).
fn guest_name(attendee: &str) -> Option<String> {
    let Some((local, _)) = attendee.split_once('@') else {
        return Some(attendee.to_owned());
    };
    let words: Vec<&str> = local.split(['.', '_', '-']).collect();
    let spelled = words.len() >= 2
        && words
            .iter()
            .all(|word| word.chars().count() >= 2 && word.chars().all(char::is_alphabetic));
    spelled.then(|| {
        words
            .iter()
            .map(|word| title_case(word))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn title_case(word: &str) -> String {
    let mut characters = word.chars();
    characters.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(characters.flat_map(char::to_lowercase))
            .collect()
    })
}

/// Hex's own `Speaker 2` labels, in any case.
fn is_numbered_speaker(name: &str) -> bool {
    name.split_once(' ').is_some_and(|(word, number)| {
        word.eq_ignore_ascii_case("speaker")
            && !number.is_empty()
            && number.chars().all(|digit| digit.is_ascii_digit())
    })
}

fn is_long_word(word: &str) -> bool {
    word.chars().count() >= MIN_WORD_CHARS && word.chars().all(char::is_alphabetic)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting::MeetingCalendar;

    fn manifest(attendees: &[&str], speakers: &[(&str, NameSource)]) -> MeetingManifest {
        let mut manifest: MeetingManifest = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "1",
            "title": "Weekly sync",
            "status": "complete",
            "created_at_ms": 1_760_000_000_000_u64,
            "ended_at_ms": null,
            "duration_ms": 60_000,
            "system": {"file": "system.wav", "samples": 0, "dropped_packets": 0},
            "microphone": {"file": "microphone.wav", "samples": 0, "dropped_packets": 0},
            "error": null
        }))
        .unwrap();
        manifest.calendar = Some(MeetingCalendar {
            title: "Weekly sync".into(),
            attendees: attendees.iter().map(|&name| name.into()).collect(),
        });
        for &(name, from) in speakers {
            manifest
                .speakers
                .add(SpeakerName::parse(name).unwrap(), from);
        }
        manifest
    }

    #[test]
    fn addresses_give_names_only_when_they_spell_one() {
        assert_eq!(
            guest_name("ana.ruiz@example.com").as_deref(),
            Some("Ana Ruiz")
        );
        assert_eq!(
            guest_name("CAROL_FERREIRA@example.com").as_deref(),
            Some("Carol Ferreira")
        );
        assert_eq!(
            guest_name("bob-lindqvist@example.com").as_deref(),
            Some("Bob Lindqvist")
        );
        for unnamed in [
            "jdoe@example.com",
            "sales@example.com",
            "j.doe@example.com",
            "alice.2@example.com",
            "a..b@example.com",
        ] {
            assert_eq!(guest_name(unnamed), None, "{unnamed}");
        }
        assert_eq!(guest_name("Alice Moreno").as_deref(), Some("Alice Moreno"));
    }

    #[test]
    fn hex_labels_and_diarizer_slots_are_not_names() {
        let manifest = manifest(
            &["Speaker 2", "speaker 12", "You", "  "],
            &[
                ("Speaker 3", NameSource::User),
                ("Alice Moreno", NameSource::Diarizer),
            ],
        );
        assert!(terms_from_manifest(&manifest).is_empty());
        assert!(!is_numbered_speaker("Speaker Bob"));
        assert!(!is_numbered_speaker("Speaker "));
    }

    #[test]
    fn full_names_come_with_their_long_words_once() {
        let manifest = manifest(
            &["Alice Moreno", "bob.lindqvist@example.com", "Mark", "Carol"],
            &[
                ("alice moreno", NameSource::Calendar),
                ("Carol Ferreira", NameSource::User),
                ("O'Brien Ito", NameSource::CallApp),
            ],
        );
        assert_eq!(
            terms_from_manifest(&manifest),
            [
                "Alice Moreno",
                "Alice",
                "Moreno",
                "Bob Lindqvist",
                "Lindqvist",
                "Carol",
                "Carol Ferreira",
                "Ferreira",
                "O'Brien Ito",
            ]
        );
    }

    #[test]
    fn a_meeting_adds_at_most_thirty_two_names() {
        let guests: Vec<String> = (0..40)
            .map(|index| {
                let letter = char::from(b'a' + index % 26);
                format!("Guest{letter}{} Person", index / 26)
            })
            .collect();
        let guests: Vec<&str> = guests.iter().map(String::as_str).collect();
        let terms = terms_from_manifest(&manifest(&guests, &[]));
        assert_eq!(terms.len(), MAX_TERMS);
        assert_eq!(terms[..3], ["Guesta0 Person", "Person", "Guestb0 Person"]);
    }
}

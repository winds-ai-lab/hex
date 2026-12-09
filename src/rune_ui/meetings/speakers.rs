//! The Speakers section inside a meeting's detail view: lists each remote
//! speaker identified by call-app rings, acoustic diarization, or voiceprints,
//! offers inline renaming, and shows 1-click confirmation buttons for any
//! ranked voiceprint suggestions.

use rune::{El, TextEdit, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, TextInput};

use super::{Meeting, SpeakerItem, Ui, ask, detail::body_heading};
use crate::desktop::i18n::{tr, tr_fill};
use crate::rune_ui::controls::{ButtonKind, DESCRIPTION, Paint, button};
use crate::rune_ui::list_detail as ld;
use crate::rune_ui::platform::MeetingRequest;

/// The Speakers section of a finished meeting that has speakers, or a note
/// about why it doesn't.
pub(super) fn section(ui: &Ui, p: Paint, meeting: &Meeting) -> El {
    let mut list = col().key("speaker-list").gap(4.0);
    for speaker in &meeting.speakers {
        let editing = ui.meetings.renaming_speaker.as_ref()
            == Some(&(meeting.id.clone(), speaker.id.clone()));
        list = list.child(if editing {
            editor(ui, p, speaker)
        } else {
            speaker_row(p, &meeting.id, speaker)
        });
    }
    col()
        .key("speakers")
        .gap(8.0)
        .child(body_heading(p, "speakers-label", tr("Speakers")))
        .children(
            meeting
                .speaker_note
                .map(|note| remark(p, "speaker-note", tr(note.message()))),
        )
        .child(list)
}

/// What the person should know about the speakers, or one of them.
fn remark(p: Paint, key: &str, copy: &str) -> El {
    text(copy)
        .key(key)
        .font(DESCRIPTION)
        .color(p.muted())
        .wrap()
}

fn speaker_row(p: Paint, meeting_id: &str, speaker: &SpeakerItem) -> El {
    let id_for_edit = meeting_id.to_owned();
    let sid_for_edit = speaker.id.clone();
    let current_name = speaker.name.clone();
    let mut line = row()
        .key(format!("speaker-{}", speaker.id))
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            text(speaker.name.clone())
                .key("name")
                .font(p.k.ty.body)
                .color(p.text()),
        )
        .child(ld::ghost_icon(
            p,
            &format!("rename-speaker-{}", speaker.id),
            ld::EDIT_ICON,
            tr("Rename speaker"),
            move |ui: &mut Ui, _| {
                start(ui, id_for_edit.clone(), sid_for_edit.clone(), &current_name)
            },
        ));

    // One-click voiceprint confirmation chips when Hex has suggestions for an
    // unnamed diarizer speaker (up to 3 ranked candidates).
    for (idx, candidate) in speaker.suggested.iter().take(3).enumerate() {
        let mid = meeting_id.to_owned();
        let sid = speaker.id.clone();
        let chosen = candidate.clone();
        let label = tr_fill("Confirm {}", candidate);
        line = line.child(
            Button::new(label)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |ui: &mut Ui| confirm(ui, mid.clone(), sid.clone(), chosen.clone()))
                .build(p.k)
                .key(format!("confirm-speaker-{}-{idx}", speaker.id)),
        );
    }

    let Some(note) = speaker.voice_note else {
        return line;
    };
    let mut why = col()
        .key(format!("voice-note-{}", speaker.id))
        .gap(4.0)
        .items_start()
        .child(remark(p, "copy", tr(note.message())));
    if note == crate::meeting::VoiceNote::SoundsDifferent {
        let mid = meeting_id.to_owned();
        let sid = speaker.id.clone();
        why = why.child(
            Button::new(tr("Save voice anyway"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |ui: &mut Ui| {
                    if let Some(speaker) = speaker_mut(ui, &mid, &sid) {
                        speaker.voice_note = None;
                    }
                    ask(
                        ui,
                        MeetingRequest::SaveSpeakerVoice {
                            id: mid.clone(),
                            speaker_id: sid.clone(),
                        },
                    );
                })
                .build(p.k)
                .key(format!("save-voice-{}", speaker.id)),
        );
    }
    col()
        .key(format!("named-speaker-{}", speaker.id))
        .child(line)
        .child(why)
}

fn editor(ui: &Ui, p: Paint, speaker: &SpeakerItem) -> El {
    row()
        .key(format!("speaker-{}", speaker.id))
        .gap(8.0)
        .center_y()
        .child(
            TextInput::new(&ui.meetings.speaker_name)
                .label(tr("Name"))
                .placeholder(speaker.name.clone())
                .width(Some(200.0))
                .on_edit(|ui: &mut Ui| &mut ui.meetings.speaker_name)
                .on_submit(|ui: &mut Ui, _| finish(ui))
                .build(p.k)
                .key("speaker-name-field"),
        )
        .child(
            button(
                p,
                "speaker-save",
                tr("Save"),
                ButtonKind::Secondary,
                |ui: &mut Ui, _| finish(ui),
            )
            .default_button(),
        )
        .child(button(
            p,
            "speaker-cancel",
            tr("Cancel"),
            ButtonKind::Secondary,
            |ui: &mut Ui, _| ui.meetings.renaming_speaker = None,
        ))
}

fn start(ui: &mut Ui, meeting_id: String, speaker_id: String, current_name: &str) {
    ui.meetings.renaming = None;
    ui.meetings.renaming_speaker = Some((meeting_id, speaker_id));
    ui.meetings.speaker_name = TextEdit::new(current_name.to_owned());
    ui.meetings.action_error = None;
}

fn finish(ui: &mut Ui) {
    let Some((id, speaker_id)) = ui.meetings.renaming_speaker.take() else {
        return;
    };
    let name = ui.meetings.speaker_name.text.trim().to_owned();
    if name.is_empty() {
        return;
    }
    apply_local(ui, &id, &speaker_id, &name);
    ask(
        ui,
        MeetingRequest::RenameSpeaker {
            id,
            speaker_id,
            name,
        },
    );
}

fn confirm(ui: &mut Ui, id: String, speaker_id: String, name: String) {
    ui.meetings.renaming_speaker = None;
    apply_local(ui, &id, &speaker_id, &name);
    ask(
        ui,
        MeetingRequest::RenameSpeaker {
            id,
            speaker_id,
            name,
        },
    );
}

fn apply_local(ui: &mut Ui, meeting_id: &str, speaker_id: &str, new_name: &str) {
    if let Some(row) = speaker_mut(ui, meeting_id, speaker_id) {
        row.name = new_name.to_owned();
        row.suggested.clear();
        row.voice_note = None;
    }
}

fn speaker_mut<'a>(
    ui: &'a mut Ui,
    meeting_id: &str,
    speaker_id: &str,
) -> Option<&'a mut SpeakerItem> {
    ui.meetings
        .meetings
        .iter_mut()
        .find(|meeting| meeting.id == meeting_id)?
        .speakers
        .iter_mut()
        .find(|speaker| speaker.id == speaker_id)
}

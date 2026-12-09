//! Recordings whose capture ended and whose final transcript is still being
//! made while the recorder moves on to the next meeting.
//!
//! A final pass can take minutes, and the next call often starts sooner. The
//! first thing the next meeting needs (an offer, a reminder, or a start) moves
//! the transcribing one here. It then finishes like a meeting recovered at
//! launch: saved and noted without a capsule of its own, since the recorder's
//! state belongs to the next one.
use std::sync::atomic::Ordering;
use std::sync::mpsc::SyncSender;

use color_eyre::eyre::eyre;

use super::{ActiveRecording, ControllerCommand, ControllerEvent, MeetingDetector, meeting};

#[derive(Default)]
pub(super) struct Finishing(Vec<ActiveRecording>);

impl Finishing {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Frees the recorder when all that is left of its meeting is the final
    /// pass. A meeting still capturing, or closing its sources, stays.
    pub(super) fn make_room(
        &mut self,
        recording: &mut Option<ActiveRecording>,
        events: &SyncSender<ControllerEvent>,
    ) {
        if capturing(recording.as_ref()) {
            return;
        }
        if let Some(active) = recording.take() {
            tracing::info!(
                meeting = active.id,
                "the last meeting finishes transcribing in the background"
            );
            self.0.push(active);
            let _ = events.send(ControllerEvent::Backgrounded);
        }
    }

    /// [`Self::make_room`] before a command that starts a recording.
    pub(super) fn make_room_for(
        &mut self,
        command: &ControllerCommand,
        recording: &mut Option<ActiveRecording>,
        detector: &MeetingDetector,
        enabled: bool,
        events: &SyncSender<ControllerEvent>,
    ) {
        let starts = enabled
            && match command {
                ControllerCommand::Record(_, offer) => {
                    offer.is_none() || *offer == detector.open_offer()
                }
                ControllerCommand::RecordMeeting { .. } => true,
                ControllerCommand::Toggle => crate::labs::meeting_shortcut(),
                _ => false,
            };
        if starts {
            self.make_room(recording, events);
        }
    }

    /// Publishes each meeting whose final pass ended.
    pub(super) fn poll(&mut self, events: &SyncSender<ControllerEvent>) {
        for index in (0..self.0.len()).rev() {
            // Nothing shows its updates, but the worker must never block on
            // the bounded channel.
            self.0[index].updates.try_iter().for_each(drop);
            if self.0[index].worker.is_finished() {
                finish(self.0.swap_remove(index), Some(events));
            }
        }
    }

    pub(super) fn join(self) {
        for active in self.0 {
            finish(active, None);
        }
    }
}

/// Whether the recorder still holds a meeting's audio, so nothing new starts.
pub(super) fn capturing(recording: Option<&ActiveRecording>) -> bool {
    recording.is_some_and(|active| !active.captured)
}

/// Joins a recorder outside the recorder's own state. `events` asks for the
/// notes a finished meeting gets; quitting has no time for them.
pub(super) fn finish(active: ActiveRecording, events: Option<&SyncSender<ControllerEvent>>) {
    // Disconnect before joining: the recorder may be blocked sending its
    // final update into this bounded channel.
    drop(active.updates);
    match active
        .worker
        .join()
        .unwrap_or_else(|_| Err(eyre!("meeting recorder panicked")))
    {
        Ok(manifest) if active.discard.load(Ordering::Relaxed) => {
            if let Err(error) = meeting::trash(&manifest.id) {
                tracing::warn!(%error, meeting = manifest.id, "could not move a discarded meeting to the Trash");
            }
        }
        Ok(manifest) => {
            let kept = meeting::keep_or_discard(&manifest);
            tracing::info!(
                meeting = manifest.id,
                kept,
                "a meeting finished in the background"
            );
            if kept
                && manifest.status == meeting::MeetingStatus::Complete
                && meeting::notes_wanted()
                && let Some(events) = events
            {
                super::start_notes(manifest.id, events);
            }
        }
        // The folder keeps the error, which the Meetings pane shows.
        Err(error) => {
            tracing::error!(%error, meeting = active.id, "a meeting failed in the background");
            crate::meeting::finished_events::failed(active.id);
        }
    }
}

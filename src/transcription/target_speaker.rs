//! A target-speaker Parakeet model (Pandemonium) that hears one stretch of
//! audio once per speaker, told who speaks when. It runs on the transcription
//! engine's thread, so dictation never waits behind more than one stretch.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use color_eyre::eyre::{Result, bail, eyre};

use super::background_priority::at_background_priority;
use super::engine::{TranscriptionEngine, dictation_busy};

pub(crate) struct TargetSpeakerModel {
    session: Arc<Mutex<transcribe_cpp::Session>>,
    cancel: transcribe_cpp::CancelToken,
}

/// A word with its confidence: the least sure of its tokens.
pub(crate) struct HeardWord {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub confidence: f32,
}

impl TargetSpeakerModel {
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let model = transcribe_cpp::Model::load(path)
            .map_err(|error| eyre!("could not load the overlap model: {error}"))?;
        let mut session = model
            .session()
            .map_err(|error| eyre!("could not start the overlap model: {error}"))?;
        // Only a target-speaker model takes who speaks when.
        session
            .set_speaker_activity(&[0.0, 0.0], 2)
            .map_err(|_| eyre!("{} is not an overlap model", path.display()))?;
        let cancel = transcribe_cpp::CancelToken::new();
        session.set_cancel_token(&cancel);
        Ok(Self {
            session: Arc::new(Mutex::new(session)),
            cancel,
        })
    }

    pub(crate) fn cancel_token(&self) -> &transcribe_cpp::CancelToken {
        &self.cancel
    }

    /// Each row's words, timed from the start of `pcm`. `activity` is
    /// row-major `[speaker][80 ms frame]`. Runs on the engine's thread after
    /// any dictation, or here when no engine holds a model.
    pub(crate) fn hear(
        &self,
        pcm: Vec<f32>,
        activity: Vec<f32>,
        rows: usize,
    ) -> Result<Vec<Vec<HeardWord>>> {
        loop {
            if crate::desktop::process_exit::quitting() {
                bail!("Hex quit while hearing overlaps");
            }
            let Some(engine) = TranscriptionEngine::shared() else {
                return hear(&self.session, &pcm, &activity, rows);
            };
            let (session, clip, speakers) =
                (Arc::clone(&self.session), pcm.clone(), activity.clone());
            let ran = engine.background(move |_| {
                at_background_priority(|| hear(&session, &clip, &speakers, rows))
            });
            match ran {
                Ok(Some(result)) => return result,
                Ok(None) if dictation_busy() => std::thread::sleep(Duration::from_millis(200)),
                Ok(None) | Err(_) => return hear(&self.session, &pcm, &activity, rows),
            }
        }
    }
}

fn hear(
    session: &Mutex<transcribe_cpp::Session>,
    pcm: &[f32],
    activity: &[f32],
    rows: usize,
) -> Result<Vec<Vec<HeardWord>>> {
    let mut session = session.lock().unwrap_or_else(PoisonError::into_inner);
    session
        .set_speaker_activity(activity, rows)
        .map_err(|error| eyre!("overlap model refused the speakers: {error}"))?;
    let options = transcribe_cpp::RunOptions {
        timestamps: transcribe_cpp::TimestampKind::Token,
        ..Default::default()
    };
    let results = session
        .run_batch(&vec![pcm; rows], &options)
        .map_err(|error| eyre!("overlap model failed: {error}"))?;
    if session.was_aborted() {
        bail!("Hex quit while hearing an overlap");
    }
    Ok(results
        .into_iter()
        .map(|result| result.map(|t| words_of(&t)).unwrap_or_default())
        .collect())
}

fn words_of(transcript: &transcribe_cpp::Transcript) -> Vec<HeardWord> {
    transcript
        .words
        .iter()
        .filter_map(|word| {
            let text = word.text.trim();
            if text.is_empty() {
                return None;
            }
            let first = word.first_token.max(0) as usize;
            let confidence = transcript
                .tokens
                .iter()
                .skip(first)
                .take(word.n_tokens.max(0) as usize)
                .map(|token| token.p)
                .filter(|p| !p.is_nan())
                .fold(1.0_f32, f32::min);
            Some(HeardWord {
                start_ms: word.t0_ms.max(0) as u64,
                end_ms: word.t1_ms.max(0) as u64,
                text: text.to_owned(),
                confidence,
            })
        })
        .collect()
}

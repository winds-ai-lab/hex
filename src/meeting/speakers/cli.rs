//! `hex meetings speakers`: the speakers of a saved meeting, and the voices
//! Labs › Remember meeting speakers saved.

use std::path::Path;

use color_eyre::eyre::{Result, eyre};
use serde::Serialize;

use super::rename::{self, VoiceNote};
pub use super::voiceprint_store::PersonSummary;
use super::voiceprint_store::VoiceprintStore;

pub fn saved_voices() -> Result<Vec<PersonSummary>> {
    Ok(VoiceprintStore::open(VoiceprintStore::default_path()?)?.list())
}

#[derive(Serialize)]
pub struct RenameOutput {
    pub speaker: String,
    pub name: String,
    pub voice_saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_note: Option<VoiceNote>,
}

/// Names a speaker, and saves their voice when the lab is on and `learn`.
pub fn run_rename(
    directory: &Path,
    speaker: &str,
    name: &str,
    learn: bool,
    force: bool,
) -> Result<RenameOutput> {
    let renamed = rename::rename(directory, speaker, name)?;
    let learned = (learn && crate::labs::persistent_voiceprints())
        .then(|| rename::learn_with_installed_model(directory, &renamed, force))
        .transpose()
        .map_err(|error| eyre!("named the speaker, but couldn't save the voice: {error:#}"))?;
    Ok(RenameOutput {
        speaker: renamed.id.to_string(),
        name: renamed.name.as_str().to_owned(),
        voice_saved: learned == Some(rename::Learned::Saved),
        voice_note: match learned {
            Some(rename::Learned::NotSaved(note)) => Some(note),
            _ => None,
        },
    })
}

/// Deletes `name`'s saved voice and takes it off the suggestions of the
/// meetings under `root`. True when a voice was saved under it.
pub fn forget(root: &Path, name: &str) -> Result<bool> {
    rename::forget(root, &VoiceprintStore::default_path()?, name)
}

/// Deletes every saved voice, and the suggestions made from them.
pub fn wipe(root: &Path) -> Result<()> {
    rename::wipe(root, &VoiceprintStore::default_path()?)
}

//! The speaker models: downloaded on demand, each pinned to its size and
//! SHA-256, into the models folder's `speakers/`.
//!
//! - CAM++ (3D-Speaker, Apache-2.0) knows a voice again: Speaker names and
//!   Labs › Remember meeting speakers.
//! - Nemotron-3 Diarization (NVIDIA, OpenMDW-1.1) tells up to eight voices
//!   apart: Labs › Tell meeting speakers apart.
//! - Pandemonium (BUT-FIT, CC-BY-4.0) hears each person while others talk
//!   too: the same lab.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use color_eyre::eyre::{Result, bail};
use fs2::FileExt;

pub(super) enum Source {
    Url(&'static str),
    HuggingFace {
        repo: &'static str,
        revision: &'static str,
        file: &'static str,
    },
}

pub(super) struct PinnedModel {
    #[cfg_attr(test, allow(dead_code))]
    pub(super) source: Source,
    pub(super) name: &'static str,
    pub(super) extension: &'static str,
    pub(super) bytes: u64,
    pub(super) sha256: &'static str,
}

#[cfg_attr(test, allow(dead_code))]
pub(super) const CAMPPLUS: PinnedModel = PinnedModel {
    source: Source::Url(
        "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx",
    ),
    name: "3dspeaker_campplus",
    extension: "onnx",
    bytes: 28_281_165,
    sha256: "53cab20ba8f2eb2f6e2d89ecc18e88ef3222169b61b4419cbc13666744a4574b",
};

const DIARIZER: PinnedModel = PinnedModel {
    source: Source::HuggingFace {
        repo: "handy-computer/Nemotron-3-Diarization-gguf",
        revision: "dfb4385f5adcd8a108821404b787dbf3835b4590",
        file: "Nemotron-3-Diarization-Q8_0.gguf",
    },
    name: "nemotron3-diarization-q8_0",
    extension: "gguf",
    bytes: 108_664_384,
    sha256: "8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028",
};

// Pandemonium (BUT-FIT, CC-BY-4.0) converted to a Q8_0 GGUF for Hex's
// transcribe.cpp target-speaker patch.
const OVERLAP: PinnedModel = PinnedModel {
    source: Source::HuggingFace {
        repo: "winds-ai/Pandemonium-gguf",
        revision: "80610706c84fc76681d0db7cf951875c3fd2acae",
        file: "Pandemonium-Q8_0.gguf",
    },
    name: "pandemonium-q8_0",
    extension: "gguf",
    bytes: 750_181_408,
    sha256: "740c18be99f60950ee88c09eaa18c1262cf0cd4768e94ee89e4a4146fd361f2f",
};

/// What Labs › Tell meeting speakers apart needs.
const LAB_MODELS: [&PinnedModel; 3] = [&CAMPPLUS, &DIARIZER, &OVERLAP];

impl PinnedModel {
    #[cfg_attr(test, allow(dead_code))]
    fn url(&self) -> String {
        match self.source {
            Source::Url(url) => url.to_owned(),
            Source::HuggingFace {
                repo,
                revision,
                file,
            } => format!(
                "{}/{repo}/resolve/{revision}/{file}",
                crate::transcription::hf_endpoint::endpoint()
            ),
        }
    }

    pub(super) fn verified_path(&self, folder: &Path) -> PathBuf {
        let pin = self.sha256.get(..16).unwrap_or(self.sha256);
        folder.join(format!("{}.{pin}.{}", self.name, self.extension))
    }

    fn partial_path(&self, folder: &Path) -> PathBuf {
        let mut partial = self.verified_path(folder).into_os_string();
        partial.push(".partial");
        partial.into()
    }

    fn has_expected_size(&self, path: &Path) -> bool {
        fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == self.bytes)
    }

    fn installed(&self) -> Option<PathBuf> {
        Some(self.verified_path(&speaker_models()?)).filter(|path| self.has_expected_size(path))
    }
}

fn speaker_models() -> Option<PathBuf> {
    Some(
        crate::transcription::models::models_dir()
            .ok()?
            .join("speakers"),
    )
}

/// The voice model if it is on disk; otherwise starts its download (outside
/// tests) and returns `None`.
pub(super) fn installed_or_kick_background() -> Option<PathBuf> {
    let installed = CAMPPLUS.installed();
    if installed.is_none() {
        background::fetch(&[&CAMPPLUS]);
    }
    installed
}

/// The Nemotron-3 model that tells up to eight voices apart.
pub(super) fn diarization_model_path() -> Option<PathBuf> {
    DIARIZER.installed()
}

/// The Pandemonium model that hears each person while others talk too,
/// checked against its SHA-256 once per run of Hex: a damaged copy still loads
/// but hears nothing, and the splice would then drop real words. A copy that
/// fails is removed, so the lab downloads it again.
pub(super) fn overlap_model_path() -> Option<PathBuf> {
    static CHECKED: std::sync::Mutex<Option<(PathBuf, std::time::SystemTime)>> =
        std::sync::Mutex::new(None);
    let path = OVERLAP.installed()?;
    let stamp = (
        path.clone(),
        fs::metadata(&path).and_then(|meta| meta.modified()).ok()?,
    );
    let mut checked = CHECKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if checked.as_ref() == Some(&stamp) {
        return Some(path);
    }
    if let Err(error) = verify(&OVERLAP, &path) {
        tracing::warn!(%error, "the overlap model is damaged; it downloads again");
        let _ = fs::remove_file(&path);
        return None;
    }
    *checked = Some(stamp);
    Some(path)
}

/// Where the lab's models stand.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelsState {
    Ready,
    Downloading,
    /// The last download failed; the next attempt waits a minute.
    Failed,
}

static STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Where the lab's models stood at the last [`download_missing`].
pub fn models_state() -> ModelsState {
    match STATE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => ModelsState::Downloading,
        2 => ModelsState::Failed,
        _ => ModelsState::Ready,
    }
}

/// The one trigger, called on every meeting controller pass: while Labs ›
/// Tell meeting speakers apart is on, fetches whichever of its models are
/// missing, one after another, in the background. A meeting finished before
/// they arrive keeps its transcript without them.
pub fn download_missing() -> ModelsState {
    let state = if crate::labs::meeting_diarization() {
        let missing: Vec<&'static PinnedModel> = LAB_MODELS
            .into_iter()
            .filter(|model| model.installed().is_none())
            .collect();
        if missing.is_empty() {
            ModelsState::Ready
        } else {
            background::fetch(&missing)
        }
    } else {
        ModelsState::Ready
    };
    STATE.store(state as u8, std::sync::atomic::Ordering::Relaxed);
    state
}

#[cfg(test)]
mod background {
    pub(super) fn fetch(_: &[&'static super::PinnedModel]) -> super::ModelsState {
        super::ModelsState::Downloading
    }
}

#[cfg(not(test))]
mod background {
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use color_eyre::eyre::Result;

    use super::{ModelsState, PinnedModel, install};
    use crate::desktop::process_exit::quitting;
    use crate::net::{self, Download};

    const USER_AGENT: &str = concat!("hex/", env!("HEX_BUILD_VERSION"));
    const RETRY_COOLDOWN: Duration = Duration::from_secs(60);
    static FETCHING: AtomicBool = AtomicBool::new(false);
    static LAST_FAILURE: Mutex<Option<Instant>> = Mutex::new(None);

    fn failed_lately() -> bool {
        LAST_FAILURE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|at| at.elapsed() < RETRY_COOLDOWN)
    }

    /// Starts one background download of `models` in turn, unless one is
    /// under way or the last failed less than a minute ago.
    pub(super) fn fetch(models: &[&'static PinnedModel]) -> ModelsState {
        let Some(folder) = super::speaker_models() else {
            return ModelsState::Failed;
        };
        if FETCHING.load(Ordering::Acquire) {
            return ModelsState::Downloading;
        }
        if quitting() {
            return ModelsState::Downloading;
        }
        if failed_lately() {
            return ModelsState::Failed;
        }
        if FETCHING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return ModelsState::Downloading;
        }
        let models = models.to_vec();
        let spawned = thread::Builder::new()
            .name("hex-speaker-model".into())
            .spawn(move || {
                let outcome = models.iter().try_for_each(|model| {
                    install(model, &folder, |partial| download(model, partial)).map(drop)
                });
                FETCHING.store(false, Ordering::Release);
                match outcome {
                    Ok(()) => *LAST_FAILURE.lock().unwrap_or_else(|e| e.into_inner()) = None,
                    Err(error) if !quitting() => {
                        *LAST_FAILURE.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(Instant::now());
                        tracing::warn!(%error, "speaker model download did not finish");
                    }
                    Err(_) => {}
                }
            });
        if spawned.is_err() {
            FETCHING.store(false, Ordering::Release);
            return ModelsState::Failed;
        }
        ModelsState::Downloading
    }

    fn download(model: &PinnedModel, partial: &Path) -> Result<()> {
        let canceled = AtomicBool::new(quitting());
        let url = model.url();
        let req = Download {
            url: &url,
            user_agent: USER_AGENT,
            size: Some(model.bytes),
            canceled: Some(&canceled),
        };
        net::download(&req, partial, |_| {
            if quitting() {
                canceled.store(true, Ordering::Relaxed);
            }
        })
    }
}

pub(super) fn install(
    model: &PinnedModel,
    folder: &Path,
    fetch: impl FnOnce(&Path) -> Result<()>,
) -> Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let lock = File::create(folder.join(".install.lock"))?;
    if lock.try_lock_exclusive().is_err() {
        bail!("speaker model download is already in progress");
    }
    let verified = model.verified_path(folder);
    if model.has_expected_size(&verified) {
        return Ok(verified);
    }
    if verified.exists() {
        let _ = fs::remove_file(&verified);
    }
    let partial = model.partial_path(folder);
    if fs::metadata(&partial).is_ok_and(|meta| meta.len() > model.bytes) {
        fs::remove_file(&partial)?;
    }
    fetch(&partial)?;
    if let Err(error) = verify(model, &partial) {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    fs::rename(&partial, &verified)?;
    crate::durable::sync_directory(folder)?;
    Ok(verified)
}

fn verify(model: &PinnedModel, path: &Path) -> Result<()> {
    let length = fs::metadata(path)?.len();
    if length != model.bytes {
        bail!(
            "{length} bytes for the speaker model {}, expected {}",
            model.name,
            model.bytes
        );
    }
    if crate::transcription::models::sha256_hex(path, None)? != model.sha256 {
        bail!("checksum mismatch for the speaker model {}", model.name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    const FAKE_PIN: PinnedModel = PinnedModel {
        source: Source::Url("https://example.invalid/model.onnx"),
        name: "test_speaker_model",
        extension: "onnx",
        bytes: 11,
        sha256: "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9",
    };

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hex-speaker-model-{tag}-{}-{}",
            std::process::id(),
            crate::desktop::events::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resumes_partial_verifies_sha256_and_renames_atomically() {
        let folder = scratch_dir("ok");
        let partial = FAKE_PIN.partial_path(&folder);
        fs::write(&partial, b"hello ").unwrap();

        let installed = install(&FAKE_PIN, &folder, |target| {
            let mut f = fs::OpenOptions::new().append(true).open(target)?;
            f.write_all(b"world")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"hello world");
        assert!(!partial.exists());
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn rejects_bad_checksum_and_removes_corrupt_partial() {
        let folder = scratch_dir("bad");
        let partial = FAKE_PIN.partial_path(&folder);
        let err = install(&FAKE_PIN, &folder, |target| {
            fs::write(target, b"wrong bytes")?;
            Ok(())
        });
        assert!(err.is_err());
        assert!(!partial.exists());
        assert!(!FAKE_PIN.verified_path(&folder).exists());
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn replaces_truncated_verified_file_and_oversized_partial() {
        let folder = scratch_dir("truncated");
        let verified = FAKE_PIN.verified_path(&folder);
        let partial = FAKE_PIN.partial_path(&folder);
        fs::write(&verified, b"short").unwrap();
        fs::write(&partial, b"oversized partial payload").unwrap();

        let installed = install(&FAKE_PIN, &folder, |target| {
            assert!(!target.exists(), "oversized partial must be cleared first");
            fs::write(target, b"hello world")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"hello world");
        let _ = fs::remove_dir_all(&folder);
    }
}

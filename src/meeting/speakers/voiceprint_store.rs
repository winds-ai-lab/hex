//! Opt-in persistent local cross-meeting voiceprint store.
//!
//! Design invariants:
//! - Strictly opt-in (gated behind `labs.persistent_voiceprints`); never created
//!   or read while disabled.
//! - Owner-only permissions (`0700` dir, `0600` file on Unix) under `app_paths`.
//! - Model + feature version stamped in schema so embeddings from different
//!   extractors are never silently compared.
//! - **Anti-poisoning:** stores one prototype per meeting speaker (never a
//!   running mean), so correcting a mislabeled speaker cleanly retracts their
//!   prototype without corrupting the person's profile.
//! - **3-tier open-set matching (`AutoAssign` / `Suggest` / `Unknown`):**
//!   top-1 vs top-2 margin gating and a 1-to-1 collision veto (never forced
//!   assignment).
//! - A file that cannot be read as this version's store is set aside, and a
//!   fresh one starts: a voice store must never cost a meeting its transcript.
//! - Neither speaker names nor raw embeddings are ever written to logs.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use color_eyre::eyre::{Result, eyre};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use super::campplus::Embedding;
use super::model::CAMPPLUS;
use super::{SpeakerName, SuggestedSpeaker};

pub const STORE_SCHEMA_VERSION: u32 = 1;
pub const FEATURE_VERSION: &str = "hex-fbank-v1-campplus-2s";
const MAX_PROTOTYPES_PER_PERSON: usize = 8;
/// Clean speech a voice needs before it is saved under a name. Shorter
/// samples sit near everyone: they get suggested for, and even assigned to,
/// other people.
const MIN_ENROLL_SPEECH_MS: u64 = 20_000;
/// Below this similarity a voice given an existing person's name is probably
/// a mistake, or someone else with that name.
const SAME_NAME_MIN_SCORE: f32 = 0.55;
/// Similarity at which "Alex" and "Alex Kumar" are one person.
const ALIAS_MIN_SCORE: f32 = 0.65;

/// Conservative default thresholds for Hex's pure-Rust `fbank.rs` + `CampPlus`.
#[derive(Clone, Copy, Debug)]
pub struct MatchThresholds {
    /// Minimum similarity for hands-free auto-assignment.
    pub auto_min_score: f32,
    /// Minimum top-1 minus top-2 gap required for auto-assignment.
    pub auto_min_margin: f32,
    /// Minimum similarity to surface a 1-click "Name?" suggestion.
    pub suggest_min_score: f32,
    /// Minimum top-1 minus top-2 gap for a suggestion.
    pub suggest_min_margin: f32,
    /// Minimum clean speech (ms) in the test cluster to suggest anyone.
    pub suggest_min_speech_ms: u64,
    /// Minimum clean speech (ms) in the test cluster to allow auto-assign.
    pub auto_min_speech_ms: u64,
    /// Whether `AutoAssign` is permitted at all (false = suggest-only mode).
    pub allow_auto_assign: bool,
}

impl Default for MatchThresholds {
    fn default() -> Self {
        // Calibrated with Hex's pure-Rust `fbank.rs + CampPlus` across AMI
        // (clean + degraded) and unseen multi-speaker calls:
        //   - True recurring suggestions: >= 0.725 (margin >= 0.17)
        //   - Unseen open-set impostors:  <= 0.619 (margin <= 0.074)
        Self {
            auto_min_score: 0.72,
            auto_min_margin: 0.12,
            suggest_min_score: 0.65,
            suggest_min_margin: 0.08,
            suggest_min_speech_ms: 8_000,
            auto_min_speech_ms: 15_000,
            allow_auto_assign: true,
        }
    }
}

/// One meeting speaker's voice, as enrolled or looked up.
pub(super) struct Voice<'a> {
    pub meeting_id: &'a str,
    /// The speaker's id in that meeting (`s1`).
    pub speaker: &'a str,
    pub embedding: &'a Embedding,
    /// Clean speech behind the embedding.
    pub speech_ms: u64,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct MeetingPrototype {
    pub meeting_id: String,
    pub speaker: String,
    pub enrolled_at_ms: u64,
    pub speech_ms: u64,
    pub embedding: Vec<f32>,
}

impl Drop for MeetingPrototype {
    fn drop(&mut self) {
        self.embedding.zeroize();
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct PersonRecord {
    pub name: SpeakerName,
    pub prototypes: Vec<MeetingPrototype>,
    pub updated_at_ms: u64,
}

#[derive(Clone, Deserialize, Serialize)]
struct StoredBank {
    schema_version: u32,
    model_name: String,
    model_sha256: String,
    feature_version: String,
    people: Vec<PersonRecord>,
}

impl StoredBank {
    /// Embeddings from another model or feature version are never compared.
    fn compatible(&self) -> bool {
        self.schema_version == STORE_SCHEMA_VERSION
            && self.model_sha256 == CAMPPLUS.sha256
            && self.feature_version == FEATURE_VERSION
    }

    fn person(&self, name: &str) -> Option<&PersonRecord> {
        self.people
            .iter()
            .find(|person| same_name(person.name.as_str(), name))
    }
}

impl Default for StoredBank {
    fn default() -> Self {
        Self {
            schema_version: STORE_SCHEMA_VERSION,
            model_name: CAMPPLUS.name.to_owned(),
            model_sha256: CAMPPLUS.sha256.to_owned(),
            feature_version: FEATURE_VERSION.to_owned(),
            people: Vec::new(),
        }
    }
}

/// Result of open-set matching one meeting cluster against the persistent store.
#[derive(Clone, Debug, PartialEq)]
pub enum MatchDecision {
    AutoAssign {
        name: SpeakerName,
        score: f32,
    },
    /// Medium confidence: the top 1–3 plausible saved speakers, best first,
    /// for 1-click confirm.
    Suggest(Vec<SuggestedSpeaker>),
    Unknown,
}

impl MatchDecision {
    fn claims(&self) -> Option<(&SpeakerName, f32)> {
        match self {
            Self::AutoAssign { name, score } => Some((name, *score)),
            Self::Suggest(candidates) => candidates.first().map(|c| (&c.name, c.confidence)),
            Self::Unknown => None,
        }
    }
}

/// What naming a speaker did to the saved voices.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EnrollOutcome {
    Enrolled,
    /// Less than [`MIN_ENROLL_SPEECH_MS`] of clean speech.
    TooLittleSpeech,
    /// The name's saved voice sounds like someone else (an accidental rename,
    /// or two coworkers with one first name): not merged unless forced.
    SoundsDifferent,
}

/// Summary row for UI/CLI listing (exposes no raw embedding bytes).
#[derive(Clone, Debug, Serialize)]
pub struct PersonSummary {
    pub name: String,
    pub meetings: usize,
    pub total_speech_ms: u64,
    pub updated_at_ms: u64,
}

/// Persistent local voiceprint store backed by an owner-only JSON file.
pub struct VoiceprintStore {
    path: PathBuf,
    bank: StoredBank,
    /// Set when `open` could not use the file on disk, so `save` keeps a copy
    /// of it before replacing it.
    backup_needed: bool,
}

impl VoiceprintStore {
    /// Default on-disk path under Hex's Application Support directory.
    pub fn default_path() -> Result<PathBuf> {
        Ok(crate::app_paths::support_dir()?
            .join("voiceprints")
            .join("bank.json"))
    }

    /// Execute a serialized read-modify-write transaction under an exclusive
    /// file lock beside `path` so concurrent app/CLI callers never clobber
    /// each other's updates.
    pub fn with_locked_mut<T>(
        path: impl Into<PathBuf>,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let path = path.into();
        let _lock = acquire_store_lock(&path)?;
        let mut store = Self::open(&path)?;
        f(&mut store)
    }

    /// Open an existing store or create an empty in-memory store at `path`. A
    /// file that is damaged, or written for another schema, model or feature
    /// version, opens as an empty store; `save` copies it aside first.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let raw = match fs::read(&path) {
            Ok(raw) => Some(raw),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(eyre!("could not read the saved voices: {error}")),
        };
        let stored = raw.as_deref().map(|raw| {
            serde_json::from_slice::<StoredBank>(raw)
                .ok()
                .filter(StoredBank::compatible)
        });
        let backup_needed = matches!(stored, Some(None));
        if backup_needed {
            tracing::warn!("the saved voices file cannot be used; starting a fresh one");
        }
        Ok(Self {
            path,
            bank: stored.flatten().unwrap_or_default(),
            backup_needed,
        })
    }

    /// Save atomically with owner-only permissions and fsync.
    pub fn save(&mut self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
            let _ = crate::meeting::set_owner_only(parent, true);
        }
        if self.backup_needed && self.path.exists() {
            let stamp = crate::desktop::events::now_ms();
            let backup = self
                .path
                .with_extension(format!("json.incompatible-{stamp}"));
            if !backup.exists() {
                fs::copy(&self.path, &backup)?;
                let _ = crate::meeting::set_owner_only(&backup, false);
                let _ = crate::meeting::sync_file(&backup);
            }
            self.backup_needed = false;
        }
        let tmp = self
            .path
            .with_extension(format!("json.tmp.{}", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&self.bank)?;
        {
            let mut file = File::create(&tmp)?;
            let _ = crate::meeting::set_owner_only(&tmp, false);
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        crate::durable::rename_atomic(&tmp, &self.path)?;
        if let Some(parent) = self.path.parent() {
            let _ = crate::durable::sync_directory(parent);
        }
        Ok(())
    }

    pub fn list(&self) -> Vec<PersonSummary> {
        let mut rows: Vec<PersonSummary> = self
            .bank
            .people
            .iter()
            .map(|p| PersonSummary {
                name: p.name.as_str().to_owned(),
                meetings: p.prototypes.len(),
                total_speech_ms: p.prototypes.iter().map(|p| p.speech_ms).sum(),
                updated_at_ms: p.updated_at_ms,
            })
            .collect();
        rows.sort_by_key(|a| a.name.to_lowercase());
        rows
    }

    /// Learns from the user giving `voice` a `name`. Whoever held this meeting
    /// speaker before loses it, and the voice is saved when there is enough of
    /// it and it sounds like the person already saved under that name (or
    /// `force`).
    ///
    /// A fuller or shorter form of a saved name with the same voice is that
    /// person, not a new one, and they keep the fuller name.
    pub(super) fn learn(
        &mut self,
        name: &SpeakerName,
        voice: &Voice<'_>,
        now_ms: u64,
        force: bool,
    ) -> EnrollOutcome {
        let saved_as = self.saved_name(name, voice.embedding);
        self.retract(voice.meeting_id, voice.speaker);
        if voice.speech_ms < MIN_ENROLL_SPEECH_MS {
            return EnrollOutcome::TooLittleSpeech;
        }
        if !force
            && let Some(similarity) = self
                .bank
                .person(saved_as.as_str())
                .and_then(|person| score_person(voice.embedding, person))
            && similarity < SAME_NAME_MIN_SCORE
        {
            return EnrollOutcome::SoundsDifferent;
        }
        self.enroll(saved_as, voice, now_ms);
        EnrollOutcome::Enrolled
    }

    /// The name `voice` is saved under when the user calls it `name`: an
    /// existing person's when theirs is a form of it and they sound alike. A
    /// fuller `name` replaces theirs.
    fn saved_name(&mut self, name: &SpeakerName, embedding: &Embedding) -> SpeakerName {
        if self.bank.person(name.as_str()).is_some() {
            return name.clone();
        }
        let alias = self
            .bank
            .people
            .iter_mut()
            .filter(|person| is_alias(person.name.as_str(), name.as_str()))
            .filter_map(|person| Some((score_person(embedding, person)?, person)))
            .filter(|(score, _)| *score >= ALIAS_MIN_SCORE)
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, person)) = alias else {
            return name.clone();
        };
        if name_words(name.as_str()).len() > name_words(person.name.as_str()).len() {
            person.name = name.clone();
            return name.clone();
        }
        person.name.clone()
    }

    /// Saves `voice` under `name`, replacing this meeting speaker's earlier
    /// prototype and keeping at most [`MAX_PROTOTYPES_PER_PERSON`].
    pub(super) fn enroll(&mut self, name: SpeakerName, voice: &Voice<'_>, now_ms: u64) {
        self.retract(voice.meeting_id, voice.speaker);
        let prototype = MeetingPrototype {
            meeting_id: voice.meeting_id.to_owned(),
            speaker: voice.speaker.to_owned(),
            enrolled_at_ms: now_ms,
            speech_ms: voice.speech_ms,
            embedding: voice.embedding.as_slice().to_vec(),
        };
        if let Some(person) = self
            .bank
            .people
            .iter_mut()
            .find(|person| same_name(person.name.as_str(), name.as_str()))
        {
            person.name = name;
            person.prototypes.push(prototype);
            person.prototypes.sort_by_key(|p| p.enrolled_at_ms);
            let excess = person
                .prototypes
                .len()
                .saturating_sub(MAX_PROTOTYPES_PER_PERSON);
            person.prototypes.drain(..excess);
            person.updated_at_ms = now_ms;
        } else {
            self.bank.people.push(PersonRecord {
                name,
                prototypes: vec![prototype],
                updated_at_ms: now_ms,
            });
        }
    }

    /// Drops one meeting speaker's prototype from whoever holds it, and a
    /// person left with none.
    pub(super) fn retract(&mut self, meeting_id: &str, speaker: &str) {
        for person in &mut self.bank.people {
            person
                .prototypes
                .retain(|p| p.meeting_id != meeting_id || p.speaker != speaker);
        }
        self.bank
            .people
            .retain(|person| !person.prototypes.is_empty());
    }

    /// Forget one person completely from the local voiceprint store.
    pub fn forget_person(&mut self, name: &str) -> bool {
        let before = self.bank.people.len();
        self.bank
            .people
            .retain(|person| !same_name(person.name.as_str(), name));
        self.bank.people.len() < before
    }

    /// Wipe every stored voiceprint, with the copies of unusable files `save`
    /// set aside.
    pub fn wipe_all(&mut self) -> Result<()> {
        self.bank = StoredBank::default();
        self.backup_needed = false;
        let Some(folder) = self.path.parent() else {
            return Ok(());
        };
        let Some(stem) = self.path.file_name().and_then(|name| name.to_str()) else {
            return Ok(());
        };
        for entry in fs::read_dir(folder)?.flatten() {
            if entry.file_name().to_string_lossy().starts_with(stem) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// Every enrolled person against one query embedding, best first.
    fn rank(&self, query: &Embedding) -> Vec<(&PersonRecord, f32)> {
        let mut ranked: Vec<_> = self
            .bank
            .people
            .iter()
            .filter_map(|person| Some((person, score_person(query, person)?)))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked
    }

    /// Match a single cluster embedding with conservative 3-tier open-set logic.
    pub(super) fn match_single(
        &self,
        query: &Embedding,
        speech_ms: u64,
        thresholds: MatchThresholds,
    ) -> MatchDecision {
        let ranked = self.rank(query);
        let Some(&(best, best_score)) = ranked.first() else {
            return MatchDecision::Unknown;
        };
        if speech_ms < thresholds.suggest_min_speech_ms {
            return MatchDecision::Unknown;
        }
        let margin = best_score - ranked.get(1).map_or(0.0, |&(_, score)| score);
        if thresholds.allow_auto_assign
            && speech_ms >= thresholds.auto_min_speech_ms
            && best_score >= thresholds.auto_min_score
            && margin >= thresholds.auto_min_margin
        {
            MatchDecision::AutoAssign {
                name: best.name.clone(),
                score: best_score,
            }
        } else if best_score >= thresholds.suggest_min_score
            && margin >= thresholds.suggest_min_margin
        {
            let floor = thresholds.suggest_min_score - 0.08;
            MatchDecision::Suggest(
                ranked
                    .iter()
                    .take(3)
                    .filter(|(_, score)| *score >= floor)
                    .map(|(person, score)| SuggestedSpeaker {
                        name: person.name.clone(),
                        confidence: *score,
                    })
                    .collect(),
            )
        } else {
            MatchDecision::Unknown
        }
    }

    /// Match all clusters in a meeting simultaneously with **1-to-1 collision veto**:
    /// if two clusters in the same meeting match the same enrolled person, only
    /// the clearly stronger one (margin >= 0.06 over the rival cluster) may keep
    /// `AutoAssign`; otherwise both downgrade to `Suggest` (never forced onto a
    /// wrong runner-up).
    pub(super) fn match_meeting_clusters(
        &self,
        clusters: &BTreeMap<u32, (Embedding, u64)>,
        thresholds: MatchThresholds,
    ) -> HashMap<u32, MatchDecision> {
        let mut initial: HashMap<u32, MatchDecision> = clusters
            .iter()
            .map(|(&cl, (emb, speech_ms))| (cl, self.match_single(emb, *speech_ms, thresholds)))
            .collect();

        // Group clusters claiming the same person.
        let mut claimants: HashMap<String, Vec<(u32, f32)>> = HashMap::new();
        for (&cluster, decision) in &initial {
            if let Some((name, score)) = decision.claims() {
                claimants
                    .entry(name.as_str().to_lowercase())
                    .or_default()
                    .push((cluster, score));
            }
        }

        // Apply 1-to-1 veto on collisions.
        for mut group in claimants.into_values().filter(|group| group.len() > 1) {
            group.sort_by(|a, b| b.1.total_cmp(&a.1));
            for &(cluster, _) in &group[1..] {
                initial.insert(cluster, MatchDecision::Unknown);
            }
            let clear_winner = (group[0].1 - group[1].1) >= 0.06;
            if !clear_winner
                && let Some(decision) = initial.get_mut(&group[0].0)
                && let MatchDecision::AutoAssign { name, score } = decision
            {
                *decision = MatchDecision::Suggest(vec![SuggestedSpeaker {
                    name: name.clone(),
                    confidence: *score,
                }]);
            }
        }

        initial
    }
}

/// Score `query` against a person's multi-session prototype bank using a blend
/// of best-session similarity (handles mic/device changes) and mean-centroid
/// similarity (reduces single-session noise).
fn score_person(query: &Embedding, person: &PersonRecord) -> Option<f32> {
    let q = query.as_slice();
    let mut sims: Vec<f32> = Vec::with_capacity(person.prototypes.len());
    let mut centroid = vec![0.0_f32; q.len()];
    let mut count = 0usize;

    for proto in &person.prototypes {
        if proto.embedding.len() != q.len() {
            continue;
        }
        let s: f32 = q
            .iter()
            .zip(&proto.embedding)
            .map(|(a, b)| a * b)
            .sum::<f32>()
            .clamp(-1.0, 1.0);
        sims.push(s);
        for (c, &v) in centroid.iter_mut().zip(&proto.embedding) {
            *c += v;
        }
        count += 1;
    }
    if count == 0 {
        return None;
    }
    sims.sort_by(|a, b| b.total_cmp(a));
    let max_sim = sims[0];
    let centroid_sim = Embedding::from_raw(centroid).map_or(max_sim, |c| query.cosine(&c));
    if count == 1 {
        Some(max_sim)
    } else {
        Some(0.60 * max_sim + 0.40 * centroid_sim)
    }
}

/// Whether two names are the same, whatever their case and spacing.
pub(super) fn same_name(a: &str, b: &str) -> bool {
    name_words(a) == name_words(b)
}

fn name_words(name: &str) -> Vec<String> {
    name.split(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | '_' | '-'))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether one name is a shorter form of the other: every word of it, with
/// more words on the other side ("Alex" and "Alex Kumar").
fn is_alias(a: &str, b: &str) -> bool {
    let (a, b) = (name_words(a), name_words(b));
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    !short.is_empty() && short.len() < long.len() && short.iter().all(|word| long.contains(word))
}

fn acquire_store_lock(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        let _ = crate::meeting::set_owner_only(parent, true);
    }
    let lock_path = path.with_extension("lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    let _ = crate::meeting::set_owner_only(&lock_path, false);
    fs2::FileExt::lock_exclusive(&file)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(vals: &[f32]) -> Embedding {
        Embedding::from_raw(vals.to_vec()).unwrap()
    }

    fn temp_store_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hex-vp-store-{tag}-{}-{}",
            std::process::id(),
            crate::desktop::events::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir.join("bank.json")
    }

    fn name(name: &str) -> SpeakerName {
        SpeakerName::parse(name).unwrap()
    }

    fn voice<'a>(meeting: &'a str, speaker: &'a str, embedding: &'a Embedding) -> Voice<'a> {
        Voice {
            meeting_id: meeting,
            speaker,
            embedding,
            speech_ms: 30_000,
        }
    }

    fn people(store: &VoiceprintStore) -> Vec<(String, usize)> {
        store
            .list()
            .into_iter()
            .map(|row| (row.name, row.meetings))
            .collect()
    }

    /// An in-memory store that is never saved.
    fn store() -> VoiceprintStore {
        VoiceprintStore::open(temp_store_path("memory")).unwrap()
    }

    #[test]
    fn enroll_persist_retract_and_forget_round_trip() {
        let path = temp_store_path("roundtrip");
        let mut store = VoiceprintStore::open(&path).unwrap();
        let e1 = unit(&[1.0, 0.0, 0.0, 0.0]);
        let e2 = unit(&[0.98, 0.19, 0.0, 0.0]);
        store.enroll(name("Zoë"), &voice("m1", "s1", &e1), 100);
        store.enroll(name("Zoë"), &voice("m2", "s1", &e2), 200);
        store.save().unwrap();

        let mut reloaded = VoiceprintStore::open(&path).unwrap();
        assert_eq!(people(&reloaded), [("Zoë".into(), 2)]);
        // Retracting one meeting's speaker leaves the others.
        reloaded.retract("m1", "s2");
        assert_eq!(people(&reloaded), [("Zoë".into(), 2)]);
        reloaded.retract("m1", "s1");
        assert_eq!(people(&reloaded), [("Zoë".into(), 1)]);
        // In any case and spacing, accents included.
        assert!(reloaded.forget_person(" ZOË "));
        assert!(people(&reloaded).is_empty());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_file_with_the_old_stranger_voices_still_opens() {
        let path = temp_store_path("old");
        let mut old = serde_json::to_value(&StoredBank::default()).unwrap();
        old["background_cohort"] = serde_json::json!([[0.6, 0.8]]);
        old["hard_negative_floors"] = serde_json::json!({ "alice": 0.7 });
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, old.to_string()).unwrap();
        let store = VoiceprintStore::open(&path).unwrap();
        assert!(!store.backup_needed);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_unusable_file_is_set_aside_and_wiped_with_the_rest() {
        let path = temp_store_path("damaged");
        let folder = path.parent().unwrap().to_owned();
        let files = || fs::read_dir(&folder).unwrap().count();
        fs::create_dir_all(&folder).unwrap();
        fs::write(&path, b"{\"schema_version\": 1, \"people\": [").unwrap();

        let mut store = VoiceprintStore::open(&path).unwrap();
        assert!(people(&store).is_empty());
        let e = unit(&[1.0, 0.0]);
        store.enroll(name("Alice"), &voice("m1", "s1", &e), 1);
        store.save().unwrap();
        assert_eq!(files(), 2, "the damaged file was kept beside the new one");
        assert_eq!(
            people(&VoiceprintStore::open(&path).unwrap()),
            [("Alice".into(), 1)]
        );

        store.wipe_all().unwrap();
        assert_eq!(files(), 0);
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn a_voice_is_learned_only_from_enough_speech_that_sounds_like_its_name() {
        let mut store = store();
        let alice = unit(&[1.0, 0.0, 0.0]);
        let stranger = unit(&[0.0, 1.0, 0.0]);
        let mut learn = |voice: Voice<'_>, force| store.learn(&name("Alice"), &voice, 1, force);
        let short = Voice {
            speech_ms: MIN_ENROLL_SPEECH_MS - 1,
            ..voice("m1", "s1", &alice)
        };
        assert_eq!(learn(short, true), EnrollOutcome::TooLittleSpeech);
        assert_eq!(
            learn(voice("m1", "s1", &alice), false),
            EnrollOutcome::Enrolled
        );
        assert_eq!(
            learn(voice("m2", "s1", &stranger), false),
            EnrollOutcome::SoundsDifferent
        );
        assert_eq!(
            learn(voice("m2", "s1", &stranger), true),
            EnrollOutcome::Enrolled
        );
    }

    #[test]
    fn two_speakers_given_one_name_are_one_person_with_both_voices() {
        let mut store = store();
        let (first, second) = (unit(&[1.0, 0.0]), unit(&[0.9, 0.43]));
        store.learn(&name("Alice"), &voice("m1", "s1", &first), 1, false);
        store.learn(&name("Alice"), &voice("m1", "s2", &second), 2, false);
        assert_eq!(people(&store), [("Alice".into(), 2)]);
        // Correcting one of them leaves the other.
        store.learn(&name("Bob"), &voice("m1", "s2", &second), 3, false);
        assert_eq!(people(&store), [("Alice".into(), 1), ("Bob".into(), 1)]);
    }

    #[test]
    fn a_fuller_name_for_the_same_voice_is_the_same_person() {
        let mut store = store();
        let alex = unit(&[1.0, 0.0, 0.0]);
        let (short, full) = (name("Alex"), name("Alex Kumar"));
        store.learn(&short, &voice("m1", "s1", &alex), 1, false);
        store.learn(&short, &voice("m2", "s1", &alex), 2, false);
        // Answering the suggestion "Alex" with the full name renames them.
        let outcome = store.learn(&full, &voice("m3", "s4", &alex), 3, false);
        assert_eq!(outcome, EnrollOutcome::Enrolled);
        assert_eq!(people(&store), [("Alex Kumar".into(), 3)]);
        // And the short name still finds them.
        store.learn(&short, &voice("m4", "s1", &alex), 4, false);
        assert_eq!(people(&store), [("Alex Kumar".into(), 4)]);
        // Another Alex, by voice, is someone else.
        let other = unit(&[0.0, 1.0, 0.0]);
        store.learn(&name("Alex Smith"), &voice("m4", "s2", &other), 5, false);
        assert_eq!(
            people(&store),
            [("Alex Kumar".into(), 4), ("Alex Smith".into(), 1)]
        );
    }

    #[test]
    fn three_tier_open_set_rejects_strangers_and_applies_collision_veto() {
        let mut store = store();
        let e_alice = unit(&[1.0, 0.0, 0.0, 0.0]);
        let e_bob = unit(&[0.0, 1.0, 0.0, 0.0]);
        store.enroll(name("Alice"), &voice("m1", "s1", &e_alice), 1);
        store.enroll(name("Alice"), &voice("m2", "s1", &e_alice), 2);
        store.enroll(name("Bob"), &voice("m1", "s2", &e_bob), 1);
        let matched = |query: &Embedding, speech_ms| {
            store.match_single(query, speech_ms, MatchThresholds::default())
        };

        // A clear match is assigned, suggested from less speech, and nobody
        // from a few words.
        let clear = unit(&[0.95, 0.05, 0.30, 0.0]);
        assert!(matches!(
            matched(&clear, 30_000),
            MatchDecision::AutoAssign { ref name, .. } if name.as_str() == "Alice"
        ));
        assert!(matches!(
            matched(&clear, 10_000),
            MatchDecision::Suggest(ref names) if names[0].name.as_str() == "Alice"
        ));
        assert_eq!(matched(&clear, 3_000), MatchDecision::Unknown);

        // A stranger is nobody.
        let stranger = unit(&[0.10, 0.10, 0.98, 0.10]);
        assert_eq!(matched(&stranger, 30_000), MatchDecision::Unknown);

        // Two clusters both close to Alice: the better one is only suggested.
        let clusters = BTreeMap::from([
            (0, (unit(&[0.96, 0.0, 0.28, 0.0]), 30_000)),
            (1, (unit(&[0.94, 0.0, 0.34, 0.0]), 30_000)),
        ]);
        let res = store.match_meeting_clusters(&clusters, MatchThresholds::default());
        assert!(matches!(
            res[&0],
            MatchDecision::Suggest(ref names) if names[0].name.as_str() == "Alice"
        ));
        assert_eq!(res[&1], MatchDecision::Unknown);
    }
}

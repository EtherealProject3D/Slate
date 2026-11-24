//! Encrypted, replay-safe library changes shared by the desktop and tablet.
//! Photo payloads use the existing encrypted-object format; this log carries
//! the library state needed to agree on albums, moves, and deletions.

use crate::store::valid_id;
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const LOG_DOMAIN: &[u8] = b"slate-library-change-v1";
pub(crate) const MAX_RECORD: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Revision {
    counter: u64,
    device: [u8; 16],
    event: [u8; 16],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum PhotoState {
    Active,
    Trash,
    Deleted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum LibraryChange {
    Photo { id: String, state: PhotoState },
    DefaultAlbum { album: Option<String> },
    Album { id: String, name: Option<String> },
    Assignment { id: String, album: Option<String> },
    Presentation { id: String, field: u8, value: i64 },
    IgnorePair { first: String, second: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SyncRecord {
    revision: Revision,
    pub(crate) change: LibraryChange,
}

impl SyncRecord {
    fn validate(&self) -> Result<()> {
        if self.revision.counter == 0 || self.revision.counter == u64::MAX {
            return Err(VaultError::InvalidFormat);
        }
        let valid = match &self.change {
            LibraryChange::Photo { id, .. } => valid_id(id),
            LibraryChange::DefaultAlbum { album } => album.as_ref().is_none_or(|id| valid_id(id)),
            LibraryChange::Presentation { id, field, value } => {
                valid_id(id) && *field < 3 && (*field != 0 || (0..4).contains(value))
            }
            LibraryChange::IgnorePair { first, second } => {
                valid_id(first) && valid_id(second) && first < second
            }
            LibraryChange::Album { id, name } => {
                valid_id(id)
                    && name.as_ref().is_none_or(|value| {
                        !value.is_empty()
                            && value.len() <= 120
                            && value.trim() == value
                            && !value.chars().any(char::is_control)
                    })
            }
            LibraryChange::Assignment { id, album } => {
                valid_id(id) && album.as_ref().is_none_or(|id| valid_id(id))
            }
        };
        if !valid {
            return Err(VaultError::InvalidFormat);
        }
        Ok(())
    }
}

impl Vault {
    /// Opaque identifier for finding this vault's namespace in the relay.
    pub fn sync_id(&mut self) -> Result<String> {
        Ok(hex(&self.session()?.vault_id))
    }

    pub fn encrypt_change(&mut self, record: &SyncRecord) -> Result<Vec<u8>> {
        record.validate()?;
        let session = self.session()?;
        let plain =
            Zeroizing::new(serde_json::to_vec(record).map_err(|_| VaultError::InvalidFormat)?);
        let blob = seal(
            &session.master,
            &plain,
            &slot_aad(LOG_DOMAIN, &session.vault_id),
        )?;
        if blob.len() > MAX_RECORD {
            return Err(VaultError::TooLarge);
        }
        Ok(blob)
    }

    pub fn decrypt_change(&mut self, blob: &[u8]) -> Result<SyncRecord> {
        if blob.len() > MAX_RECORD {
            return Err(VaultError::TooLarge);
        }
        let session = self.session()?;
        let plain = open(
            &session.master,
            blob,
            &slot_aad(LOG_DOMAIN, &session.vault_id),
        )?;
        let record: SyncRecord =
            serde_json::from_slice(&plain).map_err(|_| VaultError::InvalidFormat)?;
        record.validate()?;
        Ok(record)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry<T> {
    revision: Revision,
    value: T,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct SyncIndex {
    clock: u64,
    #[serde(default)]
    default_album: Option<Entry<Option<String>>>,
    #[serde(with = "presentation_cache")]
    presentations: BTreeMap<(String, u8), Entry<i64>>,
    ignored: std::collections::BTreeSet<String>,
    photos: BTreeMap<String, Entry<PhotoState>>,
    albums: BTreeMap<String, Entry<Option<String>>>,
    assignments: BTreeMap<String, Entry<Option<String>>>,
}

impl SyncIndex {
    /// Derive the next revision after replaying the local journal and any
    /// remote records already received. The caller persists before publishing.
    pub fn record(&self, device: [u8; 16], change: LibraryChange) -> Result<SyncRecord> {
        let revision = Revision {
            counter: self.clock.checked_add(1).ok_or(VaultError::TooLarge)?,
            device,
            event: random()?,
        };
        let record = SyncRecord { revision, change };
        record.validate()?;
        Ok(record)
    }

    /// Replay is idempotent and independent of arrival order. Permanent
    /// deletion is terminal, even when an offline device later sends a restore.
    pub fn apply(&mut self, record: SyncRecord) -> Result<()> {
        record.validate()?;
        let SyncRecord { revision, change } = record;
        self.clock = self.clock.max(revision.counter);
        match change {
            LibraryChange::DefaultAlbum { album } => {
                if self
                    .default_album
                    .as_ref()
                    .is_none_or(|entry| revision > entry.revision)
                {
                    self.default_album = Some(Entry {
                        revision,
                        value: album,
                    });
                }
            }
            LibraryChange::Photo { id, state } => match self.photos.get(&id) {
                Some(entry) if entry.value == PhotoState::Deleted => {}
                _ if state == PhotoState::Deleted => {
                    self.photos.insert(
                        id,
                        Entry {
                            revision,
                            value: state,
                        },
                    );
                }
                _ => assign(&mut self.photos, id, revision, state),
            },
            LibraryChange::Presentation { id, field, value } => {
                let key = (id, field);
                if self
                    .presentations
                    .get(&key)
                    .is_none_or(|entry| revision > entry.revision)
                {
                    self.presentations.insert(key, Entry { revision, value });
                }
            }
            LibraryChange::IgnorePair { first, second } => {
                self.ignored.insert(format!("{first}:{second}"));
            }
            LibraryChange::Album { id, name } => assign(&mut self.albums, id, revision, name),
            LibraryChange::Assignment { id, album } => {
                assign(&mut self.assignments, id, revision, album)
            }
        }
        Ok(())
    }

    pub fn default_album(&self) -> Option<&str> {
        let id = self.default_album.as_ref()?.value.as_deref()?;
        self.album_name(id)?;
        Some(id)
    }
    pub fn presentations(&self) -> BTreeMap<String, [i64; 3]> {
        let mut result = BTreeMap::new();
        for ((id, field), entry) in &self.presentations {
            result.entry(id.clone()).or_insert([0, i64::MAX, i64::MAX])[*field as usize] =
                entry.value;
        }
        result
    }
    pub fn ignored_pairs(&self) -> std::collections::BTreeSet<String> {
        self.ignored.clone()
    }

    pub fn photo_state(&self, id: &str) -> Option<PhotoState> {
        self.photos.get(id).map(|entry| entry.value)
    }

    pub fn photo_states(&self) -> impl Iterator<Item = (&str, PhotoState)> {
        self.photos
            .iter()
            .map(|(id, entry)| (id.as_str(), entry.value))
    }

    pub fn album_name(&self, id: &str) -> Option<&str> {
        self.albums.get(id)?.value.as_deref()
    }

    pub fn albums(&self) -> impl Iterator<Item = (&str, &str)> {
        self.albums
            .iter()
            .filter_map(|(id, entry)| Some((id.as_str(), entry.value.as_deref()?)))
    }

    pub fn photo_album(&self, id: &str) -> Option<&str> {
        let album = self.assignments.get(id)?.value.as_deref()?;
        self.album_name(album)?;
        Some(album)
    }
}

fn assign<T>(entries: &mut BTreeMap<String, Entry<T>>, id: String, revision: Revision, value: T) {
    if entries
        .get(&id)
        .is_none_or(|entry| revision > entry.revision)
    {
        entries.insert(id, Entry { revision, value });
    }
}

mod presentation_cache {
    use super::*;
    type PresentationMap = BTreeMap<(String, u8), Entry<i64>>;
    pub fn serialize<S: serde::Serializer>(
        value: &BTreeMap<(String, u8), Entry<i64>>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        value.iter().collect::<Vec<_>>().serialize(serializer)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<PresentationMap, D::Error> {
        Ok(
            Vec::<((String, u8), Entry<i64>)>::deserialize(deserializer)?
                .into_iter()
                .collect(),
        )
    }
}

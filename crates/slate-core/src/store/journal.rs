use super::*;
use crate::sync::{LibraryChange, MAX_RECORD, PhotoState, SyncIndex};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::collections::HashSet;

const DIRECTORY: &str = "sync-journal";
pub(super) const MAX_ENTRIES: usize = 100_000;
const SNAPSHOT: &str = "sync-snapshot";
const SNAPSHOT_DOMAIN: &[u8] = b"slate-local-sync-snapshot-v1";

#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Snapshot {
    photos: BTreeMap<String, PhotoState>,
    #[serde(default)]
    default_album: Option<String>,
    #[serde(default)]
    presentation: BTreeMap<String, [i64; 3]>,
    #[serde(default)]
    ignored_pairs: std::collections::BTreeSet<String>,
    albums: BTreeMap<String, String>,
    assignments: BTreeMap<String, String>,
}

impl LocalVault {
    pub fn enable_sync(&mut self) -> Result<()> {
        self.vault.session()?;
        let path = self.root.join("sync-enabled");
        if !path.try_exists()? {
            write_new(&path, b"1")?;
        }
        Ok(())
    }

    pub fn sync_enabled(&mut self) -> Result<bool> {
        self.vault.session()?;
        Ok(self.root.join("sync-enabled").try_exists()?)
    }
    /// Capture local edits before downloading any remote changes. The baseline
    /// describes materialized local files, so missing remote downloads never
    /// become local deletion records.
    pub fn capture_sync_changes(&mut self) -> Result<()> {
        let before = self.read_snapshot()?;
        let after = self.local_snapshot()?;
        let mut changes = Vec::new();
        if before.default_album != after.default_album {
            changes.push(LibraryChange::DefaultAlbum {
                album: after.default_album.clone(),
            });
        }
        for (id, state) in &after.photos {
            if before.photos.get(id) != Some(state) {
                changes.push(LibraryChange::Photo {
                    id: id.clone(),
                    state: *state,
                });
            }
            let album = after.assignments.get(id);
            if before.assignments.get(id) != album {
                changes.push(LibraryChange::Assignment {
                    id: id.clone(),
                    album: album.cloned(),
                });
            }
        }
        for id in before
            .photos
            .keys()
            .filter(|id| !after.photos.contains_key(*id))
        {
            changes.push(LibraryChange::Photo {
                id: id.clone(),
                state: PhotoState::Deleted,
            });
        }
        for (id, name) in &after.albums {
            if before.albums.get(id) != Some(name) {
                changes.push(LibraryChange::Album {
                    id: id.clone(),
                    name: Some(name.clone()),
                });
            }
        }
        for id in before
            .albums
            .keys()
            .filter(|id| !after.albums.contains_key(*id))
        {
            changes.push(LibraryChange::Album {
                id: id.clone(),
                name: None,
            });
        }
        for (id, value) in &after.presentation {
            let previous = before
                .presentation
                .get(id)
                .copied()
                .unwrap_or([0, i64::MAX, i64::MAX]);
            for field in 0..3 {
                if previous[field] != value[field] {
                    changes.push(LibraryChange::Presentation {
                        id: id.clone(),
                        field: field as u8,
                        value: value[field],
                    });
                }
            }
        }
        for pair in after.ignored_pairs.difference(&before.ignored_pairs) {
            if let Some((first, second)) = pair.split_once(':') {
                changes.push(LibraryChange::IgnorePair {
                    first: first.into(),
                    second: second.into(),
                });
            }
        }
        if changes.is_empty() && before == after {
            return Ok(());
        }
        self.append_sync_changes(self.sync_device()?, changes)?;
        self.write_snapshot(&after)
    }

    /// Called only after the transport has received authenticated changes and
    /// downloaded available photos. A durable intent makes interrupted
    /// materialization resume before the next local edit is captured.
    pub fn finish_sync(&mut self) -> Result<()> {
        self.begin_sync_apply()?;
        let marker = self.root.join("sync-applying");
        let index = self.sync_index()?;
        self.apply_synced_photo_states(&index)?;
        self.apply_synced_albums(&index)?;
        let snapshot = self.local_snapshot()?;
        self.write_snapshot(&snapshot)?;
        fs::remove_file(marker)?;
        Ok(())
    }

    pub fn begin_sync_apply(&mut self) -> Result<()> {
        self.vault.session()?;
        let marker = self.root.join("sync-applying");
        if !marker.try_exists()? {
            write_new(&marker, b"1")?;
        }
        Ok(())
    }

    pub fn resume_sync(&mut self) -> Result<()> {
        if self.root.join("sync-applying").try_exists()? {
            self.finish_sync()?;
        }
        Ok(())
    }

    /// Only recorded Trash/deletion states qualify. An absent local file alone
    /// never qualifies, and an actively restored local photo is always protected.
    pub fn backup_cleanup_candidates(&mut self) -> Result<BTreeMap<String, PhotoState>> {
        self.vault.session()?;
        if self.root.join("sync-applying").try_exists()? {
            return Err(VaultError::Io);
        }
        self.capture_sync_changes()?;
        let active: HashSet<_> = self.list()?.into_iter().collect();
        Ok(self
            .sync_index()?
            .photo_states()
            .filter(|(id, state)| {
                !active.contains(*id) && matches!(state, PhotoState::Trash | PhotoState::Deleted)
            })
            .map(|(id, state)| (id.to_owned(), state))
            .collect())
    }

    pub fn sync_photo_ids(&mut self) -> Result<Vec<String>> {
        let index = self.sync_index()?;
        Ok(index
            .photo_states()
            .filter(|(_, state)| *state != PhotoState::Deleted)
            .map(|(id, _)| id.to_owned())
            .collect())
    }

    pub fn sync_photo(&mut self, id: &str) -> Result<Vec<u8>> {
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let path = if self.root.join(format!("{id}.vobj")).try_exists()? {
            self.root.join(format!("{id}.vobj"))
        } else {
            self.root
                .join("recently-deleted")
                .join(format!("{id}.vobj"))
        };
        let blob = read_bounded(&path, MAX_ENVELOPE)?;
        self.inspect_encrypted_object(id, &blob)?;
        Ok(blob)
    }

    fn sync_device(&self) -> Result<[u8; 16]> {
        let path = self.root.join("sync-device");
        if !path.try_exists()? {
            write_new(&path, &random::<16>()?)?;
        }
        read_bounded(&path, 16)?
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)
    }

    fn local_snapshot(&mut self) -> Result<Snapshot> {
        let catalog = self.albums()?;
        let mut snapshot = Snapshot {
            presentation: catalog.presentation.clone(),
            ignored_pairs: catalog.ignored_pairs.clone(),
            ..Snapshot::default()
        };
        let album_ids: Vec<_> = catalog
            .names()
            .iter()
            .map(|name| {
                hex(
                    &Sha256::digest([b"slate-album-id-v1".as_slice(), name.as_bytes()].concat())
                        [..16],
                )
            })
            .collect();
        snapshot.default_album = catalog
            .default_album()
            .and_then(|row| album_ids.get(row))
            .cloned();
        for (id, name) in album_ids.iter().zip(catalog.names()) {
            snapshot.albums.insert(id.clone(), name.clone());
        }
        for (ids, state) in [
            (self.list()?, PhotoState::Active),
            (self.recently_deleted()?, PhotoState::Trash),
        ] {
            for id in ids {
                if let Some(album) = catalog.album_for(&id).and_then(|row| album_ids.get(row)) {
                    snapshot.assignments.insert(id.clone(), album.clone());
                }
                snapshot.photos.insert(id, state);
            }
        }
        Ok(snapshot)
    }

    fn read_snapshot(&mut self) -> Result<Snapshot> {
        let path = self.root.join(SNAPSHOT);
        if !path.try_exists()? {
            return Ok(Snapshot::default());
        }
        let blob = read_bounded(&path, 4 * 1024 * 1024)?;
        let session = self.vault.session()?;
        let plain = open(
            &session.master,
            &blob,
            &slot_aad(SNAPSHOT_DOMAIN, &session.vault_id),
        )?;
        serde_json::from_slice(&plain).map_err(|_| VaultError::InvalidFormat)
    }

    fn write_snapshot(&mut self, snapshot: &Snapshot) -> Result<()> {
        let plain =
            Zeroizing::new(serde_json::to_vec(snapshot).map_err(|_| VaultError::InvalidFormat)?);
        let session = self.vault.session()?;
        let blob = seal(
            &session.master,
            &plain,
            &slot_aad(SNAPSHOT_DOMAIN, &session.vault_id),
        )?;
        let temporary = self.root.join(format!("{}.partial", hex(&random::<16>()?)));
        write_new(&temporary, &blob)?;
        replace_metadata_file(&temporary, &self.root.join(SNAPSHOT))?;
        Ok(())
    }
    /// Append an encrypted, immutable change before it is sent to the relay.
    pub fn append_sync_changes(
        &mut self,
        device: [u8; 16],
        changes: impl IntoIterator<Item = LibraryChange>,
    ) -> Result<Vec<String>> {
        self.vault.session()?;
        let _guard = self.lock_albums()?;
        let mut index = self.sync_index()?;
        let mut ids = Vec::new();
        for change in changes {
            let record = index.record(device, change)?;
            let blob = self.vault.encrypt_change(&record)?;
            ids.push(self.store_sync_blob(&blob)?);
            index.apply(record)?;
        }
        Ok(ids)
    }

    /// Accept an authenticated change from the same vault. Repeated downloads
    /// of an identical envelope use the same content ID.
    pub fn receive_sync_change(&mut self, blob: &[u8]) -> Result<String> {
        self.vault.session()?;
        let _guard = self.lock_albums()?;
        self.vault.decrypt_change(blob)?;
        self.store_sync_blob(blob)
    }

    pub fn sync_entries(&mut self) -> Result<Vec<String>> {
        self.vault.session()?;
        let dir = self.root.join(DIRECTORY);
        if !dir.try_exists()? {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if entry.file_type()?.is_file() && name.to_str().is_some_and(valid_change_id) {
                if ids.len() >= MAX_ENTRIES {
                    return Err(VaultError::TooLarge);
                }
                ids.push(name.to_string_lossy().into_owned());
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    pub fn sync_envelope(&mut self, id: &str) -> Result<Vec<u8>> {
        self.vault.session()?;
        let blob = self.read_sync_blob(id)?;
        self.vault.decrypt_change(&blob)?;
        Ok(blob)
    }

    fn read_sync_blob(&self, id: &str) -> Result<Vec<u8>> {
        if !valid_change_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let blob = read_bounded(&self.root.join(DIRECTORY).join(id), MAX_RECORD)?;
        if change_id(&blob) != id {
            return Err(VaultError::Authentication);
        }
        Ok(blob)
    }

    pub fn sync_index(&mut self) -> Result<SyncIndex> {
        self.cached_sync_index(false)
    }
    pub fn verify_sync_index(&mut self) -> Result<SyncIndex> {
        self.cached_sync_index(true)
    }
    fn cached_sync_index(&mut self, full: bool) -> Result<SyncIndex> {
        #[derive(Serialize, Deserialize)]
        struct Cached {
            ids: HashSet<String>,
            index: SyncIndex,
        }
        self.vault.session()?;
        let ids: HashSet<_> = self.sync_entries()?.into_iter().collect();
        let mut cached: Cached = if !full {
            self.read_private_state("sync-index-cache", 32 * 1024 * 1024)
                .ok()
                .flatten()
                .filter(|c: &Cached| c.ids.is_subset(&ids))
                .unwrap_or(Cached {
                    ids: HashSet::new(),
                    index: SyncIndex::default(),
                })
        } else {
            Cached {
                ids: HashSet::new(),
                index: SyncIndex::default(),
            }
        };
        let new: Vec<_> = ids.difference(&cached.ids).cloned().collect();
        for id in &new {
            let blob = self.read_sync_blob(id)?;
            cached.index.apply(self.vault.decrypt_change(&blob)?)?;
        }
        if full || !new.is_empty() {
            cached.ids = ids;
            self.write_private_state("sync-index-cache", &cached, 32 * 1024 * 1024)?;
        }
        Ok(cached.index)
    }

    /// Apply known photo states after transferring the needed ciphertext.
    /// Missing objects can arrive later. Calling this again is safe.
    pub fn apply_synced_photo_states(&mut self, index: &SyncIndex) -> Result<()> {
        let active: HashSet<_> = self.list()?.into_iter().collect();
        let trash: HashSet<_> = self.recently_deleted()?.into_iter().collect();
        for (id, state) in index.photo_states() {
            match state {
                PhotoState::Active if trash.contains(id) => self.restore_trashed_photo(id)?,
                PhotoState::Trash if active.contains(id) => self.trash_photo(id)?,
                PhotoState::Deleted => {
                    if active.contains(id) {
                        self.trash_photo(id)?;
                    }
                    if active.contains(id) || trash.contains(id) {
                        self.permanently_delete_trashed(id)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn store_sync_blob(&self, blob: &[u8]) -> Result<String> {
        let id = change_id(blob);
        let dir = self.root.join(DIRECTORY);
        fs::create_dir_all(&dir)?;
        let path = dir.join(&id);
        if path.try_exists()? {
            if read_bounded(&path, MAX_RECORD)? != blob {
                return Err(VaultError::Authentication);
            }
            return Ok(id);
        }
        let temporary = dir.join(format!("{}.partial", hex(&random::<16>()?)));
        write_new(&temporary, blob)?;
        if let Err(error) = fs::rename(&temporary, path) {
            let _ = fs::remove_file(temporary);
            return Err(error.into());
        }
        Ok(id)
    }
}

pub(super) fn change_id(blob: &[u8]) -> String {
    hex(&Sha256::digest(blob))
}

pub(super) fn valid_change_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

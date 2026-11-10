use super::*;
use crate::sync::{LibraryChange, MAX_RECORD, PhotoState, SyncIndex};
use std::collections::HashSet;

const DIRECTORY: &str = "sync-journal";
const MAX_ENTRIES: usize = 100_000;

impl LocalVault {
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
        let mut index = SyncIndex::default();
        for id in self.sync_entries()? {
            let blob = self.read_sync_blob(&id)?;
            index.apply(self.vault.decrypt_change(&blob)?)?;
        }
        Ok(index)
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

    fn store_sync_blob(&self, blob: &[u8]) -> Result<String> {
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

fn change_id(blob: &[u8]) -> String {
    hex(&Sha256::digest(blob))
}

fn valid_change_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

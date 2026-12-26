//! A catalog is a transport optimization, not a second source of truth.
//! Only independently authenticated records from the current inventory
//! may participate in planning. No preview mutates the local journal.
use super::journal::{MAX_ENTRIES, change_id, valid_change_id};
use super::*;
use crate::sync::MAX_RECORD;
use std::collections::BTreeSet;

const MAGIC: &[u8; 8] = b"SLTCAT01";
const STAGING: &str = "sync-staging-v1";

fn record_ids(data: &[u8]) -> Result<BTreeSet<&str>> {
    let mut ids = BTreeSet::new();
    for id in std::str::from_utf8(data)
        .map_err(|_| VaultError::InvalidFormat)?
        .lines()
    {
        if !valid_change_id(id) || ids.len() >= MAX_ENTRIES {
            return Err(VaultError::InvalidFormat);
        }
        ids.insert(id);
    }
    Ok(ids)
}

impl LocalVault {
    /// Pack existing encrypted journal records in hash order so an unchanged
    /// vault always produces the same bundle. Never publish pending local edits.
    pub(crate) fn pack_catalog(&mut self, uploaded: &[u8]) -> Result<Vec<u8>> {
        let remote = record_ids(uploaded)?;
        let local = self.sync_entries()?;
        if local.is_empty() || local.iter().any(|id| !remote.contains(id.as_str())) {
            return Ok(Vec::new());
        }
        let mut pack = MAGIC.to_vec();
        pack.extend_from_slice(&(local.len() as u32).to_le_bytes());
        for id in local {
            let blob = self.sync_envelope(&id)?;
            if pack.len() + 2 + blob.len() > MAX_MEDIA {
                return Ok(Vec::new());
            }
            pack.extend_from_slice(&(blob.len() as u16).to_le_bytes());
            pack.extend_from_slice(&blob);
        }
        Ok(pack)
    }

    fn unpack_catalog<'a>(&mut self, pack: &'a [u8]) -> Result<Vec<(String, &'a [u8])>> {
        let Some(mut bytes) = pack.strip_prefix(MAGIC) else {
            return Err(VaultError::InvalidFormat);
        };
        let mut count_bytes = [0_u8; 4];
        bytes.read_exact(&mut count_bytes)?;
        let count = u32::from_le_bytes(count_bytes) as usize;
        if pack.len() > MAX_MEDIA || count == 0 || count > MAX_ENTRIES || count > bytes.len() / 42 {
            return Err(VaultError::InvalidFormat);
        }
        let mut records = Vec::with_capacity(count);
        for _ in 0..count {
            let mut size_bytes = [0_u8; 2];
            bytes.read_exact(&mut size_bytes)?;
            let size = u16::from_le_bytes(size_bytes) as usize;
            let (record, rest) = bytes
                .split_at_checked(size)
                .ok_or(VaultError::InvalidFormat)?;
            self.vault.decrypt_change(record)?;
            let id = change_id(record);
            if let Some((previous, _)) = records.last()
                && previous >= &id
            {
                return Err(VaultError::InvalidFormat);
            }
            records.push((id, record));
            bytes = rest;
        }
        if !bytes.is_empty() {
            return Err(VaultError::InvalidFormat);
        }
        Ok(records)
    }

    pub(crate) fn stage_catalog(&mut self, pack: &[u8]) -> Result<Vec<u8>> {
        self.vault.session()?;
        // A malformed or cross-vault optional download is a cache miss. Check
        // every record before writing anything, and let the host fetch deltas.
        let records = match self.unpack_catalog(pack) {
            Ok(records) => records,
            Err(VaultError::Locked) => return Err(VaultError::Locked),
            Err(_) => return Ok(Vec::new()),
        };
        let local: BTreeSet<_> = self.sync_entries()?.into_iter().collect();
        let directory = self.root.join(STAGING);
        fs::create_dir_all(&directory)?;
        let mut ids = Vec::new();
        for (id, blob) in records {
            if !local.contains(&id) {
                stage_record(&directory, &id, blob)?;
                ids.push(id);
            }
        }
        Ok(ids.join("\n").into_bytes())
    }

    pub(crate) fn stage_delta(&mut self, blob: &[u8]) -> Result<Vec<u8>> {
        self.vault.decrypt_change(blob)?;
        let id = change_id(blob);
        let directory = self.root.join(STAGING);
        fs::create_dir_all(&directory)?;
        stage_record(&directory, &id, blob)?;
        Ok(id.into_bytes())
    }

    pub(super) fn staged_change(&self, id: &str) -> Result<Vec<u8>> {
        if !valid_change_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let blob = read_bounded(&self.root.join(STAGING).join(id), MAX_RECORD)?;
        if change_id(&blob) != id {
            return Err(VaultError::Authentication);
        }
        Ok(blob)
    }

    pub(crate) fn staged_ids(&mut self) -> Result<Vec<u8>> {
        self.vault.session()?;
        let directory = self.root.join(STAGING);
        if !directory.try_exists()? {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name.to_str().filter(|id| valid_change_id(id)) else {
                continue;
            };
            if !entry.file_type()?.is_file() {
                continue;
            }
            // Discard damaged, incomplete and wrong-vault cache entries. A
            // subsequent preview can fetch them again from the originals.
            match self
                .staged_change(id)
                .and_then(|blob| self.vault.decrypt_change(&blob))
            {
                Ok(_) => ids.push(id.to_owned()),
                Err(VaultError::Locked) => return Err(VaultError::Locked),
                Err(_) => {
                    let _ = fs::remove_file(entry.path());
                }
            }
            if ids.len() > MAX_ENTRIES {
                return Err(VaultError::TooLarge);
            }
        }
        ids.sort_unstable();
        Ok(ids.join("\n").into_bytes())
    }

    /// The caller supplies only the records present in its rechecked transfer
    /// plan. Accept retries of a previously committed batch after interruption.
    pub(crate) fn commit_staged(&mut self, data: &[u8], final_batch: bool) -> Result<Vec<u8>> {
        self.vault.session()?;
        let ids = record_ids(data)?;
        let _guard = self.lock_albums()?;
        let directory = self.root.join(STAGING);
        let last = if final_batch {
            ids.last().copied()
        } else {
            None
        };
        for id in ids {
            let path = directory.join(id);
            if path.try_exists()? {
                let blob = self.staged_change(id)?;
                self.vault.decrypt_change(&blob)?;
                // A stop after the last journal write, before the host starts
                // downloading photos, must still apply metadata-only edits.
                // Earlier batches leave missing IDs for the next comparison.
                if last == Some(id) {
                    self.begin_sync_apply()?;
                }
                self.store_sync_blob(&blob)?;
                let _ = fs::remove_file(path);
            } else {
                self.sync_envelope(id)?;
                if last == Some(id) {
                    self.begin_sync_apply()?;
                }
            }
        }
        Ok(Vec::new())
    }
}

/// Staging is a disposable ciphertext cache. Avoid one storage barrier per
/// fetch; commit_staged uses the regular durable journal write path. A crash
/// or truncated cache file is detected by the next staged_ids scan.
fn stage_record(directory: &Path, id: &str, blob: &[u8]) -> Result<()> {
    let path = directory.join(id);
    if read_bounded(&path, MAX_RECORD).is_ok_and(|existing| existing == blob) {
        return Ok(());
    }
    write_cache(&path, blob)
}

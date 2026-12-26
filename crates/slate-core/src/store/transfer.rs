use super::*;
use crate::sync::PhotoState;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Default, Serialize, Deserialize)]
pub struct PlanInput {
    pub remote_ids: BTreeSet<String>,
    pub changes: Vec<Vec<u8>>,
    pub photos: BTreeMap<String, String>,
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct SyncPlan {
    pub upload_records: Vec<String>,
    pub download_records: usize,
    pub upload_photos: Vec<String>,
    pub download_photos: Vec<String>,
    pub missing_photos: Vec<String>,
    pub conflicts: Vec<String>,
}
#[derive(Default, Serialize, Deserialize)]
struct Hashes {
    entries: BTreeMap<String, HashEntry>,
}
#[derive(Serialize, Deserialize)]
struct HashEntry {
    size: u64,
    modified: u128,
    checksum: String,
}
#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub photos: BTreeMap<String, String>,
    pub verified: usize,
    pub reused: usize,
}
impl LocalVault {
    pub(super) fn read_private_state<T: DeserializeOwned>(
        &mut self,
        name: &str,
        limit: usize,
    ) -> Result<Option<T>> {
        let session = self.vault.session()?;
        let path = self.root.join(name);
        if !path.try_exists()? {
            return Ok(None);
        }
        let encrypted = read_bounded(&path, limit)?;
        let plain = open(
            &session.master,
            &encrypted,
            &slot_aad(name.as_bytes(), &session.vault_id),
        )?;
        Ok(Some(
            serde_json::from_slice(&plain).map_err(|_| VaultError::InvalidFormat)?,
        ))
    }
    pub(super) fn write_private_state<T: Serialize>(
        &mut self,
        name: &str,
        value: &T,
        limit: usize,
    ) -> Result<()> {
        let session = self.vault.session()?;
        let plain =
            Zeroizing::new(serde_json::to_vec(value).map_err(|_| VaultError::InvalidFormat)?);
        let encrypted = seal(
            &session.master,
            &plain,
            &slot_aad(name.as_bytes(), &session.vault_id),
        )?;
        if encrypted.len() > limit {
            return Err(VaultError::TooLarge);
        }
        let temporary = self.root.join(format!("{}.partial", hex(&random::<16>()?)));
        write_new(&temporary, &encrypted)?;
        replace_metadata_file(&temporary, &self.root.join(name))?;
        Ok(())
    }
    /// Reuse an authenticated checksum only while immutable ciphertext's file metadata matches.
    pub fn backup_manifest(&mut self, full: bool) -> Result<Manifest> {
        self.backup_manifest_subset(None, full)
    }
    pub fn backup_manifest_needed(&mut self) -> Result<Vec<String>> {
        let hashes: Hashes = self
            .read_private_state("backup-hash-cache", 4 * 1024 * 1024)
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut needed = Vec::new();
        for id in self.list()? {
            let meta = fs::metadata(self.root.join(format!("{id}.vobj")))?;
            let modified = meta
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| VaultError::Io)?
                .as_nanos();
            if hashes
                .entries
                .get(&id)
                .is_none_or(|v| v.size != meta.len() || v.modified != modified)
            {
                needed.push(id);
            }
        }
        Ok(needed)
    }
    pub fn warm_backup_manifest(&mut self, ids: &[String], full: bool) -> Result<Manifest> {
        self.backup_manifest_subset(Some(ids), full)
    }
    fn backup_manifest_subset(
        &mut self,
        selected: Option<&[String]>,
        full: bool,
    ) -> Result<Manifest> {
        let mut hashes: Hashes = self
            .read_private_state("backup-hash-cache", 4 * 1024 * 1024)
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut output = Manifest {
            photos: BTreeMap::new(),
            verified: 0,
            reused: 0,
        };
        let all: BTreeSet<_> = self.list()?.into_iter().collect();
        hashes.entries.retain(|id, _| all.contains(id));
        let ids = if let Some(selected) = selected {
            if selected.iter().any(|id| !all.contains(id)) {
                return Err(VaultError::InvalidFormat);
            }
            selected.to_vec()
        } else {
            all.into_iter().collect()
        };
        for id in ids {
            let meta = fs::metadata(self.root.join(format!("{id}.vobj")))?;
            let modified = meta
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| VaultError::Io)?
                .as_nanos();
            let cached = hashes
                .entries
                .get(&id)
                .filter(|v| !full && v.size == meta.len() && v.modified == modified);
            let checksum = if let Some(cached) = cached {
                output.reused += 1;
                cached.checksum.clone()
            } else {
                let blob = self.sync_photo(&id)?;
                let checksum = format!("{:x}", md5::compute(&blob));
                hashes.entries.insert(
                    id.clone(),
                    HashEntry {
                        size: meta.len(),
                        modified,
                        checksum: checksum.clone(),
                    },
                );
                output.verified += 1;
                checksum
            };
            output.photos.insert(id, checksum);
        }
        if output.verified > 0 || full {
            self.write_private_state("backup-hash-cache", &hashes, 4 * 1024 * 1024)?;
        }
        Ok(output)
    }
    pub fn transfer_plan(&mut self, input: PlanInput) -> Result<SyncPlan> {
        self.capture_sync_changes()?;
        let local: BTreeSet<_> = self.sync_entries()?.into_iter().collect();
        let mut index = self.sync_index()?;
        let mut incoming = BTreeSet::new();
        for blob in &input.changes {
            let id = hex(&Sha256::digest(blob));
            if !input.remote_ids.contains(&id)
                || local.contains(&id)
                || !incoming.insert(id.clone())
            {
                return Err(VaultError::InvalidFormat);
            }
            index.apply(self.vault.decrypt_change(blob)?)?;
        }
        // New transports stage encrypted records before preview. The current
        // Drive inventory, never a cached catalog, determines the exact set.
        for id in input.remote_ids.difference(&local) {
            if !incoming.contains(id) {
                let blob = self.staged_change(id)?;
                index.apply(self.vault.decrypt_change(&blob)?)?;
            }
        }
        let manifest = self.backup_manifest(false)?;
        let present: BTreeSet<_> = self
            .list()?
            .into_iter()
            .chain(self.recently_deleted()?)
            .collect();
        let mut plan = SyncPlan {
            upload_records: local.difference(&input.remote_ids).cloned().collect(),
            download_records: input.remote_ids.difference(&local).count(),
            ..SyncPlan::default()
        };
        for (id, state) in index.photo_states() {
            if state == PhotoState::Deleted {
                continue;
            }
            if let Some(checksum) = manifest.photos.get(id) {
                if state != PhotoState::Active {
                    continue;
                }
                match input.photos.get(id) {
                    None => plan.upload_photos.push(id.into()),
                    Some(remote) if remote != checksum => plan.conflicts.push(id.into()),
                    _ => {}
                }
            } else if !present.contains(id) {
                if input.photos.contains_key(id) {
                    plan.download_photos.push(id.into());
                } else if state == PhotoState::Active {
                    plan.missing_photos.push(id.into());
                }
            }
        }
        Ok(plan)
    }
    pub fn queue_backup_removals(&mut self, ids: &[String]) -> Result<()> {
        let trash: BTreeSet<_> = self.recently_deleted()?.into_iter().collect();
        if ids.iter().any(|id| !trash.contains(id)) {
            return Err(VaultError::InvalidFormat);
        }
        self.capture_sync_changes()?;
        let mut pending: BTreeSet<String> = self
            .read_private_state("backup-removals", 1024 * 1024)?
            .unwrap_or_default();
        pending.extend(ids.iter().cloned());
        if pending.len() > 10_000 {
            return Err(VaultError::TooLarge);
        }
        self.write_private_state("backup-removals", &pending, 1024 * 1024)
    }
    /// Publish only queued permanent-deletion intents before removing their cloud objects.
    pub fn recover_cloud_photo(&mut self, id: &str, data: &[u8]) -> Result<bool> {
        if self
            .list()?
            .iter()
            .chain(self.recently_deleted()?.iter())
            .any(|photo| photo == id)
        {
            return Ok(false);
        }
        if self.list()?.len() >= 10_000 {
            return Err(VaultError::TooLarge);
        }
        self.capture_sync_changes()?;
        if self.sync_index()?.photo_state(id) == Some(PhotoState::Deleted) {
            let photo = self.read_encrypted_backup(id, data)?;
            self.import(&photo.name, &photo.bytes)?;
        } else {
            self.restore_encrypted_object(id, data)?;
        }
        self.capture_sync_changes()?;
        Ok(true)
    }
    pub fn backup_removal_records(&mut self) -> Result<Vec<String>> {
        self.capture_sync_changes()?;
        let pending: BTreeSet<_> = self.pending_backup_removals()?.into_iter().collect();
        let mut records = Vec::new();
        for id in self.sync_entries()? {
            let blob = self.sync_envelope(&id)?;
            if let crate::sync::LibraryChange::Photo {
                id: photo,
                state: PhotoState::Deleted,
            } = self.vault.decrypt_change(&blob)?.change
                && pending.contains(&photo)
            {
                records.push(id);
            }
        }
        Ok(records)
    }
    pub fn pending_backup_removals(&mut self) -> Result<Vec<String>> {
        Ok(self
            .read_private_state::<BTreeSet<String>>("backup-removals", 1024 * 1024)?
            .unwrap_or_default()
            .into_iter()
            .collect())
    }
    pub fn acknowledge_backup_removals(&mut self, ids: &[String]) -> Result<()> {
        let mut pending: BTreeSet<_> = self.pending_backup_removals()?.into_iter().collect();
        for id in ids {
            pending.remove(id);
        }
        self.write_private_state("backup-removals", &pending, 1024 * 1024)
    }
}

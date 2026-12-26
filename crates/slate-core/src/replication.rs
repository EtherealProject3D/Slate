//! Shared sync operation boundary for hosts that keep vault keys on a UI or
//! vault worker thread while Drive requests run separately.
use crate::*;

impl LocalVault {
    pub fn replication_command(&mut self, op: u32, name: &str, data: &[u8]) -> Result<Vec<u8>> {
        match op {
            96 => self.pack_catalog(data),
            97 => self.stage_catalog(data),
            98 => self.staged_ids(),
            99 => self.stage_delta(data),
            100 => self.commit_staged(data, name != "more"),
            101..=104 => self.android_preview_command(op, name, data),
            95 => Ok(vec![u8::from(self.recover_cloud_photo(name, data)?)]),
            94 => {
                self.remove_main_album(name)?;
                Ok(Vec::new())
            }
            80 => serde_json::to_vec(&self.backup_manifest(name == "full")?)
                .map_err(|_| VaultError::InvalidFormat),
            81 => {
                if name == "journal" {
                    self.verify_sync_index()?;
                    return Ok(Vec::new());
                }
                if !name.is_empty() {
                    if self.list()?.iter().any(|id| id == name) {
                        self.warm_backup_manifest(&[name.into()], true)?;
                    } else {
                        self.sync_photo(name)?;
                    }
                    return Ok(Vec::new());
                }
                self.verify_sync_index()?;
                serde_json::to_vec(&self.backup_manifest(true)?)
                    .map_err(|_| VaultError::InvalidFormat)
            }
            83 => Ok(self.backup_manifest_needed()?.join("\n").into_bytes()),
            84 => {
                let ids: Vec<_> = std::str::from_utf8(data)
                    .map_err(|_| VaultError::InvalidFormat)?
                    .lines()
                    .map(str::to_owned)
                    .collect();
                self.warm_backup_manifest(&ids, name == "full")?;
                Ok(Vec::new())
            }
            82 => {
                let input: crate::store::PlanInput =
                    serde_json::from_slice(data).map_err(|_| VaultError::InvalidFormat)?;
                serde_json::to_vec(&self.transfer_plan(input)?)
                    .map_err(|_| VaultError::InvalidFormat)
            }
            93 => Ok(self.backup_removal_records()?.join("\n").into_bytes()),
            90 => {
                let ids: Vec<String> = std::str::from_utf8(data)
                    .map_err(|_| VaultError::InvalidFormat)?
                    .lines()
                    .map(str::to_owned)
                    .collect();
                self.queue_backup_removals(&ids)?;
                Ok(Vec::new())
            }
            91 => Ok(self.pending_backup_removals()?.join("\n").into_bytes()),
            92 => {
                let ids: Vec<String> = std::str::from_utf8(data)
                    .map_err(|_| VaultError::InvalidFormat)?
                    .lines()
                    .map(str::to_owned)
                    .collect();
                self.acknowledge_backup_removals(&ids)?;
                Ok(Vec::new())
            }
            78 => Ok(self.list()?.join("\n").into_bytes()),
            77 => Ok(self
                .backup_cleanup_candidates()?
                .into_iter()
                .map(|(id, state)| {
                    format!(
                        "{id}\t{}",
                        if state == crate::sync::PhotoState::Trash {
                            "trash"
                        } else {
                            "deleted"
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
                .into_bytes()),
            47 => Ok(self.cloud_namespace()?.into_bytes()),
            48 => Ok(vec![u8::from(
                self.read_encrypted_backup(name, data).is_ok(),
            )]),

            44 => {
                self.begin_sync_apply()?;
                Ok(Vec::new())
            }
            45 => {
                self.resume_sync()?;
                Ok(Vec::new())
            }
            42 => {
                self.enable_sync()?;
                Ok(Vec::new())
            }
            43 => Ok(vec![u8::from(self.sync_enabled()?)]),
            33 => Ok(self.vault.sync_id()?.into_bytes()),
            34 => {
                self.capture_sync_changes()?;
                Ok(self.sync_entries()?.join("\n").into_bytes())
            }
            35 => self.sync_envelope(name),
            36 => Ok(self.receive_sync_change(data)?.into_bytes()),
            37 => Ok(self.sync_photo_ids()?.join("\n").into_bytes()),
            38 => self.sync_photo(name),
            39 => {
                self.finish_sync()?;
                Ok(Vec::new())
            }
            40 => Ok(self
                .list()?
                .into_iter()
                .chain(self.recently_deleted()?)
                .collect::<Vec<_>>()
                .join("\n")
                .into_bytes()),
            41 => Ok(vec![u8::from(self.restore_encrypted_object(name, data)?)]),
            _ => Err(VaultError::InvalidFormat),
        }
    }
}

impl LocalVault {
    /// Stable, non-descriptive folder name shared only by devices of this vault.
    pub fn cloud_namespace(&mut self) -> Result<String> {
        use sha2::{Digest, Sha256};
        let id = self.vault.sync_id()?;
        Ok(hex(&Sha256::digest(format!("slate-cloud-folder-v1:{id}"))))
    }
}

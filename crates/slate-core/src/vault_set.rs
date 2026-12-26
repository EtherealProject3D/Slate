//! Device-local routing for PIN vaults. A PIN is verified against the same
//! authenticated header used to unlock the vault. There is no PIN index.

use crate::{
    HEADER_LEN, LocalVault, Result, UnlockKind, Vault, VaultError, hex, pairing::PairingJoin,
    random, read_bounded,
};
use std::{
    fs,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const MAX_VAULTS: usize = 8;
const SECONDARY: &str = "linked-vaults";

pub struct VaultSet {
    root: PathBuf,
}

impl VaultSet {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Route a PIN without changing the primary vault or its on-disk location.
    pub fn unlock_pin(&self, pin: &[u8], device: &[u8; 32]) -> Result<LocalVault> {
        UnlockKind::Pin.validate(pin)?;
        let _guard = self.lock_index()?;
        self.matching_pin(&self.paths()?, pin, device)?
            .ok_or(VaultError::Authentication)
    }

    pub fn has_pin_vault(&self) -> Result<bool> {
        for path in self.paths()? {
            if LocalVault::new(path).unlock_kind()? == Some(UnlockKind::Pin) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn create_pin(
        &self,
        pin: &[u8],
        device: &[u8; 32],
    ) -> Result<(LocalVault, Zeroizing<String>)> {
        let _guard = self.lock_index()?;
        let mut store = self.empty_slot(pin, device)?;
        let recovery = store.create_with(UnlockKind::Pin, pin, device)?;
        Ok((store, recovery))
    }

    /// Recover only the vault that authenticates this recovery key.
    pub fn recover_pin(
        &self,
        recovery: &[u8],
        new_pin: &[u8],
        device: &[u8; 32],
    ) -> Result<(LocalVault, Zeroizing<String>)> {
        UnlockKind::Pin.validate(new_pin)?;
        let _guard = self.lock_index()?;
        let paths = self.paths()?;
        let mut matched = None;
        for path in &paths {
            let header = read_bounded(&path.join("vault.header"), HEADER_LEN)?;
            match Vault::verify_recovery_source(&header, recovery) {
                Ok(()) if matched.is_none() => matched = Some(path),
                Ok(()) => return Err(VaultError::Authentication),
                Err(VaultError::Authentication) => {}
                Err(error) => return Err(error),
            }
        }
        let target = matched.ok_or(VaultError::Authentication)?;
        let other: Vec<_> = paths
            .iter()
            .filter(|path| *path != target)
            .cloned()
            .collect();
        if self.matching_pin(&other, new_pin, device)?.is_some() {
            return Err(VaultError::DuplicatePin);
        }
        let mut store = LocalVault::new(target);
        let new_recovery = store.recover_with(recovery, UnlockKind::Pin, new_pin, device)?;
        Ok((store, new_recovery))
    }

    pub fn accept_link(
        &self,
        join: PairingJoin,
        approval: &[u8],
        pin: &[u8],
        device: &[u8; 32],
    ) -> Result<LocalVault> {
        let _guard = self.lock_index()?;
        if let Some(mut previous) = self.matching_pin(&self.paths()?, pin, device)? {
            // Staging is excluded from enumeration. The redirect publishes it
            // only after every local photo and album has been copied.
            let slot = format!("_{}", hex(&random::<16>()?));
            let mut paired = LocalVault::new(self.root.join(SECONDARY).join(&slot));
            join.accept(&mut paired, approval, pin, device)?;
            if paired.vault.sync_id()? == previous.vault.sync_id()? {
                return Ok(previous);
            }
            paired.copy_library_from(&mut previous)?;
            previous.redirect_to_paired(&slot)?;
            return Ok(paired);
        }
        let mut store = self.empty_slot(pin, device)?;
        join.accept(&mut store, approval, pin, device)?;
        Ok(store)
    }

    /// Connect without merging an unrelated vault that happens to use this PIN.
    pub fn connect_link(
        &self,
        join: PairingJoin,
        approval: &[u8],
        source_pin: &[u8],
        local_pin: &[u8],
        device: &[u8; 32],
    ) -> Result<LocalVault> {
        let _guard = self.lock_index()?;
        if let Some(mut existing) = self.matching_pin(&self.paths()?, local_pin, device)? {
            let staging = self
                .root
                .join(SECONDARY)
                .join(format!("_{}", hex(&random::<16>()?)));
            let mut candidate = LocalVault::new(&staging);
            let result =
                join.accept_with_pin(&mut candidate, approval, source_pin, local_pin, device);
            let same = result.is_ok() && candidate.vault.sync_id()? == existing.vault.sync_id()?;
            let _ = fs::remove_dir_all(&staging);
            result?;
            return if same {
                Ok(existing)
            } else {
                Err(VaultError::DuplicatePin)
            };
        }
        let mut store = self.empty_slot(local_pin, device)?;
        join.accept_with_pin(&mut store, approval, source_pin, local_pin, device)?;
        Ok(store)
    }

    pub(crate) fn accept_connected(
        &self,
        material: &[u8],
        pin: &[u8],
        factor: &[u8; 32],
    ) -> Result<LocalVault> {
        let _guard = self.lock_index()?;
        if material.len() != 144 {
            return Err(VaultError::InvalidFormat);
        }
        if let Some(mut existing) = self.matching_pin(&self.paths()?, pin, factor)? {
            return if existing.vault.sync_id()? == hex(&material[8..24]) {
                Ok(existing)
            } else {
                Err(VaultError::DuplicatePin)
            };
        }
        let mut destination = self.empty_slot(pin, factor)?;
        crate::device_connect::install_material(&mut destination, material, pin, factor)?;
        Ok(destination)
    }

    /// Remove only the authenticated current vault; retain shared device/Drive settings.
    pub fn remove_current(&self, current: &mut LocalVault) -> Result<()> {
        if !current.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        let _guard = self.lock_index()?;
        let target = current.storage_root().to_owned();
        if !self.paths()?.contains(&target) {
            return Err(VaultError::InvalidFormat);
        }
        let mut roots = vec![target.clone()];
        if header_exists(&self.root)? && self.resolve_route(&self.root)? == target {
            roots.push(self.root.clone());
        }
        let secondary = self.root.join(SECONDARY);
        if secondary.try_exists()? {
            for entry in fs::read_dir(&secondary)? {
                let path = entry?.path();
                if path.is_dir() && header_exists(&path)? && self.resolve_route(&path)? == target {
                    roots.push(path);
                }
            }
        }
        roots.sort();
        roots.dedup();
        current.vault.lock();
        for root in roots {
            if root == self.root {
                for entry in fs::read_dir(&root)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    let Some(name) = name.to_str() else {
                        continue;
                    };
                    let owned = name.ends_with(".vobj")
                        || matches!(
                            name,
                            "vault.header"
                                | "vault.redirect"
                                | "albums.vcat"
                                | "sync-enabled"
                                | "sync-snapshot"
                                | "sync-index-cache"
                                | "backup-hash-cache"
                                | "backup-removals"
                                | "sync-device"
                                | "sync-applying"
                        );
                    if owned && entry.file_type()?.is_file() {
                        fs::remove_file(entry.path())?;
                    }
                }
                for directory in [
                    "recently-deleted",
                    "sync-journal",
                    "sync-staging-v1",
                    "android-thumbnails-v1",
                    "windows-thumbnails-v1",
                ] {
                    let directory = root.join(directory);
                    if directory.try_exists()? {
                        fs::remove_dir_all(directory)?;
                    }
                }
            } else if root.parent() == Some(secondary.as_path())
                && !fs::symlink_metadata(&root)?.file_type().is_symlink()
            {
                fs::remove_dir_all(root)?;
            } else {
                return Err(VaultError::InvalidFormat);
            }
        }
        Ok(())
    }

    fn matching_pin(
        &self,
        paths: &[PathBuf],
        pin: &[u8],
        device: &[u8; 32],
    ) -> Result<Option<LocalVault>> {
        let mut found = None;
        for path in paths {
            let mut store = LocalVault::new(path);
            if store.unlock_kind()? != Some(UnlockKind::Pin) {
                continue;
            }
            match store.unlock(pin, device) {
                Ok(()) if found.is_none() => found = Some(store),
                Ok(()) => return Err(VaultError::DuplicatePin),
                Err(VaultError::Authentication) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(found)
    }

    fn empty_slot(&self, pin: &[u8], device: &[u8; 32]) -> Result<LocalVault> {
        UnlockKind::Pin.validate(pin)?;
        let paths = self.paths()?;
        if self.matching_pin(&paths, pin, device)?.is_some() {
            return Err(VaultError::DuplicatePin);
        }
        if paths.len() >= MAX_VAULTS {
            return Err(VaultError::VaultLimit);
        }
        let root = if paths.is_empty() {
            self.root.clone()
        } else {
            self.root.join(SECONDARY).join(hex(&random::<16>()?))
        };
        Ok(LocalVault::new(root))
    }

    fn lock_index(&self) -> Result<fs::File> {
        fs::create_dir_all(&self.root)?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("vault-set.lock"))?;
        file.try_lock().map_err(|_| VaultError::Io)?;
        Ok(file)
    }

    fn paths(&self) -> Result<Vec<PathBuf>> {
        let mut result = Vec::new();
        if header_exists(&self.root)? {
            result.push(self.resolve_route(&self.root)?);
        }
        let secondary = self.root.join(SECONDARY);
        if !secondary.try_exists()? {
            return Ok(result);
        }
        for entry in fs::read_dir(secondary)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if entry.file_type()?.is_dir()
                && name.len() == 32
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                && header_exists(&entry.path())?
            {
                if result.len() >= MAX_VAULTS {
                    return Err(VaultError::VaultLimit);
                }
                result.push(self.resolve_route(&entry.path())?);
            }
        }
        result.sort_unstable();
        result.dedup();
        Ok(result)
    }

    fn resolve_route(&self, path: &Path) -> Result<PathBuf> {
        let mut current = path.to_owned();
        let mut visited = std::collections::HashSet::new();
        for _ in 0..32 {
            if !visited.insert(current.clone()) {
                return Err(VaultError::InvalidFormat);
            }
            let redirect = current.join("vault.redirect");
            if !redirect.try_exists()? {
                return Ok(current);
            }
            let bytes = read_bounded(&redirect, 33)?;
            let slot = std::str::from_utf8(&bytes).map_err(|_| VaultError::InvalidFormat)?;
            if slot.len() != 33
                || !slot.starts_with('_')
                || !slot.as_bytes()[1..]
                    .iter()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
            {
                return Err(VaultError::InvalidFormat);
            }
            current = self.root.join(SECONDARY).join(slot);
            if !header_exists(&current)? {
                return Err(VaultError::InvalidFormat);
            }
        }
        Err(VaultError::InvalidFormat)
    }
}

fn header_exists(root: &Path) -> Result<bool> {
    Ok(root.join("vault.header").try_exists()?)
}

use crate::*;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

mod albums;
mod android_previews;
mod catalog;
mod journal;
pub(crate) mod reader;
pub use reader::{PhotoReadPermit, PhotoReadTicket};
mod transfer;
pub use albums::AlbumCatalog;
pub use transfer::{PlanInput, SyncPlan};

/// Only ciphertext is persisted. Use an app-private directory, never a sync folder.
pub struct LocalVault {
    pub vault: Vault,
    root: PathBuf,
}
impl LocalVault {
    pub fn storage_root(&self) -> &Path {
        &self.root
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            vault: Vault::default(),
            root: root.into(),
        }
    }
    pub fn exists(&self) -> bool {
        self.root.join("vault.header").exists()
    }

    pub fn photo_created(&self, id: &str) -> Result<std::time::SystemTime> {
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        Ok(fs::metadata(self.root.join(format!("{id}.vobj")))?.created()?)
    }
    pub(crate) fn pairing_header(&mut self) -> Result<Vec<u8>> {
        let id = self.vault.session()?.vault_id;
        let header = read_bounded(&self.root.join("vault.header"), HEADER_LEN)?;
        if header.get(8..24) != Some(id.as_slice()) {
            return Err(VaultError::Authentication);
        }
        Ok(header)
    }

    pub(crate) fn install_paired_header(&mut self, header: &[u8], vault: Vault) -> Result<()> {
        fs::create_dir_all(&self.root)?;
        write_new(&self.root.join("vault.header"), header)?;
        self.vault = vault;
        Ok(())
    }
    pub fn create(&mut self, pass: &[u8], device: &[u8; 32]) -> Result<Zeroizing<String>> {
        self.create_with(UnlockKind::Passphrase, pass, device)
    }
    pub fn create_with(
        &mut self,
        kind: UnlockKind,
        pass: &[u8],
        device: &[u8; 32],
    ) -> Result<Zeroizing<String>> {
        self.vault.lock();
        fs::create_dir_all(&self.root)?;
        let (header, recovery, vault) = Vault::create_with(kind, pass, device)?;
        write_new(&self.root.join("vault.header"), &header)?;
        self.vault = vault;
        Ok(recovery)
    }
    pub fn unlock_kind(&self) -> Result<Option<UnlockKind>> {
        let path = self.root.join("vault.header");
        if !path.try_exists()? {
            return Ok(None);
        }
        let header = read_bounded(&path, HEADER_LEN)?;
        UnlockKind::from_header(&header).map(Some)
    }
    pub fn unlock(&mut self, pass: &[u8], device: &[u8; 32]) -> Result<()> {
        self.vault.lock();
        let header = read_bounded(&self.root.join("vault.header"), HEADER_LEN)?;
        self.vault.unlock(&header, pass, device)?;
        self.resume_sync()
    }
    pub fn recover(
        &mut self,
        recovery: &[u8],
        pass: &[u8],
        device: &[u8; 32],
    ) -> Result<Zeroizing<String>> {
        self.recover_with(recovery, UnlockKind::Passphrase, pass, device)
    }
    pub fn recover_with(
        &mut self,
        recovery: &[u8],
        kind: UnlockKind,
        pass: &[u8],
        device: &[u8; 32],
    ) -> Result<Zeroizing<String>> {
        self.vault.lock();
        let header = read_bounded(&self.root.join("vault.header"), HEADER_LEN)?;
        let (next, recovery, vault) = Vault::recover_with(&header, recovery, kind, pass, device)?;
        let temp = self.root.join(format!("{}.tmp", hex(&random::<16>()?)));
        write_new(&temp, &next)?;
        fs::rename(temp, self.root.join("vault.header"))?;
        self.vault = vault;
        Ok(recovery)
    }
    pub fn import(&mut self, name: &str, media: &[u8]) -> Result<String> {
        let object = self.vault.import(name, media)?;
        let id = object.id();
        write_new(&self.root.join(format!("{id}.vobj")), object.envelope())?;
        Ok(id)
    }
    pub fn list(&mut self) -> Result<Vec<String>> {
        if !self.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let name = entry?.file_name();
            let name = name.to_string_lossy();
            if let Some(id) = name.strip_suffix(".vobj")
                && valid_id(id)
            {
                if ids.len() >= 10_000 {
                    return Err(VaultError::TooLarge);
                }
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }
    /// Return an authenticated encrypted object for cloud transport.
    ///
    /// This API never exposes decrypted media to the transfer layer.
    /// The caller must not upload the device-bound vault header or DPAPI secrets.
    pub fn encrypted_object(&mut self, id: &str) -> Result<Vec<u8>> {
        if !self.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let blob = read_bounded(&self.root.join(format!("{id}.vobj")), MAX_ENVELOPE)?;
        if blob.len() < 40 || hex(&blob[24..40]) != id {
            return Err(VaultError::Authentication);
        }
        // Verify the AEAD tag before allowing the ciphertext to leave this device.
        // Plaintext is dropped immediately; only ciphertext is returned.
        let _verified = self.vault.decrypt(&blob)?;
        Ok(blob)
    }

    /// Restore a downloaded encrypted object into this *unlocked* vault.
    ///
    /// Authenticate before writing. Existing objects are never overwritten,
    /// and no plaintext is persisted. This does not restore vault keys or headers.
    pub fn restore_encrypted_object(&mut self, id: &str, blob: &[u8]) -> Result<bool> {
        let _verified = self.inspect_encrypted_object(id, blob)?;
        let _album_lock = self.lock_albums()?;
        let filename = format!("{id}.vobj");
        let path = self.root.join(&filename);
        if path.try_exists()? {
            let existing = read_bounded(&path, MAX_ENVELOPE)?;
            return if existing == blob {
                Ok(false)
            } else {
                Err(VaultError::Authentication)
            };
        }
        if self
            .root
            .join("recently-deleted")
            .join(filename)
            .try_exists()?
        {
            return Ok(false);
        }
        write_new(&path, blob)?;
        Ok(true)
    }

    /// Authenticate a backup with its original recovery key, then encrypt the
    /// recovered photo under this vault. The derived ID makes retries safe.
    pub fn import_recovered_backup(
        &mut self,
        id: &str,
        blob: &[u8],
        header: &[u8],
        recovery: &[u8],
    ) -> Result<bool> {
        self.vault.session()?;
        if !valid_id(id) || blob.len() < 40 || hex(&blob[24..40]) != id {
            return Err(VaultError::InvalidFormat);
        }
        let mut source = Vault::open_recovery_source(header, recovery)?;
        let photo = source.decrypt(blob)?;
        self.save_reencrypted_photo(&photo, &blob[8..40])
    }

    /// Copy active photos from another unlocked local vault. The originals
    /// and their vault stay available, and repeating a copy skips existing data.
    pub fn copy_photos_from(&mut self, source: &mut Self) -> Result<usize> {
        let same_vault = self.vault.session()?.vault_id == source.vault.session()?.vault_id;
        let mut copied = 0;
        for id in source.list()? {
            let blob = source.encrypted_object(&id)?;
            let added = if same_vault {
                self.restore_encrypted_object(&id, &blob)?
            } else {
                let photo = source.vault.decrypt(&blob)?;
                self.save_reencrypted_photo(&photo, &blob[8..40])?
            };
            copied += usize::from(added);
        }
        Ok(copied)
    }

    /// Bring an existing device library into a newly paired vault. Source
    /// files remain available for recovery after the routing switch.
    pub(crate) fn copy_library_from(&mut self, source: &mut Self) -> Result<()> {
        let source_catalog = source.albums()?;
        for name in source_catalog.names() {
            self.add_album(name)?;
        }
        for (ids, trash) in [(source.list()?, false), (source.recently_deleted()?, true)] {
            for id in ids {
                let blob = source.sync_photo(&id)?;
                let photo = source.vault.decrypt(&blob)?;
                self.save_reencrypted_photo(&photo, &blob[8..40])?;
                let target = self.reencrypted_id(&blob[8..40])?;
                if let Some(album) = source_catalog
                    .album_for(&id)
                    .and_then(|row| source_catalog.names().get(row))
                {
                    self.move_to_named_album(std::slice::from_ref(&target), album)?;
                }
                if trash {
                    self.trash_photo(&target)?;
                }
            }
        }
        Ok(())
    }

    fn reencrypted_id(&mut self, source_id: &[u8]) -> Result<String> {
        let digest = Sha256::new()
            .chain_update(b"slate-recovered-photo-v1")
            .chain_update(self.vault.session()?.vault_id)
            .chain_update(source_id)
            .finalize();
        Ok(hex(&digest[..16]))
    }

    pub(crate) fn redirect_to_paired(&self, slot: &str) -> Result<()> {
        write_new(&self.root.join("vault.redirect"), slot.as_bytes())
    }

    fn save_reencrypted_photo(&mut self, photo: &Photo, source_id: &[u8]) -> Result<bool> {
        let target_vault = self.vault.session()?.vault_id;
        let digest = Sha256::new()
            .chain_update(b"slate-recovered-photo-v1")
            .chain_update(target_vault)
            .chain_update(source_id)
            .finalize();
        let new_id: [u8; 16] = digest[..16]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?;
        let id = hex(&new_id);
        let _album_lock = self.lock_albums()?;
        let path = self.root.join(format!("{id}.vobj"));
        if path.try_exists()? {
            let _ = self.read(&id)?;
            return Ok(false);
        }
        if self
            .root
            .join("recently-deleted")
            .join(format!("{id}.vobj"))
            .try_exists()?
        {
            let _ = self.read_trashed(&id)?;
            return Ok(false);
        }
        let encrypted = self
            .vault
            .import_with_id(&photo.name, &photo.bytes, new_id)?;
        write_new(&path, encrypted.envelope())?;
        Ok(true)
    }

    /// Read the original filename from an authenticated backup without restoring it.
    pub fn inspect_encrypted_object(&mut self, id: &str, blob: &[u8]) -> Result<Zeroizing<String>> {
        Ok(self.read_encrypted_backup(id, blob)?.name)
    }

    /// Preview an authenticated cloud object without writing it into the vault.
    pub fn read_encrypted_backup(&mut self, id: &str, blob: &[u8]) -> Result<Photo> {
        if !self.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        if !valid_id(id) || blob.len() > MAX_ENVELOPE || blob.len() < 40 || hex(&blob[24..40]) != id
        {
            return Err(VaultError::InvalidFormat);
        }
        self.vault.decrypt(blob)
    }

    /// Move a photo to the encrypted Recently Deleted area without changing its
    /// encrypted bytes or its album membership. Does not delete cloud backups.
    pub fn trash_photo(&mut self, id: &str) -> Result<()> {
        if !self.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let _album_lock = self.lock_albums()?;
        // Authenticate before moving, so corrupted objects are not silently archived.
        let _ = self.encrypted_object(id)?;
        let trash = self.root.join("recently-deleted");
        fs::create_dir_all(&trash)?;
        let target = trash.join(format!("{id}.vobj"));
        if target.try_exists()? {
            return Err(VaultError::InvalidFormat);
        }
        // A durable deletion timestamp is created before moving the ciphertext.
        // Legacy trash without a timestamp is never silently purged.
        let stamp = trash.join(format!("{id}.deleted-at"));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| VaultError::InvalidFormat)?
            .as_secs();
        write_new(&stamp, now.to_string().as_bytes())?;
        if let Err(error) = fs::rename(self.root.join(format!("{id}.vobj")), target) {
            let _ = fs::remove_file(stamp);
            return Err(error.into());
        }
        Ok(())
    }

    /// List encrypted photos in Recently Deleted. The UI may calculate retention
    /// from file metadata; no automatic deletion is performed by this method.
    pub fn recently_deleted(&mut self) -> Result<Vec<String>> {
        if !self.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        let trash = self.root.join("recently-deleted");
        if !trash.try_exists()? {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for entry in fs::read_dir(trash)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(id) = name.strip_suffix(".vobj")
                && valid_id(id)
            {
                if ids.len() >= 10_000 {
                    return Err(VaultError::TooLarge);
                }
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Restore an encrypted photo from Recently Deleted to its original vault.
    pub fn restore_trashed_photo(&mut self, id: &str) -> Result<()> {
        if !self.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let source = self
            .root
            .join("recently-deleted")
            .join(format!("{id}.vobj"));
        let blob = read_bounded(&source, MAX_ENVELOPE)?;
        if blob.len() < 40 || hex(&blob[24..40]) != id {
            return Err(VaultError::Authentication);
        }
        let _ = self.vault.decrypt(&blob)?;
        let _album_lock = self.lock_albums()?;
        let target = self.root.join(format!("{id}.vobj"));
        if target.try_exists()? {
            return Err(VaultError::InvalidFormat);
        }
        fs::rename(source, target)?;
        let _ = fs::remove_file(
            self.root
                .join("recently-deleted")
                .join(format!("{id}.deleted-at")),
        );
        Ok(())
    }

    /// Export a decrypted original only to a new file. Never overwrite user files.
    /// The destination is outside Slate's encrypted vault; callers must warn users.
    pub fn export_photo(&mut self, id: &str, destination: &Path) -> Result<()> {
        let photo = self.read(id)?;
        write_new(destination, &photo.bytes)
    }

    /// Permanently delete an item from Recently Deleted, never from the active vault.
    pub fn permanently_delete_trashed(&mut self, id: &str) -> Result<()> {
        if !self.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let path = self
            .root
            .join("recently-deleted")
            .join(format!("{id}.vobj"));
        let blob = read_bounded(&path, MAX_ENVELOPE)?;
        if blob.len() < 40 || hex(&blob[24..40]) != id {
            return Err(VaultError::Authentication);
        }
        let _verified = self.vault.decrypt(&blob)?;
        fs::remove_file(path)?;
        self.remove_android_previews(id);
        let _ = fs::remove_file(
            self.root
                .join("recently-deleted")
                .join(format!("{id}.deleted-at")),
        );
        Ok(())
    }

    /// Return the age of a trashed object for a 30-day retention display.
    /// Does not silently remove data if the filesystem clock is unavailable.
    pub fn trashed_age(&mut self, id: &str) -> Result<std::time::Duration> {
        if !self.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let timestamp = read_bounded(
            &self
                .root
                .join("recently-deleted")
                .join(format!("{id}.deleted-at")),
            32,
        )?;
        let value = std::str::from_utf8(&timestamp)
            .map_err(|_| VaultError::InvalidFormat)?
            .parse::<u64>()
            .map_err(|_| VaultError::InvalidFormat)?;
        let then = std::time::UNIX_EPOCH + std::time::Duration::from_secs(value);
        Ok(std::time::SystemTime::now()
            .duration_since(then)
            .unwrap_or_default())
    }

    /// Purge expired ciphertext after 30 days. Never purge legacy entries lacking
    /// a valid timestamp; verify authentication before permanently removing each file.
    pub fn purge_expired_trash(&mut self) -> Result<usize> {
        let ids = self.recently_deleted()?;
        let mut count = 0;
        for id in ids {
            match self.trashed_age(&id) {
                Ok(age) if age >= std::time::Duration::from_secs(30 * 24 * 60 * 60) => {
                    self.permanently_delete_trashed(&id)?;
                    count += 1;
                }
                _ => {}
            }
        }
        Ok(count)
    }

    /// Decrypt a Recently Deleted object only while unlocked.
    pub fn read_trashed(&mut self, id: &str) -> Result<Photo> {
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let blob = read_bounded(
            &self
                .root
                .join("recently-deleted")
                .join(format!("{id}.vobj")),
            MAX_ENVELOPE,
        )?;
        if blob.len() < 40 || hex(&blob[24..40]) != id {
            return Err(VaultError::Authentication);
        }
        self.vault.decrypt(&blob)
    }

    pub fn read(&mut self, id: &str) -> Result<Photo> {
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let blob = read_bounded(&self.root.join(format!("{id}.vobj")), MAX_ENVELOPE)?;
        if blob.len() < 40 || hex(&blob[24..40]) != id {
            return Err(VaultError::Authentication);
        }
        self.vault.decrypt(&blob)
    }
}
pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn read_bounded(path: &Path, max: usize) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    if file.metadata()?.len() > max as u64 {
        return Err(VaultError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(VaultError::TooLarge);
    }
    Ok(bytes)
}
/// Disposable ciphertext can be regenerated after a crash, so avoid a
/// storage barrier for each cached item. Never expose partial contents.
fn write_cache(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension(format!("{}.partial", hex(&random::<16>()?)));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let write = file.write_all(bytes);
    drop(file);
    let result = write.and_then(|()| replace_metadata_file(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.map_err(Into::into)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension(format!("{}.partial", hex(&random::<16>()?)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    // Publish without overwriting an existing vault/object, only after the full
    // encrypted file reaches disk. A crash leaves at most an ignored ciphertext temp.
    let result = publish_new(&temp, path);
    let _ = fs::remove_file(&temp);
    result?;
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn publish_new(temp: &Path, path: &Path) -> std::io::Result<()> {
    fs::hard_link(temp, path)
}

#[cfg(target_os = "android")]
fn publish_new(temp: &Path, path: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    // Android app policy forbids hard links.
    renameat_with(CWD, temp, CWD, path, RenameFlags::NOREPLACE).map_err(Into::into)
}

/// Windows scanners may briefly hold a newly replaced metadata file without
/// delete sharing. Preserve atomic replacement and retry only bounded sharing /
/// access conflicts; never remove the destination to make a rename succeed.
fn replace_metadata_file(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    for attempt in 0..8 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32 | 33)) => {
                std::thread::sleep(std::time::Duration::from_millis(10 << attempt));
            }
            Err(error) => return Err(error),
        }
    }
    fs::rename(from, to)
}

#[cfg(test)]
mod cloud_export_tests {
    use super::*;
    #[test]
    fn encrypted_transport_never_returns_plaintext() {
        let root =
            std::env::temp_dir().join(format!("slate-transport-{}", hex(&random::<16>().unwrap())));
        let mut store = LocalVault::new(&root);
        let device = [42u8; 32];
        store.create(b"synthetic test passphrase", &device).unwrap();
        let secret = b"private synthetic image bytes";
        let id = store.import("test.png", secret).unwrap();
        let envelope = store.encrypted_object(&id).unwrap();
        assert!(
            !envelope
                .windows(secret.len())
                .any(|window| window == secret)
        );
        assert_eq!(envelope, fs::read(root.join(format!("{id}.vobj"))).unwrap());
        store.vault.lock();
        assert!(matches!(
            store.encrypted_object(&id),
            Err(VaultError::Locked)
        ));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn restore_authenticates_and_never_overwrites() {
        let root =
            std::env::temp_dir().join(format!("slate-restore-{}", hex(&random::<16>().unwrap())));
        let mut store = LocalVault::new(&root);
        store
            .create(b"synthetic test passphrase", &[8u8; 32])
            .unwrap();
        let id = store.import("photo.png", b"synthetic photo").unwrap();
        let blob = store.encrypted_object(&id).unwrap();
        assert!(!store.restore_encrypted_object(&id, &blob).unwrap());
        let original = root.join(format!("{id}.vobj"));
        store.add_album("Vacation").unwrap();
        store
            .move_to_album(std::slice::from_ref(&id), Some(0))
            .unwrap();
        store.trash_photo(&id).unwrap();
        assert!(!store.restore_encrypted_object(&id, &blob).unwrap());
        assert!(!original.exists());
        assert_eq!(store.recently_deleted().unwrap(), vec![id.clone()]);
        store.permanently_delete_trashed(&id).unwrap();
        assert_eq!(
            store.inspect_encrypted_object(&id, &blob).unwrap().as_str(),
            "photo.png"
        );
        assert!(!original.exists());
        let preview = store.read_encrypted_backup(&id, &blob).unwrap();
        assert_eq!(preview.name.as_str(), "photo.png");
        assert_eq!(&*preview.bytes, b"synthetic photo");
        assert!(!original.exists());
        assert!(store.list().unwrap().is_empty());
        assert!(store.restore_encrypted_object(&id, &blob).unwrap());
        assert_eq!(store.albums().unwrap().album_for(&id), Some(0));
        assert_eq!(fs::read(&original).unwrap(), blob);
        let mut damaged = blob.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert!(store.restore_encrypted_object(&id, &damaged).is_err());
        assert_eq!(fs::read(&original).unwrap(), blob);
        fs::remove_file(&original).unwrap();
        assert!(store.restore_encrypted_object(&id, &damaged).is_err());
        assert!(!original.exists());
        store.vault.lock();
        assert!(matches!(
            store.restore_encrypted_object(&id, &blob),
            Err(VaultError::Locked)
        ));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn export_and_permanent_delete_do_not_overwrite_or_touch_active_objects() {
        let root =
            std::env::temp_dir().join(format!("slate-export-{}", hex(&random::<16>().unwrap())));
        let mut store = LocalVault::new(&root);
        store
            .create(b"synthetic test passphrase", &[8u8; 32])
            .unwrap();
        let id = store.import("photo.png", b"synthetic photo").unwrap();
        let destination = root.join("export.png");
        store.export_photo(&id, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"synthetic photo");
        assert!(store.export_photo(&id, &destination).is_err());
        assert!(store.permanently_delete_trashed(&id).is_err());
        assert_eq!(store.list().unwrap(), vec![id.clone()]);
        store.trash_photo(&id).unwrap();
        assert!(store.trashed_age(&id).unwrap().as_secs() < 60);
        assert_eq!(store.purge_expired_trash().unwrap(), 0);
        store.permanently_delete_trashed(&id).unwrap();
        assert!(store.recently_deleted().unwrap().is_empty());
        assert!(store.list().unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn trash_and_restore_preserve_ciphertext_and_album_membership() {
        let root =
            std::env::temp_dir().join(format!("slate-trash-{}", hex(&random::<16>().unwrap())));
        let mut store = LocalVault::new(&root);
        store
            .create(b"synthetic test passphrase", &[8u8; 32])
            .unwrap();
        let id = store.import("photo.png", b"synthetic photo").unwrap();
        store.add_album("Vacation").unwrap();
        store
            .move_to_album(std::slice::from_ref(&id), Some(0))
            .unwrap();
        let blob = store.encrypted_object(&id).unwrap();
        store.trash_photo(&id).unwrap();
        assert!(store.list().unwrap().is_empty());
        assert_eq!(store.recently_deleted().unwrap(), vec![id.clone()]);
        assert!(store.trash_photo(&id).is_err());
        store.restore_trashed_photo(&id).unwrap();
        assert!(store.recently_deleted().unwrap().is_empty());
        assert_eq!(store.encrypted_object(&id).unwrap(), blob);
        assert_eq!(store.albums().unwrap().album_for(&id), Some(0));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn restore_rejects_objects_from_other_vaults() {
        let root1 =
            std::env::temp_dir().join(format!("slate-source-{}", hex(&random::<16>().unwrap())));
        let root2 =
            std::env::temp_dir().join(format!("slate-target-{}", hex(&random::<16>().unwrap())));
        let mut source = LocalVault::new(&root1);
        let mut target = LocalVault::new(&root2);
        source
            .create(b"synthetic test passphrase", &[8u8; 32])
            .unwrap();
        target
            .create(b"synthetic test passphrase", &[9u8; 32])
            .unwrap();
        let id = source.import("photo.png", b"synthetic photo").unwrap();
        let blob = source.encrypted_object(&id).unwrap();
        assert!(target.inspect_encrypted_object(&id, &blob).is_err());
        assert!(target.restore_encrypted_object(&id, &blob).is_err());
        assert!(!root2.join(format!("{id}.vobj")).exists());
        fs::remove_dir_all(root1).unwrap();
        fs::remove_dir_all(root2).unwrap();
    }
    #[test]
    fn transport_rejects_tampering() {
        let root =
            std::env::temp_dir().join(format!("slate-tamper-{}", hex(&random::<16>().unwrap())));
        let mut store = LocalVault::new(&root);
        store
            .create(b"synthetic test passphrase", &[7u8; 32])
            .unwrap();
        let id = store.import("test.png", b"sample image").unwrap();
        let path = root.join(format!("{id}.vobj"));
        let mut envelope = fs::read(&path).unwrap();
        *envelope.last_mut().unwrap() ^= 1;
        fs::write(&path, envelope).unwrap();
        assert!(matches!(
            store.encrypted_object(&id),
            Err(VaultError::Authentication)
        ));
        fs::remove_dir_all(root).unwrap();
    }
}

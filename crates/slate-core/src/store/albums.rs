use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::*;

const CATALOG: &str = "albums.vcat";
const MAX_CATALOG: usize = 1024 * 1024;
const MAX_ALBUMS: usize = 128;

#[derive(Default, Deserialize, Serialize, zeroize::ZeroizeOnDrop)]
pub struct AlbumCatalog {
    names: Vec<String>,
    #[zeroize(skip)]
    membership: BTreeMap<String, usize>,
}

impl AlbumCatalog {
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn album_for(&self, object: &str) -> Option<usize> {
        self.membership.get(object).copied()
    }
}

impl LocalVault {
    pub fn albums(&mut self) -> Result<AlbumCatalog> {
        let session = self.vault.session()?;
        let path = self.root.join(CATALOG);
        if !path.try_exists()? {
            return Ok(AlbumCatalog::default());
        }
        let aad = slot_aad(b"slate-albums-v1", &session.vault_id);
        let encrypted = read_bounded(&path, MAX_CATALOG)?;
        let plain = open(&session.master, &encrypted, &aad)?;
        let catalog: AlbumCatalog =
            serde_json::from_slice(&plain).map_err(|_| VaultError::InvalidFormat)?;
        if catalog.names.len() > MAX_ALBUMS
            || catalog.membership.len() > 10_000
            || catalog
                .membership
                .iter()
                .any(|(id, album)| !valid_id(id) || *album >= catalog.names.len())
        {
            return Err(VaultError::InvalidFormat);
        }
        Ok(catalog)
    }

    pub fn add_album(&mut self, name: &str) -> Result<AlbumCatalog> {
        let name = name.trim();
        if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
            return Err(VaultError::InvalidAlbumName);
        }
        let folded = Zeroizing::new(name.to_lowercase());
        self.update_albums(|catalog| {
            if ["all photos", "main album"].contains(&folded.as_str())
                || catalog
                    .names
                    .iter()
                    .any(|existing| existing.to_lowercase() == *folded)
            {
                return Err(VaultError::DuplicateAlbum);
            }
            if catalog.names.len() >= MAX_ALBUMS {
                return Err(VaultError::AlbumLimit);
            }
            catalog.names.push(name.to_owned());
            Ok(())
        })
    }

    pub fn move_to_album(
        &mut self,
        objects: &[String],
        album: Option<usize>,
    ) -> Result<AlbumCatalog> {
        self.update_albums(|catalog| {
            if album.is_some_and(|id| id >= catalog.names.len()) {
                return Err(VaultError::InvalidFormat);
            }
            for object in objects {
                if !valid_id(object) {
                    return Err(VaultError::InvalidFormat);
                }
                if let Some(album) = album {
                    catalog.membership.insert(object.clone(), album);
                } else {
                    catalog.membership.remove(object);
                }
            }
            if catalog.membership.len() > 10_000 {
                return Err(VaultError::AlbumLimit);
            }
            Ok(())
        })
    }

    fn update_albums(
        &mut self,
        edit: impl FnOnce(&mut AlbumCatalog) -> Result<()>,
    ) -> Result<AlbumCatalog> {
        self.vault.session()?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("albums.lock"))?;
        lock.try_lock().map_err(|_| VaultError::Io)?;
        let mut catalog = self.albums()?;
        edit(&mut catalog)?;
        let plain =
            Zeroizing::new(serde_json::to_vec(&catalog).map_err(|_| VaultError::InvalidFormat)?);
        let session = self.vault.session()?;
        let aad = slot_aad(b"slate-albums-v1", &session.vault_id);
        let encrypted = seal(&session.master, &plain, &aad)?;
        if encrypted.len() > MAX_CATALOG {
            return Err(VaultError::AlbumLimit);
        }
        let temp = self.root.join(format!("{}.partial", hex(&random::<16>()?)));
        write_new(&temp, &encrypted)?;
        let result = fs::rename(&temp, self.root.join(CATALOG));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
        Ok(catalog)
    }
}

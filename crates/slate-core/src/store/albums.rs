use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use super::*;
use crate::sync::SyncIndex;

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

    pub fn album_index(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|existing| existing == name)
    }
}

impl LocalVault {
    /// Materialize a complete shared album catalog after local changes have
    /// been journaled. Stable album IDs make moves independent of row order.
    pub fn apply_synced_albums(&mut self, index: &SyncIndex) -> Result<AlbumCatalog> {
        let mut names = Vec::new();
        let mut rows = BTreeMap::new();
        let mut used =
            std::collections::BTreeSet::from(["all photos".to_owned(), "main album".to_owned()]);
        for (id, name) in index.albums() {
            if names.len() >= MAX_ALBUMS {
                return Err(VaultError::AlbumLimit);
            }
            let mut label = name.to_owned();
            if !used.insert(label.to_lowercase()) {
                for suffix in 1..=MAX_ALBUMS {
                    let tail = format!(" ({suffix})");
                    let limit = name.floor_char_boundary(120 - tail.len());
                    label = format!("{}{tail}", &name[..limit]);
                    if used.insert(label.to_lowercase()) {
                        break;
                    }
                }
            }
            rows.insert(id, names.len());
            names.push(label);
        }
        let mut membership = BTreeMap::new();
        for id in self.list()?.into_iter().chain(self.recently_deleted()?) {
            if let Some(row) = index.photo_album(&id).and_then(|album| rows.get(album)) {
                membership.insert(id, *row);
            }
        }
        self.update_albums(move |catalog| {
            catalog.names.zeroize();
            catalog.names = names;
            catalog.membership = membership;
            Ok(())
        })
    }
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
        self.move_objects(objects, |_| Ok(album))
    }

    pub fn move_to_named_album(&mut self, objects: &[String], name: &str) -> Result<AlbumCatalog> {
        self.move_objects(objects, |catalog| {
            catalog
                .album_index(name)
                .map(Some)
                .ok_or(VaultError::AlbumNotFound)
        })
    }

    pub fn delete_empty_album(&mut self, name: &str) -> Result<AlbumCatalog> {
        let root = self.root.clone();
        self.update_albums(|catalog| {
            let album = catalog.album_index(name).ok_or(VaultError::AlbumNotFound)?;
            for (id, index) in &catalog.membership {
                if *index == album && root.join(format!("{id}.vobj")).try_exists()? {
                    return Err(VaultError::AlbumNotEmpty);
                }
            }
            catalog.names.remove(album).zeroize();
            // Trashed photos from this album restore to Main Album.
            catalog.membership.retain(|_, index| {
                if *index == album {
                    return false;
                }
                *index -= usize::from(*index > album);
                true
            });
            Ok(())
        })
    }

    fn move_objects(
        &mut self,
        objects: &[String],
        destination: impl FnOnce(&AlbumCatalog) -> Result<Option<usize>>,
    ) -> Result<AlbumCatalog> {
        self.update_albums(|catalog| {
            let album = destination(catalog)?;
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
        let _lock = self.lock_albums()?;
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

    pub(super) fn lock_albums(&self) -> Result<File> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("albums.lock"))?;
        lock.try_lock().map_err(|_| VaultError::Io)?;
        Ok(lock)
    }
}

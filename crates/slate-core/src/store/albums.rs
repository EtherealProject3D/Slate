use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use super::*;
use crate::sync::SyncIndex;

const CATALOG: &str = "albums.vcat";
const MAX_CATALOG: usize = 4 * 1024 * 1024;
const MAX_ALBUMS: usize = 128;

#[derive(Default, Deserialize, Serialize, zeroize::ZeroizeOnDrop)]
pub struct AlbumCatalog {
    names: Vec<String>,
    #[serde(default)]
    #[zeroize(skip)]
    default_album: Option<usize>,
    #[serde(default)]
    #[zeroize(skip)]
    pub(crate) presentation: BTreeMap<String, [i64; 3]>,
    #[serde(default)]
    #[zeroize(skip)]
    pub(crate) ignored_pairs: std::collections::BTreeSet<String>,
    #[zeroize(skip)]
    membership: BTreeMap<String, usize>,
}

impl AlbumCatalog {
    pub fn default_album(&self) -> Option<usize> {
        self.default_album
    }
    pub fn main_visible(&self) -> bool {
        self.default_album.is_none()
    }
    pub fn rotation(&self, id: &str) -> u8 {
        self.presentation.get(id).map_or(0, |v| v[0] as u8)
    }
    pub fn sort_photos(&self, ids: &mut [String], all: bool) {
        let field = if all { 1 } else { 2 };
        ids.sort_by(|a, b| {
            self.presentation
                .get(a)
                .map_or(i64::MAX, |v| v[field])
                .cmp(&self.presentation.get(b).map_or(i64::MAX, |v| v[field]))
                .then_with(|| a.cmp(b))
        });
    }
    pub fn ignored_pair_ids(&self) -> impl Iterator<Item = &str> {
        self.ignored_pairs.iter().map(String::as_str)
    }
    pub fn pair_ignored(&self, a: &str, b: &str) -> bool {
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        self.ignored_pairs.contains(&format!("{a}:{b}"))
    }
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn album_for(&self, object: &str) -> Option<usize> {
        self.membership.get(object).copied().or(self.default_album)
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
        let default_album = index.default_album().and_then(|id| rows.get(id)).copied();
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
            catalog.default_album = default_album;
            catalog.presentation = index.presentations();
            catalog.ignored_pairs = index.ignored_pairs();
            Ok(())
        })
    }
    pub fn rotate_photo(&mut self, id: &str, clockwise: bool) -> Result<()> {
        if !self
            .list()?
            .iter()
            .chain(self.recently_deleted()?.iter())
            .any(|item| item == id)
        {
            return Err(VaultError::InvalidFormat);
        }
        self.update_albums(|catalog| {
            let value = catalog
                .presentation
                .entry(id.into())
                .or_insert([0, i64::MAX, i64::MAX]);
            value[0] = (value[0] + if clockwise { 1 } else { 3 }) % 4;
            Ok(())
        })?;
        Ok(())
    }
    /// Move within All Photos, or within the photo's current album. Empty target appends.
    pub fn reorder_photo(&mut self, id: &str, before: &str, all: bool) -> Result<()> {
        let mut ids = self.list()?;
        let catalog = self.albums()?;
        if !ids.iter().any(|item| item == id) {
            return Err(VaultError::InvalidFormat);
        }
        if !all {
            ids.retain(|item| catalog.album_for(item) == catalog.album_for(id));
        }
        catalog.sort_photos(&mut ids, all);
        if id == before {
            return Ok(());
        }
        ids.retain(|item| item != id);
        let at = if before.is_empty() {
            ids.len()
        } else {
            ids.iter()
                .position(|item| item == before)
                .ok_or(VaultError::InvalidFormat)?
        };
        ids.insert(at, id.into());
        self.update_albums(|catalog| {
            for (rank, item) in ids.iter().enumerate() {
                catalog
                    .presentation
                    .entry(item.clone())
                    .or_insert([0, i64::MAX, i64::MAX])[if all { 1 } else { 2 }] = rank as i64;
            }
            Ok(())
        })?;
        Ok(())
    }
    pub fn ignore_duplicate_pair(&mut self, a: &str, b: &str) -> Result<()> {
        let ids = self.list()?;
        if a == b || !ids.iter().any(|id| id == a) || !ids.iter().any(|id| id == b) {
            return Err(VaultError::InvalidFormat);
        }
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        self.update_albums(|catalog| {
            catalog.ignored_pairs.insert(format!("{a}:{b}"));
            Ok(())
        })?;
        Ok(())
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
        if catalog
            .default_album
            .is_some_and(|index| index >= catalog.names.len())
            || catalog.presentation.len() > 10_000
            || catalog
                .presentation
                .iter()
                .any(|(id, v)| !valid_id(id) || !(0..4).contains(&v[0]))
            || catalog.ignored_pairs.len() > 10_000
            || catalog.ignored_pairs.iter().any(|pair| {
                pair.split_once(':')
                    .is_none_or(|(a, b)| !valid_id(a) || !valid_id(b) || a >= b)
            })
            || catalog.names.len() > MAX_ALBUMS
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

    pub fn remove_main_album(&mut self, destination: &str) -> Result<AlbumCatalog> {
        let ids: Vec<_> = self
            .list()?
            .into_iter()
            .chain(self.recently_deleted()?)
            .collect();
        self.update_albums(|catalog| {
            if !catalog.main_visible() {
                return Err(VaultError::AlbumNotFound);
            }
            let target = catalog
                .album_index(destination)
                .ok_or(VaultError::AlbumNotFound)?;
            for id in ids {
                if catalog.album_for(&id).is_none() {
                    catalog.membership.insert(id, target);
                }
            }
            catalog.default_album = Some(target);
            Ok(())
        })
    }
    pub fn delete_empty_album(&mut self, name: &str) -> Result<AlbumCatalog> {
        let active = self.list()?;
        self.update_albums(|catalog| {
            let album = catalog.album_index(name).ok_or(VaultError::AlbumNotFound)?;
            if active.iter().any(|id| catalog.album_for(id) == Some(album)) {
                return Err(VaultError::AlbumNotEmpty);
            }
            catalog.names.remove(album).zeroize();
            catalog.default_album = catalog.default_album.and_then(|index| {
                if index == album {
                    None
                } else {
                    Some(index - usize::from(index > album))
                }
            });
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
        // Reject capacity overflow before replacing a readable catalog.
        if catalog.presentation.len() > 10_000 || catalog.ignored_pairs.len() > 10_000 {
            return Err(VaultError::TooLarge);
        }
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
        let result = replace_metadata_file(&temp, &self.root.join(CATALOG));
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

#[cfg(test)]
mod presentation_limits {
    use super::*;
    #[test]
    fn rejected_metadata_capacity_keeps_the_previous_catalog_readable() {
        let root = std::env::temp_dir().join(format!(
            "slate-catalog-capacity-{}",
            hex(&random::<16>().unwrap())
        ));
        let (mut vault, _) = crate::vault_set::VaultSet::new(&root)
            .create_pin(b"2345", &[1; 32])
            .unwrap();
        vault.add_album("Keep this album").unwrap();
        let result = vault.update_albums(|catalog| {
            for id in 0..10_001 {
                catalog.presentation.insert(format!("{id:032x}"), [0, 0, 0]);
            }
            Ok(())
        });
        assert!(matches!(result, Err(VaultError::TooLarge)));
        let catalog = vault.albums().unwrap();
        assert_eq!(catalog.names(), ["Keep this album"]);
        assert!(catalog.presentation.is_empty());
        drop(catalog);
        drop(vault);
        let _ = std::fs::remove_dir_all(root);
    }
}

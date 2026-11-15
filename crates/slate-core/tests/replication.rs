use slate_core::{
    LocalVault, hex,
    pairing::{PairingJoin, PairingOffer},
    random_secret,
    vault_set::VaultSet,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "slate-replication-{}",
            hex(&random_secret().unwrap()[..16])
        )))
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Relay {
    changes: BTreeMap<String, Vec<u8>>,
    photos: BTreeMap<String, Vec<u8>>,
}

impl Relay {
    fn exchange(&mut self, vault: &mut LocalVault) {
        vault.capture_sync_changes().unwrap();
        for id in vault.sync_entries().unwrap() {
            self.changes
                .insert(id.clone(), vault.sync_envelope(&id).unwrap());
        }
        for blob in self.changes.values() {
            vault.receive_sync_change(blob).unwrap();
        }
        vault.begin_sync_apply().unwrap();
        let local: BTreeSet<_> = vault
            .list()
            .unwrap()
            .into_iter()
            .chain(vault.recently_deleted().unwrap())
            .collect();
        for id in vault.sync_photo_ids().unwrap() {
            if local.contains(&id) {
                self.photos
                    .insert(id.clone(), vault.sync_photo(&id).unwrap());
            } else if let Some(blob) = self.photos.get(&id) {
                vault.restore_encrypted_object(&id, blob).unwrap();
            }
        }
        vault.finish_sync().unwrap();
    }
}

#[test]
fn offline_library_changes_converge_without_resurrection_or_duplicate_records() {
    let root = Root::new();
    let (mut desktop, _) = VaultSet::new(root.0.join("desktop"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    let offer = PairingOffer::new().unwrap();
    let join = PairingJoin::from_qr(&offer.qr_text()).unwrap();
    let request = join.request().unwrap();
    let approval = offer
        .approve(&mut desktop, &request, b"2345", &[1; 32])
        .unwrap();
    let mut tablet = VaultSet::new(root.0.join("tablet"))
        .accept_link(join, &approval, b"2345", &[2; 32])
        .unwrap();
    let a = desktop.import("desktop.jpg", b"desktop pixels").unwrap();
    desktop.add_album("First trip").unwrap();
    desktop
        .move_to_named_album(std::slice::from_ref(&a), "First trip")
        .unwrap();
    let b = tablet.import("tablet.jpg", b"tablet pixels").unwrap();
    let mut relay = Relay::default();
    relay.exchange(&mut desktop);
    relay.exchange(&mut tablet);
    relay.exchange(&mut desktop);
    for vault in [&mut desktop, &mut tablet] {
        assert_eq!(vault.list().unwrap().len(), 2);
        let albums = vault.albums().unwrap();
        assert_eq!(albums.names(), &["First trip"]);
        assert_eq!(albums.album_for(&a), Some(0));
    }
    let count = desktop.sync_entries().unwrap().len();
    for _ in 0..3 {
        relay.exchange(&mut desktop);
        relay.exchange(&mut tablet);
    }
    assert_eq!(desktop.sync_entries().unwrap().len(), count);

    desktop.trash_photo(&a).unwrap();
    tablet.add_album("Second trip").unwrap();
    tablet
        .move_to_named_album(std::slice::from_ref(&b), "Second trip")
        .unwrap();
    relay.exchange(&mut desktop);
    relay.exchange(&mut tablet);
    relay.exchange(&mut desktop);
    assert_eq!(tablet.recently_deleted().unwrap(), vec![a.clone()]);
    desktop.permanently_delete_trashed(&a).unwrap();
    tablet.restore_trashed_photo(&a).unwrap();
    relay.exchange(&mut desktop);
    relay.exchange(&mut tablet);
    relay.exchange(&mut desktop);
    for vault in [&mut desktop, &mut tablet] {
        assert_eq!(vault.list().unwrap(), vec![b.clone()]);
        assert!(vault.recently_deleted().unwrap().is_empty());
    }
    let mut reopened = VaultSet::new(root.0.join("tablet"))
        .unlock_pin(b"2345", &[2; 32])
        .unwrap();
    let before = reopened.sync_entries().unwrap().len();
    relay.exchange(&mut reopened);
    assert_eq!(reopened.sync_entries().unwrap().len(), before);
}

#[test]
fn interrupted_materialization_resumes_before_capturing_local_edits() {
    let root = Root::new();
    let set = VaultSet::new(&root.0);
    let (mut vault, _) = set.create_pin(b"2345", &[1; 32]).unwrap();
    let id = vault.import("photo.jpg", b"pixels").unwrap();
    vault.capture_sync_changes().unwrap();
    vault.trash_photo(&id).unwrap();
    vault.capture_sync_changes().unwrap();
    vault.restore_trashed_photo(&id).unwrap();
    std::fs::write(root.0.join("sync-applying"), b"1").unwrap();
    vault.vault.lock();
    let mut reopened = set.unlock_pin(b"2345", &[1; 32]).unwrap();
    assert_eq!(reopened.recently_deleted().unwrap(), vec![id]);
    assert!(!root.0.join("sync-applying").exists());
}

#[test]
fn interruption_after_download_keeps_a_remote_trashed_photo_in_trash() {
    let root = Root::new();
    let (mut source, _) = VaultSet::new(root.0.join("source"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    let target = VaultSet::new(root.0.join("target"));
    let offer = PairingOffer::new().unwrap();
    let join = PairingJoin::from_qr(&offer.qr_text()).unwrap();
    let approval = offer
        .approve(&mut source, &join.request().unwrap(), b"2345", &[1; 32])
        .unwrap();
    let mut receiver = target
        .accept_link(join, &approval, b"2345", &[2; 32])
        .unwrap();
    let id = source.import("trash.jpg", b"private pixels").unwrap();
    source.trash_photo(&id).unwrap();
    source.capture_sync_changes().unwrap();
    receiver.capture_sync_changes().unwrap();
    for entry in source.sync_entries().unwrap() {
        receiver
            .receive_sync_change(&source.sync_envelope(&entry).unwrap())
            .unwrap();
    }
    receiver.begin_sync_apply().unwrap();
    receiver
        .restore_encrypted_object(&id, &source.sync_photo(&id).unwrap())
        .unwrap();
    assert_eq!(receiver.list().unwrap(), vec![id.clone()]);
    receiver.vault.lock();
    let mut receiver = target.unlock_pin(b"2345", &[2; 32]).unwrap();
    assert_eq!(receiver.recently_deleted().unwrap(), vec![id.clone()]);
    receiver.capture_sync_changes().unwrap();
    assert_eq!(
        receiver.sync_index().unwrap().photo_state(&id),
        Some(slate_core::sync::PhotoState::Trash)
    );
}

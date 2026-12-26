use slate_core::sync::{LibraryChange, PhotoState};
use slate_core::{
    LocalVault, VaultError, hex,
    pairing::{PairingJoin, PairingOffer},
    random_secret,
    vault_set::VaultSet,
};
use std::{fs, path::PathBuf};

const WINDOWS_FACTOR: [u8; 32] = [10; 32];
const TABLET_FACTOR: [u8; 32] = [20; 32];
const PHONE_FACTOR: [u8; 32] = [30; 32];
const PIN: &[u8] = b"3141";
const SECOND_PIN: &[u8] = b"5926";

struct TestRoot(PathBuf);
impl TestRoot {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "slate-link-test-{}",
            hex(&random_secret().unwrap()[..16])
        )))
    }
}
impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn link_desktop_to_tablet_and_tablet_to_phone() {
    let root = TestRoot::new();
    let windows = VaultSet::new(root.0.join("windows"));
    let tablet = VaultSet::new(root.0.join("tablet"));
    let phone = VaultSet::new(root.0.join("phone"));
    let (mut windows_vault, recovery) = windows.create_pin(PIN, &WINDOWS_FACTOR).unwrap();
    let (mut tablet_private, _) = tablet.create_pin(SECOND_PIN, &TABLET_FACTOR).unwrap();
    let private = tablet_private
        .import("local.png", b"tablet original")
        .unwrap();
    let shared = windows_vault.import("shared.png", b"shared photo").unwrap();
    let envelope = windows_vault.encrypted_object(&shared).unwrap();

    let mut tablet_vault = link(&mut windows_vault, &WINDOWS_FACTOR, &tablet, &TABLET_FACTOR);
    assert!(
        tablet_vault
            .restore_encrypted_object(&shared, &envelope)
            .unwrap()
    );
    let mut phone_vault = link(&mut tablet_vault, &TABLET_FACTOR, &phone, &PHONE_FACTOR);
    assert!(
        phone_vault
            .restore_encrypted_object(&shared, &envelope)
            .unwrap()
    );

    assert!(matches!(
        tablet.create_pin(PIN, &TABLET_FACTOR),
        Err(VaultError::DuplicatePin)
    ));
    assert!(tablet.unlock_pin(PIN, &WINDOWS_FACTOR).is_err());
    assert_eq!(
        tablet
            .unlock_pin(SECOND_PIN, &TABLET_FACTOR)
            .unwrap()
            .list()
            .unwrap(),
        vec![private]
    );
    assert_eq!(
        tablet
            .unlock_pin(PIN, &TABLET_FACTOR)
            .unwrap()
            .list()
            .unwrap(),
        vec![shared.clone()]
    );
    let phone_header = fs::read(root.0.join("phone/vault.header")).unwrap();
    slate_core::Vault::verify_recovery_source(&phone_header, recovery.as_bytes()).unwrap();
    assert_eq!(&*phone_vault.read(&shared).unwrap().bytes, b"shared photo");
    assert_eq!(
        tablet_vault.copy_photos_from(&mut tablet_private).unwrap(),
        1
    );
    assert_eq!(
        tablet_vault.copy_photos_from(&mut tablet_private).unwrap(),
        0
    );
    assert_eq!(tablet_private.list().unwrap().len(), 1);

    let album = "a".repeat(32);
    let changes = windows_vault
        .append_sync_changes(
            [1; 16],
            [
                LibraryChange::Album {
                    id: album.clone(),
                    name: Some("Trip".into()),
                },
                LibraryChange::Assignment {
                    id: shared.clone(),
                    album: Some(album.clone()),
                },
                LibraryChange::Photo {
                    id: shared.clone(),
                    state: PhotoState::Active,
                },
            ],
        )
        .unwrap();
    for id in changes.iter().rev() {
        let change = windows_vault.sync_envelope(id).unwrap();
        assert_eq!(tablet_vault.receive_sync_change(&change).unwrap(), *id);
        assert_eq!(phone_vault.receive_sync_change(&change).unwrap(), *id);
        assert_eq!(phone_vault.receive_sync_change(&change).unwrap(), *id);
        assert!(tablet_private.receive_sync_change(&change).is_err());
    }
    assert_eq!(phone_vault.sync_entries().unwrap().len(), 3);
    assert_eq!(
        phone_vault.sync_index().unwrap().photo_album(&shared),
        Some(album.as_str())
    );
    let index = phone_vault.sync_index().unwrap();
    let catalog = phone_vault.apply_synced_albums(&index).unwrap();
    assert_eq!(catalog.names(), &["Trip"]);
    assert_eq!(catalog.album_for(&shared), Some(0));
    let trash = tablet_vault
        .append_sync_changes(
            [2; 16],
            [LibraryChange::Photo {
                id: shared.clone(),
                state: PhotoState::Trash,
            }],
        )
        .unwrap();
    let trash = tablet_vault.sync_envelope(&trash[0]).unwrap();
    windows_vault.receive_sync_change(&trash).unwrap();
    phone_vault.receive_sync_change(&trash).unwrap();
    assert_eq!(
        phone_vault.sync_index().unwrap().photo_state(&shared),
        Some(PhotoState::Trash)
    );
    let index = phone_vault.sync_index().unwrap();
    phone_vault.apply_synced_photo_states(&index).unwrap();
    assert_eq!(
        phone_vault.recently_deleted().unwrap(),
        vec![shared.clone()]
    );
    let deletion = windows_vault
        .append_sync_changes(
            [1; 16],
            [
                LibraryChange::Photo {
                    id: shared.clone(),
                    state: PhotoState::Deleted,
                },
                LibraryChange::Album {
                    id: album.clone(),
                    name: None,
                },
            ],
        )
        .unwrap();
    let stale_restore = phone_vault
        .append_sync_changes(
            [3; 16],
            [LibraryChange::Photo {
                id: shared.clone(),
                state: PhotoState::Active,
            }],
        )
        .unwrap();
    windows_vault
        .receive_sync_change(&phone_vault.sync_envelope(&stale_restore[0]).unwrap())
        .unwrap();
    for id in deletion {
        phone_vault
            .receive_sync_change(&windows_vault.sync_envelope(&id).unwrap())
            .unwrap();
    }
    for store in [&mut windows_vault, &mut phone_vault] {
        let index = store.sync_index().unwrap();
        assert_eq!(index.photo_state(&shared), Some(PhotoState::Deleted));
        assert_eq!(index.photo_album(&shared), None);
        store.apply_synced_photo_states(&index).unwrap();
        store.apply_synced_photo_states(&index).unwrap();
        assert!(
            store
                .apply_synced_albums(&index)
                .unwrap()
                .names()
                .is_empty()
        );
        assert!(store.list().unwrap().is_empty());
        assert!(store.recently_deleted().unwrap().is_empty());
    }
}

#[test]
fn pairing_rejects_wrong_pin_tampering_and_another_receiver() {
    let root = TestRoot::new();
    let (mut source, _) = VaultSet::new(root.0.join("source"))
        .create_pin(PIN, &WINDOWS_FACTOR)
        .unwrap();
    let offer = PairingOffer::new().unwrap();
    let qr = offer.qr_text();
    let join = PairingJoin::from_qr(&qr).unwrap();
    let other = PairingJoin::from_qr(&qr).unwrap();
    let request = join.request().unwrap();
    let mut bad_request = request.clone();
    bad_request[9] ^= 1;
    assert!(offer.confirmation_code(&bad_request).is_err());
    let approval = offer
        .approve(&mut source, &request, PIN, &WINDOWS_FACTOR)
        .unwrap();
    let mut destination = LocalVault::new(root.0.join("destination"));
    assert!(
        other
            .accept(&mut destination, &approval, PIN, &TABLET_FACTOR)
            .is_err()
    );
    assert!(
        join.accept(&mut destination, &approval, SECOND_PIN, &TABLET_FACTOR)
            .is_err()
    );
    assert!(!destination.exists());
}

#[test]
fn joining_with_an_existing_pin_migrates_photos_and_trash_before_switching() {
    let root = TestRoot::new();
    let (mut desktop, _) = VaultSet::new(root.0.join("desktop"))
        .create_pin(PIN, &WINDOWS_FACTOR)
        .unwrap();
    let tablet = VaultSet::new(root.0.join("tablet"));
    let (mut existing, _) = tablet.create_pin(PIN, &TABLET_FACTOR).unwrap();
    let first = existing
        .import("active.jpg", b"active tablet photo")
        .unwrap();
    let second = existing
        .import("trash.jpg", b"trashed tablet photo")
        .unwrap();
    existing.add_album("Local album").unwrap();
    existing
        .move_to_named_album(&[first, second.clone()], "Local album")
        .unwrap();
    existing.trash_photo(&second).unwrap();
    let mut paired = link(&mut desktop, &WINDOWS_FACTOR, &tablet, &TABLET_FACTOR);
    assert_eq!(paired.list().unwrap().len(), 1);
    assert_eq!(paired.recently_deleted().unwrap().len(), 1);
    assert_eq!(paired.albums().unwrap().names(), &["Local album"]);
    let active = paired.list().unwrap().remove(0);
    assert_eq!(
        &*paired.read(&active).unwrap().bytes,
        b"active tablet photo"
    );
    assert_eq!(existing.list().unwrap().len(), 1);
    let mut reopened = tablet.unlock_pin(PIN, &TABLET_FACTOR).unwrap();
    assert_eq!(
        reopened.vault.sync_id().unwrap(),
        desktop.vault.sync_id().unwrap()
    );
    assert_eq!(reopened.list().unwrap(), vec![active]);
    let (mut other, _) = tablet.create_pin(SECOND_PIN, &TABLET_FACTOR).unwrap();
    assert!(other.list().unwrap().is_empty());
}

fn link(
    source: &mut LocalVault,
    source_factor: &[u8; 32],
    destination: &VaultSet,
    destination_factor: &[u8; 32],
) -> LocalVault {
    let offer = PairingOffer::new().unwrap();
    let join = PairingJoin::from_qr(&offer.qr_text()).unwrap();
    let request = join.request().unwrap();
    assert_eq!(offer.relay_id(), join.relay_id());
    assert_eq!(
        offer.confirmation_code(&request).unwrap(),
        join.confirmation_code()
    );
    let approval = offer.approve(source, &request, PIN, source_factor).unwrap();
    destination
        .accept_link(join, &approval, PIN, destination_factor)
        .unwrap()
}

#[test]
fn separate_vault_connection_uses_opaque_names_and_never_merges_a_pin_collision() {
    let root = TestRoot::new();
    let windows = VaultSet::new(root.0.join("windows"));
    let tablet = VaultSet::new(root.0.join("tablet"));
    let (mut source, _) = windows.create_pin(PIN, &WINDOWS_FACTOR).unwrap();
    let (mut private, _) = tablet.create_pin(PIN, &TABLET_FACTOR).unwrap();
    let local = private.import("private.png", b"private pixels").unwrap();
    let invite = || {
        let offer = PairingOffer::new().unwrap();
        let join = PairingJoin::from_qr(&offer.qr_text()).unwrap();
        (offer, join)
    };
    let (offer, join) = invite();
    let approval = offer
        .approve(&mut source, &join.request().unwrap(), PIN, &WINDOWS_FACTOR)
        .unwrap();
    assert!(matches!(
        tablet.connect_link(join, &approval, PIN, PIN, &TABLET_FACTOR),
        Err(VaultError::DuplicatePin)
    ));
    assert_eq!(
        tablet
            .unlock_pin(PIN, &TABLET_FACTOR)
            .unwrap()
            .list()
            .unwrap(),
        vec![local.clone()]
    );
    let (offer, join) = invite();
    let approval = offer
        .approve(&mut source, &join.request().unwrap(), PIN, &WINDOWS_FACTOR)
        .unwrap();
    let mut linked = tablet
        .connect_link(join, &approval, PIN, SECOND_PIN, &TABLET_FACTOR)
        .unwrap();
    assert_eq!(
        source.cloud_namespace().unwrap(),
        linked.cloud_namespace().unwrap()
    );
    assert_ne!(
        private.cloud_namespace().unwrap(),
        linked.cloud_namespace().unwrap()
    );
    let namespace = linked.cloud_namespace().unwrap();
    assert_eq!(namespace.len(), 64);
    assert!(namespace.bytes().all(|c| c.is_ascii_hexdigit()));
    assert!(linked.list().unwrap().is_empty());
    assert_eq!(
        tablet
            .unlock_pin(PIN, &TABLET_FACTOR)
            .unwrap()
            .list()
            .unwrap(),
        vec![local]
    );
    let (offer, join) = invite();
    let approval = offer
        .approve(&mut source, &join.request().unwrap(), PIN, &WINDOWS_FACTOR)
        .unwrap();
    assert_eq!(
        tablet
            .connect_link(join, &approval, PIN, SECOND_PIN, &TABLET_FACTOR)
            .unwrap()
            .cloud_namespace()
            .unwrap(),
        namespace
    );
}

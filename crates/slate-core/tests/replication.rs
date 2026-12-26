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

#[test]
fn manual_transfer_of_two_vaults_reflects_moves_without_cross_vault_resurrection() {
    fn transfer(relay: &mut Relay, vault: &mut LocalVault, upload: bool) {
        vault.capture_sync_changes().unwrap();
        if upload {
            for id in vault.sync_entries().unwrap() {
                relay
                    .changes
                    .insert(id.clone(), vault.sync_envelope(&id).unwrap());
            }
            let existing: BTreeSet<_> = vault
                .list()
                .unwrap()
                .into_iter()
                .chain(vault.recently_deleted().unwrap())
                .collect();
            for id in vault.sync_photo_ids().unwrap() {
                if existing.contains(&id) {
                    relay
                        .photos
                        .insert(id.clone(), vault.sync_photo(&id).unwrap());
                }
            }
        } else {
            for blob in relay.changes.values() {
                vault.receive_sync_change(blob).unwrap();
            }
            vault.begin_sync_apply().unwrap();
            let existing: BTreeSet<_> = vault
                .list()
                .unwrap()
                .into_iter()
                .chain(vault.recently_deleted().unwrap())
                .collect();
            for id in vault.sync_photo_ids().unwrap() {
                if !existing.contains(&id)
                    && let Some(blob) = relay.photos.get(&id)
                {
                    vault.restore_encrypted_object(&id, blob).unwrap();
                }
            }
            vault.finish_sync().unwrap();
        }
    }
    fn connect(source: &mut LocalVault, pin: &[u8], tablet: &VaultSet) -> LocalVault {
        let offer = PairingOffer::new().unwrap();
        let join = PairingJoin::from_qr(&offer.qr_text()).unwrap();
        let approval = offer
            .approve(source, &join.request().unwrap(), pin, &[1; 32])
            .unwrap();
        tablet
            .connect_link(join, &approval, pin, pin, &[2; 32])
            .unwrap()
    }
    let root = Root::new();
    let windows = VaultSet::new(root.0.join("windows"));
    let tablet = VaultSet::new(root.0.join("tablet"));
    let (mut a, _) = windows.create_pin(b"1234", &[1; 32]).unwrap();
    let (mut b, _) = windows.create_pin(b"3456", &[1; 32]).unwrap();
    let id = a.import("move.png", b"synthetic moved pixels").unwrap();
    let mut tablet_a = connect(&mut a, b"1234", &tablet);
    let mut relay_a = Relay::default();
    let mut relay_b = Relay::default();
    transfer(&mut relay_a, &mut a, true);
    transfer(&mut relay_a, &mut tablet_a, false);
    assert_eq!(tablet_a.list().unwrap(), vec![id.clone()]);
    b.copy_photos_from(&mut a).unwrap();
    a.trash_photo(&id).unwrap();
    a.permanently_delete_trashed(&id).unwrap();
    transfer(&mut relay_a, &mut a, true);
    transfer(&mut relay_b, &mut b, true);
    transfer(&mut relay_a, &mut tablet_a, false);
    assert!(tablet_a.list().unwrap().is_empty());
    assert!(tablet_a.recently_deleted().unwrap().is_empty());
    let mut tablet_b = connect(&mut b, b"3456", &tablet);
    transfer(&mut relay_b, &mut tablet_b, false);
    assert_eq!(tablet_b.list().unwrap().len(), 1);
    let copied = &tablet_b.list().unwrap()[0];
    assert_eq!(
        &*tablet_b.read(copied).unwrap().bytes,
        b"synthetic moved pixels"
    );
    assert_eq!(
        b.cloud_namespace().unwrap(),
        tablet_b.cloud_namespace().unwrap()
    );
    assert_ne!(
        a.cloud_namespace().unwrap(),
        tablet_b.cloud_namespace().unwrap()
    );
}

#[test]
fn rotation_order_and_not_duplicate_decisions_converge_without_rewriting_originals() {
    use slate_core::device_connect::{ApprovalHost, ApprovalJoin};
    let root = Root::new();
    let (mut desktop, _) = VaultSet::new(root.0.join("desktop"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    let a = desktop.import("a.jpg", b"same original").unwrap();
    let b = desktop.import("b.jpg", b"same original").unwrap();
    let c = desktop.import("c.jpg", b"third original").unwrap();
    desktop.add_album("Trips").unwrap();
    desktop
        .move_to_album(&[a.clone(), b.clone()], Some(0))
        .unwrap();
    let host = ApprovalHost::from_device_factor(&[1; 32]);
    let join = ApprovalJoin::new(&host.descriptor(), b"2345").unwrap();
    let (_, packet) = host
        .approve(
            &VaultSet::new(root.0.join("desktop")),
            &[1; 32],
            join.request(),
            "parent",
        )
        .unwrap();
    let (mut tablet, _) = join
        .accept(&VaultSet::new(root.0.join("tablet")), &packet, &[2; 32])
        .unwrap();
    let mut relay = Relay::default();
    relay.exchange(&mut desktop);
    relay.exchange(&mut tablet);
    let original = desktop.sync_photo(&a).unwrap();
    desktop.rotate_photo(&a, true).unwrap();
    tablet.reorder_photo(&c, &a, true).unwrap();
    tablet.reorder_photo(&b, &a, false).unwrap();
    tablet.ignore_duplicate_pair(&a, &b).unwrap();
    relay.exchange(&mut desktop);
    relay.exchange(&mut tablet);
    relay.exchange(&mut desktop);
    for vault in [&mut desktop, &mut tablet] {
        let catalog = vault.albums().unwrap();
        assert_eq!(catalog.rotation(&a), 1);
        assert!(catalog.pair_ignored(&b, &a));
        let mut all = vault.list().unwrap();
        catalog.sort_photos(&mut all, true);
        assert!(all.iter().position(|id| id == &c) < all.iter().position(|id| id == &a));
        let mut album = vec![a.clone(), b.clone()];
        catalog.sort_photos(&mut album, false);
        assert_eq!(album, vec![b.clone(), a.clone()]);
        assert_eq!(vault.sync_photo(&a).unwrap(), original);
        vault.rotate_photo(&a, false).unwrap();
        assert_eq!(vault.albums().unwrap().rotation(&a), 0);
        assert!(vault.reorder_photo(&a, &c, false).is_err());
    }
}

#[test]
fn duplicate_review_separates_exact_similar_and_ignored_pairs() {
    use slate_core::duplicates::{Fingerprint, candidates};
    let root = Root::new();
    let (mut vault, _) = VaultSet::new(root.0.join("vault"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    let a = vault.import("a", b"a").unwrap();
    let b = vault.import("b", b"b").unwrap();
    let c = vault.import("c", b"c").unwrap();
    let fingerprint = |id: String, exact: u8, hash: u64| Fingerprint {
        id,
        exact: [exact; 32],
        difference: hash,
        width: 400,
        height: 300,
        color: [100; 3],
    };
    let inputs = vec![
        fingerprint(a.clone(), 1, 0),
        fingerprint(b.clone(), 1, 0),
        fingerprint(c.clone(), 2, 1),
    ];
    let pairs = candidates(&inputs, &vault.albums().unwrap());
    assert_eq!(pairs.len(), 3);
    assert!(pairs[0].exact);
    vault.ignore_duplicate_pair(&a, &b).unwrap();
    assert_eq!(candidates(&inputs, &vault.albums().unwrap()).len(), 2);
    assert_eq!(vault.list().unwrap().len(), 3);
}

#[cfg(windows)]
#[test]
fn metadata_save_tolerates_a_brief_windows_reader_without_delete_sharing() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = Root::new();
    let path = root.0.join("vault");
    let (mut vault, _) = VaultSet::new(&path).create_pin(b"2345", &[1; 32]).unwrap();
    let photo = vault.import("a", b"a").unwrap();
    vault.rotate_photo(&photo, true).unwrap();
    let reader = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path.join("albums.vcat"))
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(reader);
    });
    vault.rotate_photo(&photo, true).unwrap();
    release.join().unwrap();
    assert_eq!(vault.albums().unwrap().rotation(&photo), 2);
}

#[test]
fn backup_cleanup_excludes_undownloaded_photos_and_protects_restores() {
    use slate_core::device_connect::{ApprovalHost, ApprovalJoin};
    use slate_core::sync::PhotoState;
    let root = Root::new();
    let (mut source, _) = VaultSet::new(root.0.join("source"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    let active = source.import("active", b"a").unwrap();
    let trash = source.import("trash", b"b").unwrap();
    let deleted = source.import("deleted", b"c").unwrap();
    source.capture_sync_changes().unwrap();
    let host = ApprovalHost::from_device_factor(&[1; 32]);
    let join = ApprovalJoin::new(&host.descriptor(), b"2345").unwrap();
    let (_, packet) = host
        .approve(
            &VaultSet::new(root.0.join("source")),
            &[1; 32],
            join.request(),
            "parent",
        )
        .unwrap();
    let (mut receiver, _) = join
        .accept(&VaultSet::new(root.0.join("receiver")), &packet, &[2; 32])
        .unwrap();
    for id in source.sync_entries().unwrap() {
        receiver
            .receive_sync_change(&source.sync_envelope(&id).unwrap())
            .unwrap();
    }
    // Library records exist, but none of its photos has been downloaded.
    assert!(receiver.list().unwrap().is_empty());
    assert!(receiver.backup_cleanup_candidates().unwrap().is_empty());
    source.trash_photo(&trash).unwrap();
    source.trash_photo(&deleted).unwrap();
    source.permanently_delete_trashed(&deleted).unwrap();
    let upload_ids = String::from_utf8(source.replication_command(78, "", &[]).unwrap()).unwrap();
    assert!(upload_ids.lines().any(|id| id == active));
    assert!(!upload_ids.lines().any(|id| id == trash || id == deleted));
    let candidates = source.backup_cleanup_candidates().unwrap();
    assert_eq!(candidates.get(&trash), Some(&PhotoState::Trash));
    assert_eq!(candidates.get(&deleted), Some(&PhotoState::Deleted));
    assert!(!candidates.contains_key(&active));
    source.restore_trashed_photo(&trash).unwrap();
    assert!(
        String::from_utf8(source.replication_command(78, "", &[]).unwrap())
            .unwrap()
            .lines()
            .any(|id| id == trash)
    );
    assert!(
        !source
            .backup_cleanup_candidates()
            .unwrap()
            .contains_key(&trash)
    );
    source.begin_sync_apply().unwrap();
    assert!(source.backup_cleanup_candidates().is_err());
}

#[test]
fn incremental_manifests_reuse_verified_files_across_sessions_and_plan_only_additions() {
    use slate_core::PlanInput;
    let root = Root::new();
    let path = root.0.join("vault");
    let (mut vault, _) = VaultSet::new(&path).create_pin(b"2345", &[1; 32]).unwrap();
    for i in 0..100 {
        vault
            .import("photo", format!("original {i}").as_bytes())
            .unwrap();
    }
    vault.capture_sync_changes().unwrap();
    let remote_ids = vault.sync_entries().unwrap().into_iter().collect();
    assert_eq!(vault.backup_manifest_needed().unwrap().len(), 100);
    let first = vault.backup_manifest(false).unwrap();
    assert_eq!(first.verified, 100);
    for i in 0..10 {
        vault
            .import("new", format!("addition {i}").as_bytes())
            .unwrap();
    }
    let next = vault.backup_manifest(false).unwrap();
    assert_eq!(next.verified, 10);
    assert_eq!(next.reused, 100);
    drop(vault);
    let mut vault = VaultSet::new(&path).unlock_pin(b"2345", &[1; 32]).unwrap();
    assert!(vault.backup_manifest_needed().unwrap().is_empty());
    let reused = vault.backup_manifest(false).unwrap();
    assert_eq!(reused.verified, 0);
    assert_eq!(reused.reused, 110);
    let plan = vault
        .transfer_plan(PlanInput {
            remote_ids,
            changes: vec![],
            photos: first.photos,
        })
        .unwrap();
    assert_eq!(plan.upload_photos.len(), 10);
    assert_eq!(plan.upload_records.len(), 10);
    assert_eq!(plan.download_records, 0);
    assert!(plan.download_photos.is_empty());
    assert_eq!(vault.backup_manifest(true).unwrap().verified, 110);
}
#[test]
fn selected_drive_removal_intents_are_exact_encrypted_durable_and_acknowledged_individually() {
    let root = Root::new();
    let path = root.0.join("vault");
    let (mut vault, _) = VaultSet::new(&path).create_pin(b"2345", &[1; 32]).unwrap();
    let a = vault.import("a", b"a").unwrap();
    let b = vault.import("b", b"b").unwrap();
    let c = vault.import("c", b"c").unwrap();
    vault.trash_photo(&a).unwrap();
    vault.trash_photo(&b).unwrap();
    assert!(
        vault
            .queue_backup_removals(std::slice::from_ref(&c))
            .is_err()
    );
    vault
        .queue_backup_removals(&[a.clone(), b.clone()])
        .unwrap();
    vault.permanently_delete_trashed(&a).unwrap();
    drop(vault);
    let mut vault = VaultSet::new(&path).unlock_pin(b"2345", &[1; 32]).unwrap();
    assert_eq!(vault.pending_backup_removals().unwrap().len(), 2);
    let encrypted = std::fs::read(path.join("backup-removals")).unwrap();
    assert!(!encrypted.windows(a.len()).any(|w| w == a.as_bytes()));
    vault
        .acknowledge_backup_removals(std::slice::from_ref(&a))
        .unwrap();
    assert_eq!(vault.pending_backup_removals().unwrap(), vec![b.clone()]);
    vault.restore_trashed_photo(&b).unwrap();
    assert!(!vault.backup_cleanup_candidates().unwrap().contains_key(&b));
    assert_eq!(vault.read(&c).unwrap().bytes.as_slice(), b"c");
}

#[test]
fn sync_preview_authenticates_remote_deletion_without_applying_or_reuploading_photo() {
    use slate_core::PlanInput;
    let root = Root::new();
    let (mut desktop, _) = VaultSet::new(root.0.join("desktop"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    let offer = PairingOffer::new().unwrap();
    let join = PairingJoin::from_qr(&offer.qr_text()).unwrap();
    let approval = offer
        .approve(&mut desktop, &join.request().unwrap(), b"2345", &[1; 32])
        .unwrap();
    let mut tablet = VaultSet::new(root.0.join("tablet"))
        .accept_link(join, &approval, b"2345", &[2; 32])
        .unwrap();
    let photo = desktop.import("photo", b"pixels").unwrap();
    let mut relay = Relay::default();
    relay.exchange(&mut desktop);
    relay.exchange(&mut tablet);
    desktop.trash_photo(&photo).unwrap();
    desktop
        .queue_backup_removals(std::slice::from_ref(&photo))
        .unwrap();
    desktop.permanently_delete_trashed(&photo).unwrap();
    desktop
        .import("unrelated", b"not part of cloud removal")
        .unwrap();
    desktop.capture_sync_changes().unwrap();
    let local: BTreeSet<_> = tablet.sync_entries().unwrap().into_iter().collect();
    let deletions = desktop.backup_removal_records().unwrap();
    assert_eq!(deletions.len(), 1);
    let remote_ids: BTreeSet<_> = local.iter().cloned().chain(deletions).collect();
    let changes = remote_ids
        .difference(&local)
        .map(|id| desktop.sync_envelope(id).unwrap())
        .collect();
    let plan = tablet
        .transfer_plan(PlanInput {
            remote_ids,
            changes,
            photos: BTreeMap::new(),
        })
        .unwrap();
    assert!(plan.download_records > 0);
    assert!(plan.upload_photos.is_empty());
    assert_eq!(tablet.list().unwrap(), vec![photo.clone()]);
    assert_eq!(
        tablet
            .sync_entries()
            .unwrap()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        local
    );
    assert_eq!(tablet.read(&photo).unwrap().bytes.as_slice(), b"pixels");
}

#[test]
fn full_verification_bypasses_cached_checksums_and_rejects_tampered_ciphertext() {
    let root = Root::new();
    let path = root.0.join("vault");
    let (mut vault, _) = VaultSet::new(&path).create_pin(b"2345", &[1; 32]).unwrap();
    let id = vault.import("photo", b"pixels").unwrap();
    vault.backup_manifest(false).unwrap();
    assert_eq!(vault.backup_manifest(false).unwrap().reused, 1);
    let file = path.join(format!("{id}.vobj"));
    let mut bytes = std::fs::read(&file).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(file, bytes).unwrap();
    assert!(vault.backup_manifest(true).is_err());
}

#[test]
fn replacing_main_album_moves_photos_and_trash_syncs_default_and_routes_future_imports() {
    let root = Root::new();
    let (mut desktop, _) = VaultSet::new(root.0.join("desktop"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    assert!(desktop.remove_main_album("Trips").is_err());
    let offer = PairingOffer::new().unwrap();
    let join = PairingJoin::from_qr(&offer.qr_text()).unwrap();
    let approval = offer
        .approve(&mut desktop, &join.request().unwrap(), b"2345", &[1; 32])
        .unwrap();
    let mut tablet = VaultSet::new(root.0.join("tablet"))
        .accept_link(join, &approval, b"2345", &[2; 32])
        .unwrap();
    desktop.add_album("Trips").unwrap();
    desktop.add_album("Keep").unwrap();
    let a = desktop.import("main", b"a").unwrap();
    let b = desktop.import("trash", b"b").unwrap();
    desktop.trash_photo(&b).unwrap();
    let c = desktop.import("keep", b"c").unwrap();
    desktop
        .move_to_named_album(std::slice::from_ref(&c), "Keep")
        .unwrap();
    desktop.remove_main_album("Trips").unwrap();
    let next = desktop.import("new", b"new").unwrap();
    let cat = desktop.albums().unwrap();
    let trips = cat.album_index("Trips");
    assert!(!cat.main_visible());
    assert_eq!(cat.album_for(&a), trips);
    assert_eq!(cat.album_for(&b), trips);
    assert_eq!(cat.album_for(&next), trips);
    assert_eq!(cat.album_for(&c), cat.album_index("Keep"));
    assert!(desktop.delete_empty_album("Trips").is_err());
    let mut relay = Relay::default();
    relay.exchange(&mut desktop);
    relay.exchange(&mut tablet);
    relay.exchange(&mut desktop);
    let cat = tablet.albums().unwrap();
    assert!(!cat.main_visible());
    assert_eq!(cat.default_album(), cat.album_index("Trips"));
    let tablet_import = tablet.import("tablet import", b"tablet").unwrap();
    assert_eq!(
        tablet.albums().unwrap().album_for(&tablet_import),
        cat.default_album()
    );
    tablet.restore_trashed_photo(&b).unwrap();
    assert_eq!(tablet.albums().unwrap().album_for(&b), cat.default_album());
    assert_eq!(tablet.read(&a).unwrap().bytes.as_slice(), b"a");
    assert_eq!(tablet.read(&c).unwrap().bytes.as_slice(), b"c");
    drop(tablet);
    let mut tablet = VaultSet::new(root.0.join("tablet"))
        .unlock_pin(b"2345", &[2; 32])
        .unwrap();
    assert!(!tablet.albums().unwrap().main_visible());
}

#[test]
fn recovering_permanently_deleted_backup_creates_a_syncable_copy_and_preserves_existing_photos() {
    let root = Root::new();
    let (mut vault, _) = VaultSet::new(root.0.join("vault"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    let id = vault.import("original.jpg", b"pixels").unwrap();
    let blob = vault.sync_photo(&id).unwrap();
    assert!(!vault.recover_cloud_photo(&id, &blob).unwrap());
    vault.trash_photo(&id).unwrap();
    vault
        .queue_backup_removals(std::slice::from_ref(&id))
        .unwrap();
    vault.permanently_delete_trashed(&id).unwrap();
    vault.capture_sync_changes().unwrap();
    let mut corrupt = blob.clone();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 1;
    assert!(vault.recover_cloud_photo(&id, &corrupt).is_err());
    assert!(vault.recover_cloud_photo(&id, &blob).unwrap());
    let recovered = vault.list().unwrap();
    assert_eq!(recovered.len(), 1);
    assert_ne!(recovered[0], id);
    vault.finish_sync().unwrap();
    assert_eq!(vault.list().unwrap(), recovered);
    assert_eq!(
        vault.read(&recovered[0]).unwrap().bytes.as_slice(),
        b"pixels"
    );
}

fn link_for_catalog(source: &mut LocalVault, destination: &VaultSet, pin: &[u8]) -> LocalVault {
    let offer = PairingOffer::new().unwrap();
    let join = PairingJoin::from_qr(&offer.qr_text()).unwrap();
    let approval = offer
        .approve(source, &join.request().unwrap(), pin, &[1; 32])
        .unwrap();
    destination
        .accept_link(join, &approval, pin, &[2; 32])
        .unwrap()
}

fn catalog_plan(vault: &mut LocalVault, relay: &Relay) -> slate_core::Result<slate_core::SyncPlan> {
    let input = slate_core::PlanInput {
        remote_ids: relay.changes.keys().cloned().collect(),
        changes: Vec::new(),
        photos: relay
            .photos
            .iter()
            .map(|(id, bytes)| (id.clone(), format!("{:x}", md5::compute(bytes))))
            .collect(),
    };
    let reply = vault.replication_command(82, "", &serde_json::to_vec(&input).unwrap())?;
    Ok(serde_json::from_slice(&reply).unwrap())
}

#[test]
fn packed_catalog_resumes_two_new_vaults_and_downloads_only_missing_photos() {
    let root = Root::new();
    let sources = VaultSet::new(root.0.join("desktop"));
    let tablets = VaultSet::new(root.0.join("tablet"));
    let mut other_catalog = Vec::new();
    for pin in [b"2345", b"6789"] {
        let (mut source, _) = sources.create_pin(pin, &[1; 32]).unwrap();
        let mut tablet = link_for_catalog(&mut source, &tablets, pin);
        let first = source.import("first", b"first photo").unwrap();
        source.add_album("Private album").unwrap();
        source
            .move_to_named_album(std::slice::from_ref(&first), "Private album")
            .unwrap();
        let mut relay = Relay::default();
        relay.exchange(&mut source);
        let uploaded = source.sync_entries().unwrap().join("\n");
        let bundle = source
            .replication_command(96, "", uploaded.as_bytes())
            .unwrap();
        assert_eq!(&bundle[..8], b"SLTCAT01");
        assert!(!bundle.windows(13).any(|w| w == b"Private album"));
        assert_eq!(
            source
                .replication_command(96, "", uploaded.as_bytes())
                .unwrap(),
            bundle
        );
        // Pending changes must not be published via the catalog. Older catalogs
        // can still accelerate a first sync after other devices add changes.
        let second = source.import("second", b"second photo").unwrap();
        source.capture_sync_changes().unwrap();
        assert!(
            source
                .replication_command(96, "", uploaded.as_bytes())
                .unwrap()
                .is_empty()
        );
        relay.exchange(&mut source);
        let mut damaged = bundle.clone();
        *damaged.last_mut().unwrap() ^= 1;
        for invalid in [
            &other_catalog[..],
            &damaged,
            &bundle[..bundle.len() - 1],
            b"SLTCAT01",
        ] {
            assert!(
                tablet
                    .replication_command(97, "", invalid)
                    .unwrap()
                    .is_empty()
            );
            assert!(tablet.replication_command(98, "", &[]).unwrap().is_empty());
        }
        assert_eq!(
            tablet.replication_command(97, "", &bundle).unwrap(),
            uploaded.as_bytes()
        );
        assert!(catalog_plan(&mut tablet, &relay).is_err());
        assert!(tablet.sync_entries().unwrap().is_empty());
        drop(tablet);
        let mut tablet = tablets.unlock_pin(pin, &[2; 32]).unwrap();
        assert_eq!(
            tablet.replication_command(98, "", &[]).unwrap(),
            uploaded.as_bytes()
        );
        for (id, blob) in &relay.changes {
            if !uploaded.lines().any(|existing| existing == id) {
                assert_eq!(
                    tablet.replication_command(99, "", blob).unwrap(),
                    id.as_bytes()
                );
            }
        }
        let plan = catalog_plan(&mut tablet, &relay).unwrap();
        assert_eq!(plan.download_photos.len(), 2);
        assert_eq!(plan.download_records, relay.changes.len());
        assert!(tablet.list().unwrap().is_empty());
        assert!(tablet.albums().unwrap().names().is_empty());
        // A staged item not in the rechecked inventory has no effect.
        let mut old = Relay::default();
        for id in uploaded.lines() {
            old.changes.insert(id.into(), relay.changes[id].clone());
        }
        old.photos = relay.photos.clone();
        assert_eq!(
            catalog_plan(&mut tablet, &old).unwrap().download_photos,
            std::slice::from_ref(&first)
        );
        let ids: Vec<_> = relay.changes.keys().cloned().collect();
        tablet
            .replication_command(100, "more", ids[0].as_bytes())
            .unwrap();
        drop(tablet);
        let mut tablet = tablets.unlock_pin(pin, &[2; 32]).unwrap();
        assert_eq!(
            catalog_plan(&mut tablet, &relay).unwrap().download_records,
            ids.len() - 1
        );
        tablet
            .replication_command(100, "", ids.join("\n").as_bytes())
            .unwrap();
        assert!(tablet.replication_command(98, "", &[]).unwrap().is_empty());
        tablet.begin_sync_apply().unwrap();
        tablet
            .restore_encrypted_object(&first, &relay.photos[&first])
            .unwrap();
        drop(tablet);
        let mut tablet = tablets.unlock_pin(pin, &[2; 32]).unwrap();
        let resumed = catalog_plan(&mut tablet, &relay).unwrap();
        assert_eq!(resumed.download_photos, std::slice::from_ref(&second));
        assert_eq!(resumed.download_records, 0);
        assert!(resumed.upload_records.is_empty());
        tablet.begin_sync_apply().unwrap();
        tablet
            .restore_encrypted_object(&second, &relay.photos[&second])
            .unwrap();
        tablet.finish_sync().unwrap();
        assert!(
            catalog_plan(&mut tablet, &relay)
                .unwrap()
                .download_photos
                .is_empty()
        );
        assert_eq!(tablet.albums().unwrap().album_for(&first), Some(0));
        assert_eq!(
            tablet.read(&second).unwrap().bytes.as_slice(),
            b"second photo"
        );
        // Exit immediately after the final journal commit, before op 44.
        // On restart the edit must apply even without another photo transfer.
        source.rotate_photo(&first, true).unwrap();
        relay.exchange(&mut source);
        let entries = source.replication_command(34, "", &[]).unwrap();
        let metadata = source.replication_command(96, "", &entries).unwrap();
        let incoming = tablet.replication_command(97, "", &metadata).unwrap();
        assert!(!incoming.is_empty());
        tablet.replication_command(100, "", &incoming).unwrap();
        drop(tablet);
        let mut resumed = tablets.unlock_pin(pin, &[2; 32]).unwrap();
        assert_eq!(resumed.albums().unwrap().rotation(&first), 1);
        assert_eq!(
            catalog_plan(&mut resumed, &relay).unwrap().download_records,
            0
        );
        other_catalog = bundle;
    }
}

#[test]
fn individual_legacy_records_resume_and_corrupt_staging_never_mutates_the_library() {
    let root = Root::new();
    let (mut source, _) = VaultSet::new(root.0.join("pc"))
        .create_pin(b"2345", &[1; 32])
        .unwrap();
    let mut tablet = link_for_catalog(&mut source, &VaultSet::new(root.0.join("tablet")), b"2345");
    let photo = source.import("sample", b"original").unwrap();
    let mut relay = Relay::default();
    relay.exchange(&mut source);
    let (id, blob) = relay.changes.first_key_value().unwrap();
    tablet.replication_command(99, "", blob).unwrap();
    let stage = tablet.storage_root().join("sync-staging-v1").join(id);
    std::fs::write(&stage, b"damaged").unwrap();
    assert!(catalog_plan(&mut tablet, &relay).is_err());
    assert!(tablet.replication_command(100, "", id.as_bytes()).is_err());
    assert!(tablet.replication_command(98, "", &[]).unwrap().is_empty());
    assert!(tablet.sync_entries().unwrap().is_empty());
    assert!(
        tablet
            .replication_command(100, "", b"../vault.header")
            .is_err()
    );
    for _ in 0..2 {
        tablet.replication_command(99, "", blob).unwrap();
    }
    assert_eq!(
        catalog_plan(&mut tablet, &relay).unwrap().download_photos,
        [photo]
    );
    tablet.replication_command(100, "", id.as_bytes()).unwrap();
    assert!(tablet.replication_command(98, "", &[]).unwrap().is_empty());
    assert_eq!(tablet.sync_entries().unwrap(), std::slice::from_ref(id));
}

#[test]
fn android_previews_are_encrypted_bound_to_rotation_and_purged_with_the_original() {
    let root = Root::new();
    let set = VaultSet::new(&root.0);
    let (mut vault, _) = set.create_pin(b"2345", &[1; 32]).unwrap();
    let a = vault.import("a", b"original").unwrap();
    let b = vault.import("b", b"other").unwrap();
    let directory = vault.storage_root().join("android-thumbnails-v1");
    let path = directory.join(format!("{a}-1.thumb"));
    assert!(vault.replication_command(101, &a, &[1]).unwrap().is_empty());
    vault
        .replication_command(102, &a, b"\x01private thumbnail")
        .unwrap();
    let encrypted = std::fs::read(&path).unwrap();
    assert!(!encrypted.windows(17).any(|v| v == b"private thumbnail"));
    vault.vault.lock();
    assert!(vault.replication_command(101, &a, &[1]).is_err());
    let mut vault = set.unlock_pin(b"2345", &[1; 32]).unwrap();
    assert_eq!(
        vault.replication_command(101, &a, &[1]).unwrap(),
        b"private thumbnail"
    );
    std::fs::write(directory.join(format!("{a}-0.thumb")), &encrypted).unwrap();
    std::fs::write(directory.join(format!("{b}-1.thumb")), &encrypted).unwrap();
    assert!(vault.replication_command(101, &a, &[0]).unwrap().is_empty());
    assert!(vault.replication_command(101, &b, &[1]).unwrap().is_empty());
    vault.trash_photo(&a).unwrap();
    assert_eq!(
        vault.replication_command(104, &a, &[]).unwrap(),
        b"original"
    );
    assert_eq!(
        vault.replication_command(101, &a, &[1]).unwrap(),
        b"private thumbnail"
    );
    vault.permanently_delete_trashed(&a).unwrap();
    vault
        .replication_command(102, &a, b"\x01late preview")
        .unwrap();
    assert!(!path.exists());
    assert!(vault.replication_command(104, &a, &[]).unwrap().is_empty());
    assert_eq!(vault.replication_command(104, &b, &[]).unwrap(), b"other");
}

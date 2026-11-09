use slate_core::*;
const PASS: &[u8] = b"a long private passphrase";
const DEVICE: [u8; 32] = [7; 32];

#[test]
fn encrypt_lock_unlock_recover_and_reject_tampering() {
    let (header, recovery, mut vault) = Vault::create(PASS, &DEVICE).unwrap();
    let object = vault
        .import("secret-name.jpg", b"synthetic private pixels")
        .unwrap();
    let second = vault
        .import("secret-name.jpg", b"synthetic private pixels")
        .unwrap();
    assert_ne!(object.envelope(), second.envelope());
    for needle in [
        b"secret-name.jpg".as_slice(),
        b"synthetic private pixels".as_slice(),
    ] {
        assert!(!object.envelope().windows(needle.len()).any(|w| w == needle));
    }
    vault.lock();
    assert!(matches!(
        vault.decrypt(object.envelope()),
        Err(VaultError::Locked)
    ));
    assert_eq!(
        vault.unlock(&header, b"wrong password", &DEVICE),
        Err(VaultError::Authentication)
    );
    assert_eq!(
        vault.unlock(&header, PASS, &[9; 32]),
        Err(VaultError::Authentication)
    );
    vault.unlock(&header, PASS, &DEVICE).unwrap();
    let photo = vault.decrypt(object.envelope()).unwrap();
    assert_eq!(&*photo.name, "secret-name.jpg");
    assert_eq!(&*photo.bytes, b"synthetic private pixels");
    // Every envelope byte is authenticated, including IDs, version, nonce and key wrapping.
    for i in 0..object.envelope().len() {
        let mut corrupt = object.envelope().to_vec();
        corrupt[i] ^= 1;
        assert!(vault.decrypt(&corrupt).is_err(), "byte {i}");
    }
    for len in 0..object.envelope().len() {
        assert!(vault.decrypt(&object.envelope()[..len]).is_err());
    }
    let mut extra = object.envelope().to_vec();
    extra.push(0);
    assert!(vault.decrypt(&extra).is_err());
    let (_, _, mut other) = Vault::create(PASS, &DEVICE).unwrap();
    assert!(other.decrypt(object.envelope()).is_err());
    let new_pass = b"a different long passphrase";
    let (next, new_recovery, mut recovered) =
        Vault::recover(&header, recovery.as_bytes(), new_pass, &[9; 32]).unwrap();
    assert_ne!(*recovery, *new_recovery);
    assert_eq!(
        &*recovered.decrypt(object.envelope()).unwrap().bytes,
        b"synthetic private pixels"
    );
    assert!(Vault::recover(&next, recovery.as_bytes(), new_pass, &DEVICE).is_err());
    assert!(recovered.unlock(&next, PASS, &DEVICE).is_err());
    recovered.unlock(&next, new_pass, &[9; 32]).unwrap();
    for i in 0..header.len() {
        let mut corrupt = header.clone();
        corrupt[i] ^= 1;
        // Password slot cannot authenticate recovery-slot corruption, so check that slot via recovery.
        if i < 112 {
            assert!(Vault::default().unlock(&corrupt, PASS, &DEVICE).is_err());
        } else {
            assert!(Vault::recover(&corrupt, recovery.as_bytes(), PASS, &DEVICE).is_err());
        }
    }
}

#[test]
fn persistence_and_path_validation() {
    let root =
        std::env::temp_dir().join(format!("slate-test-{}", hex(&random_secret().unwrap()[..])));
    let mut local = LocalVault::new(&root);
    let recovery = local.create(PASS, &DEVICE).unwrap();
    assert_eq!(local.unlock_kind().unwrap(), Some(UnlockKind::Passphrase));
    assert!(local.create(PASS, &DEVICE).is_err()); // Never overwrite an existing vault.
    local.unlock(PASS, &DEVICE).unwrap();
    let id = local.import("fixture.png", b"test pixels").unwrap();
    local.vault.lock();
    assert_eq!(local.list(), Err(VaultError::Locked));
    let mut reopened = LocalVault::new(&root);
    reopened.unlock(PASS, &DEVICE).unwrap();
    assert_eq!(reopened.list().unwrap(), vec![id.clone()]);
    assert_eq!(&*reopened.read(&id).unwrap().bytes, b"test pixels");
    assert!(reopened.read("../../elsewhere").is_err());
    reopened
        .recover(recovery.as_bytes(), b"new long passphrase", &[3; 32])
        .unwrap();
    reopened.vault.lock();
    reopened.unlock(b"new long passphrase", &[3; 32]).unwrap();
    assert!(reopened.read(&id).is_ok());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pin_vault_keeps_photos_through_recovery() {
    let root = std::env::temp_dir().join(format!(
        "slate-pin-test-{}",
        hex(&random_secret().unwrap()[..])
    ));
    let mut local = LocalVault::new(&root);
    assert_eq!(local.unlock_kind().unwrap(), None);
    for invalid in [&b"123"[..], &b"12345"[..], &b"12x4"[..]] {
        assert_eq!(
            local.create_with(UnlockKind::Pin, invalid, &DEVICE),
            Err(VaultError::InvalidPin)
        );
    }
    let recovery = local
        .create_with(UnlockKind::Pin, b"0246", &DEVICE)
        .unwrap();
    assert_eq!(local.unlock_kind().unwrap(), Some(UnlockKind::Pin));
    let id = local.import("pin-fixture.png", b"test pixels").unwrap();
    local.vault.lock();
    assert_eq!(
        local.unlock(b"0247", &DEVICE),
        Err(VaultError::Authentication)
    );
    assert_eq!(
        local.unlock(b"0246", &[9; 32]),
        Err(VaultError::Authentication)
    );
    local.unlock(b"0246", &DEVICE).unwrap();
    assert_eq!(&*local.read(&id).unwrap().bytes, b"test pixels");
    let rotated = local
        .recover_with(recovery.as_bytes(), UnlockKind::Pin, b"8102", &[9; 32])
        .unwrap();
    assert_ne!(recovery, rotated);
    assert_eq!(local.unlock_kind().unwrap(), Some(UnlockKind::Pin));
    assert_eq!(
        local.unlock(b"0246", &DEVICE),
        Err(VaultError::Authentication)
    );
    local.unlock(b"8102", &[9; 32]).unwrap();
    assert_eq!(&*local.read(&id).unwrap().bytes, b"test pixels");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn policy_and_hostile_formats() {
    assert!(matches!(
        Vault::create(b"1234", &DEVICE),
        Err(VaultError::WeakPassphrase)
    ));
    for bytes in [vec![], vec![0; 184], vec![0; MAX_ENVELOPE + 1]] {
        assert!(Vault::default().unlock(&bytes, PASS, &DEVICE).is_err());
        assert!(Vault::default().decrypt(&bytes).is_err());
    }
    let (_, _, mut vault) = Vault::create(PASS, &DEVICE).unwrap();
    assert!(vault.import("x", &[]).is_err());
    assert!(vault.import(&"x".repeat(256), b"pixels").is_err());
    assert!(vault.import("x", &vec![0; MAX_MEDIA + 1]).is_err());
}

#[test]
fn album_catalog_encrypts_names_and_preserves_membership() {
    let root = std::env::temp_dir().join(format!(
        "slate-album-test-{}",
        hex(&random_secret().unwrap()[..])
    ));
    let mut local = LocalVault::new(&root);
    let recovery = local.create(PASS, &DEVICE).unwrap();
    let one = local.import("first.png", b"first").unwrap();
    let two = local.import("second.png", b"second").unwrap();
    let unassigned = local.import("third.png", b"third").unwrap();
    assert!(local.albums().unwrap().names().is_empty());
    local.add_album("Private Weekend").unwrap();
    assert!(matches!(
        local.add_album("private weekend"),
        Err(VaultError::DuplicateAlbum)
    ));
    let catalog = local
        .move_to_album(&[one.clone(), two.clone()], Some(0))
        .unwrap();
    assert_eq!(catalog.album_for(&one), Some(0));
    assert_eq!(catalog.album_for(&two), Some(0));
    assert_eq!(catalog.album_for(&unassigned), None);
    let file = root.join("albums.vcat");
    let mut encrypted = std::fs::read(&file).unwrap();
    let name = b"Private Weekend";
    assert!(!encrypted.windows(name.len()).any(|bytes| bytes == name));
    local.vault.lock();
    assert!(matches!(local.albums(), Err(VaultError::Locked)));
    let mut reopened = LocalVault::new(&root);
    reopened
        .recover(recovery.as_bytes(), b"a new long passphrase", &[3; 32])
        .unwrap();
    assert_eq!(reopened.albums().unwrap().names(), ["Private Weekend"]);
    assert_eq!(reopened.albums().unwrap().album_for(&one), Some(0));
    reopened
        .move_to_album(std::slice::from_ref(&one), None)
        .unwrap();
    assert_eq!(reopened.albums().unwrap().album_for(&one), None);
    assert_eq!(reopened.albums().unwrap().album_for(&two), Some(0));
    assert_eq!(&*reopened.read(&one).unwrap().bytes, b"first");
    encrypted[0] ^= 1;
    std::fs::write(file, encrypted).unwrap();
    assert!(matches!(reopened.albums(), Err(VaultError::Authentication)));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_empty_album_preserves_other_albums_and_trashed_photos() {
    let root = std::env::temp_dir().join(format!(
        "slate-album-delete-test-{}",
        hex(&random_secret().unwrap()[..16])
    ));
    let mut vault = LocalVault::new(&root);
    vault.create(PASS, &DEVICE).unwrap();
    vault.add_album("Old").unwrap();
    vault.add_album("Keep").unwrap();
    let old = vault.import("old.png", b"old").unwrap();
    let keep = vault.import("keep.png", b"keep").unwrap();
    vault
        .move_to_named_album(std::slice::from_ref(&old), "Old")
        .unwrap();
    vault
        .move_to_named_album(std::slice::from_ref(&keep), "Keep")
        .unwrap();
    assert!(matches!(
        vault.delete_empty_album("Old"),
        Err(VaultError::AlbumNotEmpty)
    ));
    assert!(matches!(
        vault.delete_empty_album("Main Album"),
        Err(VaultError::AlbumNotFound)
    ));

    vault.trash_photo(&old).unwrap();
    let catalog = vault.delete_empty_album("Old").unwrap();
    assert_eq!(catalog.names(), ["Keep"]);
    assert_eq!(catalog.album_for(&keep), Some(0));
    assert_eq!(catalog.album_for(&old), None);
    vault.restore_trashed_photo(&old).unwrap();
    assert_eq!(&*vault.read(&old).unwrap().bytes, b"old");
    assert_eq!(vault.albums().unwrap().album_for(&old), None);
    std::fs::remove_dir_all(root).unwrap();
}

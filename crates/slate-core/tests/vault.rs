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

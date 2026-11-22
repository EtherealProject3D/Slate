use slate_core::{
    VaultError,
    device_connect::{ApprovalHost, ApprovalJoin},
    hex, random_secret,
    vault_set::VaultSet,
};
use std::path::PathBuf;
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "slate-device-connect-{}",
            hex(&random_secret().unwrap()[..16])
        )))
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[test]
fn pin_selects_requested_vault_only_after_approval_and_other_vault_survives_removal() {
    let root = Root::new();
    let windows = VaultSet::new(root.0.join("windows"));
    let tablet = VaultSet::new(root.0.join("tablet"));
    let (mut a, _) = windows.create_pin(b"1234", &[1; 32]).unwrap();
    let (mut b, _) = windows.create_pin(b"3456", &[1; 32]).unwrap();
    let a_photo = a.import("a.png", b"private a").unwrap();
    let b_photo = b.import("b.png", b"private b").unwrap();
    let host = ApprovalHost::from_device_factor(&[1; 32]);
    let join = ApprovalJoin::new(&host.descriptor(), b"3456").unwrap();
    assert_eq!(
        host.confirmation_code(join.request()).unwrap(),
        join.confirmation_code().unwrap()
    );
    let (mut approved, packet) = host
        .approve(&windows, &[1; 32], join.request(), "drive-parent")
        .unwrap();
    assert_eq!(approved.list().unwrap(), vec![b_photo.clone()]);
    let (mut connected, parent) = join.accept(&tablet, &packet, &[2; 32]).unwrap();
    assert_eq!(parent, "drive-parent");
    assert_eq!(
        b.cloud_namespace().unwrap(),
        connected.cloud_namespace().unwrap()
    );
    assert!(connected.list().unwrap().is_empty());
    connected
        .restore_encrypted_object(&b_photo, &b.encrypted_object(&b_photo).unwrap())
        .unwrap();
    let (mut local, _) = tablet.create_pin(b"1234", &[2; 32]).unwrap();
    let local_photo = local.import("local.png", b"keep this vault").unwrap();
    tablet.remove_current(&mut connected).unwrap();
    assert!(tablet.unlock_pin(b"3456", &[2; 32]).is_err());
    assert_eq!(
        tablet
            .unlock_pin(b"1234", &[2; 32])
            .unwrap()
            .list()
            .unwrap(),
        vec![local_photo]
    );
    assert_eq!(
        windows
            .unlock_pin(b"1234", &[1; 32])
            .unwrap()
            .list()
            .unwrap(),
        vec![a_photo]
    );
    assert_eq!(
        windows
            .unlock_pin(b"3456", &[1; 32])
            .unwrap()
            .list()
            .unwrap(),
        vec![b_photo]
    );
}
#[test]
fn approvals_reject_tampering_wrong_device_and_wrong_pin() {
    let root = Root::new();
    let windows = VaultSet::new(root.0.join("windows"));
    let tablet = VaultSet::new(root.0.join("tablet"));
    windows.create_pin(b"1234", &[1; 32]).unwrap();
    let host = ApprovalHost::from_device_factor(&[1; 32]);
    let join = ApprovalJoin::new(&host.descriptor(), b"9999").unwrap();
    assert!(
        host.approve(&windows, &[1; 32], join.request(), "parent")
            .is_err()
    );
    let join = ApprovalJoin::new(&host.descriptor(), b"1234").unwrap();
    let mut tampered = join.request().to_vec();
    tampered[56] ^= 1;
    assert!(
        host.approve(&windows, &[1; 32], &tampered, "parent")
            .is_err()
    );
    let (_, mut approval) = host
        .approve(&windows, &[1; 32], join.request(), "parent")
        .unwrap();
    approval[0] ^= 1;
    assert!(join.accept(&tablet, &approval, &[2; 32]).is_err());
    let other = ApprovalHost::from_device_factor(&[3; 32]);
    let join = ApprovalJoin::new(&host.descriptor(), b"1234").unwrap();
    assert!(
        other
            .approve(&windows, &[1; 32], join.request(), "parent")
            .is_err()
    );
    let other_join = ApprovalJoin::new(&host.descriptor(), b"1234").unwrap();
    let (_, approval) = host
        .approve(&windows, &[1; 32], join.request(), "parent")
        .unwrap();
    assert!(other_join.accept(&tablet, &approval, &[2; 32]).is_err());
}
#[test]
fn removing_primary_preserves_secondary_vault_and_device_configuration() {
    let root = Root::new();
    let windows = VaultSet::new(root.0.join("windows"));
    let (mut a, _) = windows.create_pin(b"1234", &[1; 32]).unwrap();
    let (mut b, _) = windows.create_pin(b"3456", &[1; 32]).unwrap();
    let photo = b.import("b.png", b"keep").unwrap();
    std::fs::write(
        root.0.join("windows/device.dpapi"),
        b"protected device fixture",
    )
    .unwrap();
    windows.remove_current(&mut a).unwrap();
    assert!(windows.has_pin_vault().unwrap());
    assert!(matches!(
        windows.unlock_pin(b"1234", &[1; 32]),
        Err(VaultError::Authentication)
    ));
    assert_eq!(
        windows
            .unlock_pin(b"3456", &[1; 32])
            .unwrap()
            .list()
            .unwrap(),
        vec![photo]
    );
    assert_eq!(
        std::fs::read(root.0.join("windows/device.dpapi")).unwrap(),
        b"protected device fixture"
    );
}

//! Short-lived, revocable access to one authenticated object, never the vault master key.
use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
pub(crate) struct ReadSession {
    alive: AtomicBool,
    deadline: Mutex<Option<Instant>>,
}
impl ReadSession {
    pub(crate) fn new() -> Self {
        Self {
            alive: AtomicBool::new(true),
            deadline: Mutex::new(Some(Instant::now() + Duration::from_secs(300))),
        }
    }
    pub(crate) fn deadline(&self, value: Option<Instant>) {
        if let Ok(mut deadline) = self.deadline.lock() {
            *deadline = value;
        }
    }
    pub(crate) fn revoke(&self) {
        self.alive.store(false, Ordering::Release);
    }
    fn valid(&self) -> bool {
        self.alive.load(Ordering::Acquire)
            && self
                .deadline
                .lock()
                .is_ok_and(|deadline| deadline.is_none_or(|d| Instant::now() < d))
    }
}
pub struct PhotoReadPermit {
    key: Zeroizing<[u8; 32]>,
    prefix: [u8; 112],
    session: Arc<ReadSession>,
}
impl PhotoReadPermit {
    pub fn is_valid(&self) -> bool {
        self.session.valid()
    }
    pub fn decrypt(&self, blob: &[u8]) -> Result<Photo> {
        if !self.is_valid() {
            return Err(VaultError::Locked);
        }
        if blob.len() < 154 || blob.len() > MAX_ENVELOPE || blob[..112] != self.prefix {
            return Err(VaultError::Authentication);
        }
        let payload = open(&self.key, &blob[112..], &self.prefix)?;
        let photo = photo_payload(&payload)?;
        if !self.is_valid() {
            return Err(VaultError::Locked);
        }
        Ok(photo)
    }
}
pub struct PhotoReadTicket {
    permit: PhotoReadPermit,
    path: PathBuf,
}
impl PhotoReadTicket {
    pub fn is_valid(&self) -> bool {
        self.permit.is_valid()
    }
    pub fn read(&self) -> Result<Photo> {
        if !self.is_valid() {
            return Err(VaultError::Locked);
        }
        self.permit
            .decrypt(&read_bounded(&self.path, MAX_ENVELOPE)?)
    }
}
impl Vault {
    pub fn photo_read_permit(&mut self, id: &str, prefix: &[u8]) -> Result<PhotoReadPermit> {
        if !valid_id(id)
            || prefix.len() != 112
            || &prefix[..8] != OBJECT_MAGIC
            || hex(&prefix[24..40]) != id
        {
            return Err(VaultError::InvalidFormat);
        }
        let session = self.session()?;
        if prefix[8..24] != session.vault_id {
            return Err(VaultError::Authentication);
        }
        let key = open(
            &session.master,
            &prefix[40..112],
            &slot_aad(&prefix[..40], b"data-key"),
        )?;
        Ok(PhotoReadPermit {
            key: Zeroizing::new(
                key.as_slice()
                    .try_into()
                    .map_err(|_| VaultError::InvalidFormat)?,
            ),
            prefix: prefix.try_into().map_err(|_| VaultError::InvalidFormat)?,
            session: Arc::clone(&session.reads),
        })
    }
}
impl LocalVault {
    pub fn photo_read_ticket(&mut self, id: &str, trashed: bool) -> Result<PhotoReadTicket> {
        self.vault.session()?;
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        let root = if trashed {
            self.root.join("recently-deleted")
        } else {
            self.root.clone()
        };
        let path = root.join(format!("{id}.vobj"));
        let mut prefix = [0; 112];
        File::open(&path)?.read_exact(&mut prefix)?;
        let permit = self.vault.photo_read_permit(id, &prefix)?;
        Ok(PhotoReadTicket { permit, path })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permits_are_bound_authenticated_and_revoked_on_lock_expiry_and_drop() {
        let root = std::env::temp_dir().join(format!(
            "slate-read-ticket-{}",
            hex(&random::<16>().unwrap())
        ));
        let (mut vault, _) = crate::vault_set::VaultSet::new(&root)
            .create_pin(b"2345", &[1; 32])
            .unwrap();
        let id = vault.import("private name", b"pixels").unwrap();
        let other = vault.import("other", b"different").unwrap();
        let a = vault.photo_read_ticket(&id, false).unwrap();
        assert_eq!(a.read().unwrap().bytes.as_slice(), b"pixels");
        let blob = std::fs::read(root.join(format!("{other}.vobj"))).unwrap();
        assert!(a.permit.decrypt(&blob).is_err());
        let mut blob = std::fs::read(root.join(format!("{id}.vobj"))).unwrap();
        let last = blob.len() - 1;
        blob[last] ^= 1;
        assert!(a.permit.decrypt(&blob).is_err());
        vault.vault.lock();
        assert!(matches!(a.read(), Err(VaultError::Locked)));
        drop(vault);
        let mut vault = crate::vault_set::VaultSet::new(&root)
            .unlock_pin(b"2345", &[1; 32])
            .unwrap();
        assert!(!a.is_valid());
        let b = vault.photo_read_ticket(&id, false).unwrap();
        b.permit
            .session
            .deadline(Some(Instant::now() - Duration::from_secs(1)));
        assert!(matches!(b.read(), Err(VaultError::Locked)));
        vault.vault.touch();
        let c = vault.photo_read_ticket(&id, false).unwrap();
        drop(vault);
        assert!(!c.is_valid());
        let _ = std::fs::remove_dir_all(root);
    }
}

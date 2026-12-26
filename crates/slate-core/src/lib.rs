//! Local vault encryption. Cloud transfer and sync remain disabled.
#![forbid(unsafe_code)]
pub mod device_connect;
pub mod pairing;
mod replication;
mod store;
pub mod sync;
pub mod vault_set;
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use std::time::{Duration, Instant};
pub use store::{
    AlbumCatalog, LocalVault, PhotoReadPermit, PhotoReadTicket, PlanInput, SyncPlan, read_bounded,
};
use zeroize::Zeroizing;
pub const ABI_VERSION: u32 = 2;
pub const MAX_MEDIA: usize = 20 * 1024 * 1024;
pub const MAX_ENVELOPE: usize = MAX_MEDIA + 1024;
pub const HEADER_LEN: usize = 184;
const TIMEOUT: Duration = Duration::from_secs(300);
const KEY_MAGIC: &[u8; 8] = b"VLTK0001";
const PIN_MAGIC: &[u8; 8] = b"VLTP0001";
const OBJECT_MAGIC: &[u8; 8] = b"VLTO0001";

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configurable_timeout_and_disabled_timeout() {
        let (_, _, mut vault) = Vault::create(b"a long test passphrase", &[1; 32]).unwrap();
        vault.set_timeout(1);
        vault.session.as_mut().unwrap().touched = Instant::now() - Duration::from_secs(90);
        assert!(!vault.is_unlocked());
        let (_, _, mut vault) = Vault::create(b"a long test passphrase", &[1; 32]).unwrap();
        vault.set_timeout(0);
        vault.session.as_mut().unwrap().touched = Instant::now() - Duration::from_secs(7200);
        assert!(vault.is_unlocked());
    }
    #[test]
    fn expired_session_drops_access() {
        let (_, _, mut vault) = Vault::create(b"a long test passphrase", &[1; 32]).unwrap();
        vault.session.as_mut().unwrap().touched = Instant::now() - TIMEOUT;
        assert!(!vault.is_unlocked());
        assert!(matches!(
            vault.import("test", b"pixels"),
            Err(VaultError::Locked)
        ));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum VaultError {
    Locked,
    Authentication,
    InvalidFormat,
    TooLarge,
    WeakPassphrase,
    InvalidPin,
    DuplicatePin,
    VaultLimit,
    InvalidAlbumName,
    DuplicateAlbum,
    AlbumNotFound,
    AlbumNotEmpty,
    AlbumLimit,
    Random,
    Io,
}
pub type Result<T> = std::result::Result<T, VaultError>;
impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Locked => "Vault locked. Unlock it again.",
            Self::Authentication => "Unable to unlock or authenticate this vault data.",
            Self::InvalidFormat => "Unsupported or damaged vault data.",
            Self::TooLarge => "Photo exceeds the 20 MiB limit or filename is too long.",
            Self::WeakPassphrase => {
                "Use a passphrase of at least 12 characters (maximum 1024 bytes)."
            }
            Self::InvalidPin => "Enter exactly four digits.",
            Self::DuplicatePin => "This PIN already opens a vault on this device.",
            Self::VaultLimit => "This device has reached its vault limit.",
            Self::InvalidAlbumName => "Enter an album name of up to 120 bytes.",
            Self::DuplicateAlbum => "An album already uses that name.",
            Self::AlbumNotFound => "This album no longer exists.",
            Self::AlbumNotEmpty => "Only empty albums can be deleted.",
            Self::AlbumLimit => "This vault has reached its album limit.",
            Self::Random => "Secure randomness is unavailable.",
            Self::Io => "Unable to read or save vault data.",
        })
    }
}
impl std::error::Error for VaultError {}
impl From<std::io::Error> for VaultError {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}
pub fn random_secret() -> Result<Zeroizing<[u8; 32]>> {
    Ok(Zeroizing::new(random()?))
}
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut value = [0; N];
    getrandom::fill(&mut value).map_err(|_| VaultError::Random)?;
    Ok(value)
}
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn recovery_bytes(text: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    if text.len() != 64 {
        return Err(VaultError::Authentication);
    }
    let mut out = Zeroizing::new([0; 32]);
    for (i, pair) in text.as_chunks::<2>().0.iter().enumerate() {
        let s = std::str::from_utf8(pair).map_err(|_| VaultError::Authentication)?;
        out[i] = u8::from_str_radix(s, 16).map_err(|_| VaultError::Authentication)?;
    }
    Ok(out)
}
fn pass_key(pass: &[u8], device: &[u8; 32], salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    if pass.len() > 1024 {
        return Err(VaultError::WeakPassphrase);
    }
    let params = Params::new(65536, 3, 1, Some(32)).map_err(|_| VaultError::InvalidFormat)?;
    let argon = Argon2::new_with_secret(device, Algorithm::Argon2id, Version::V0x13, params)
        .map_err(|_| VaultError::InvalidFormat)?;
    let mut key = Zeroizing::new([0; 32]);
    argon
        .hash_password_into(pass, salt, key.as_mut())
        .map_err(|_| VaultError::Authentication)?;
    Ok(key)
}
fn strong(pass: &[u8]) -> Result<()> {
    if pass.len() > 1024 || std::str::from_utf8(pass).map_or(true, |p| p.chars().count() < 12) {
        Err(VaultError::WeakPassphrase)
    } else {
        Ok(())
    }
}
fn seal(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let nonce = random::<24>()?;
    let encrypted = XChaCha20Poly1305::new(key.into())
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: plain, aad })
        .map_err(|_| VaultError::Authentication)?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&encrypted);
    Ok(out)
}
fn open(key: &[u8; 32], blob: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if blob.len() < 40 {
        return Err(VaultError::InvalidFormat);
    }
    XChaCha20Poly1305::new(key.into())
        .decrypt(
            XNonce::from_slice(&blob[..24]),
            Payload {
                msg: &blob[24..],
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| VaultError::Authentication)
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnlockKind {
    Passphrase,
    Pin,
}

impl UnlockKind {
    fn from_header(header: &[u8]) -> Result<Self> {
        if header.len() != HEADER_LEN {
            return Err(VaultError::InvalidFormat);
        }
        match &header[..8] {
            magic if magic == KEY_MAGIC => Ok(Self::Passphrase),
            magic if magic == PIN_MAGIC => Ok(Self::Pin),
            _ => Err(VaultError::InvalidFormat),
        }
    }

    fn magic(self) -> &'static [u8; 8] {
        match self {
            Self::Passphrase => KEY_MAGIC,
            Self::Pin => PIN_MAGIC,
        }
    }

    pub fn validate(self, credential: &[u8]) -> Result<()> {
        match self {
            Self::Passphrase => strong(credential),
            Self::Pin if credential.len() == 4 && credential.iter().all(u8::is_ascii_digit) => {
                Ok(())
            }
            Self::Pin => Err(VaultError::InvalidPin),
        }
    }
}
fn slot_aad(prefix: &[u8], purpose: &[u8]) -> Vec<u8> {
    [prefix, purpose].concat()
}
/// Ciphertext can only be constructed by an unlocked encryption session.
/// ```compile_fail
/// let object = slate_core::EncryptedObject { envelope: vec![] };
/// ```
pub struct EncryptedObject {
    envelope: Vec<u8>,
}
impl EncryptedObject {
    pub fn envelope(&self) -> &[u8] {
        &self.envelope
    }
    pub fn id(&self) -> String {
        hex(&self.envelope[24..40])
    }
}
pub struct Photo {
    pub name: Zeroizing<String>,
    pub bytes: Zeroizing<Vec<u8>>,
}
struct Session {
    reads: std::sync::Arc<store::reader::ReadSession>,
    master: Zeroizing<[u8; 32]>,
    vault_id: [u8; 16],
    touched: Instant,
    timeout: Option<Duration>,
}
#[derive(Default)]
pub struct Vault {
    session: Option<Session>,
}
impl Vault {
    pub fn create(pass: &[u8], device: &[u8; 32]) -> Result<(Vec<u8>, Zeroizing<String>, Self)> {
        Self::create_with(UnlockKind::Passphrase, pass, device)
    }
    fn create_with(
        kind: UnlockKind,
        pass: &[u8],
        device: &[u8; 32],
    ) -> Result<(Vec<u8>, Zeroizing<String>, Self)> {
        kind.validate(pass)?;
        let master = random_secret()?;
        let recovery = random_secret()?;
        let mut header = kind.magic().to_vec();
        header.extend_from_slice(&random::<16>()?);
        header.extend_from_slice(&random::<16>()?);
        let key = pass_key(pass, device, &header[24..40])?;
        let password_slot = seal(&key, &master[..], &slot_aad(&header, b"password"))?;
        let recovery_slot = seal(&recovery, &master[..], &slot_aad(&header, b"recovery"))?;
        header.extend(password_slot);
        header.extend(recovery_slot);
        let vault = Self::with_master(&header, master)?;
        Ok((header, Zeroizing::new(hex(&recovery[..])), vault))
    }
    fn with_master(header: &[u8], master: Zeroizing<[u8; 32]>) -> Result<Self> {
        UnlockKind::from_header(header)?;
        let vault_id = header[8..24]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?;
        Ok(Self {
            session: Some(Session {
                reads: std::sync::Arc::new(store::reader::ReadSession::new()),
                master,
                vault_id,
                touched: Instant::now(),
                timeout: Some(TIMEOUT),
            }),
        })
    }
    pub fn unlock(&mut self, header: &[u8], pass: &[u8], device: &[u8; 32]) -> Result<()> {
        self.lock();
        if UnlockKind::from_header(header)? == UnlockKind::Pin {
            UnlockKind::Pin.validate(pass)?;
        }
        let key = pass_key(pass, device, &header[24..40])?;
        let plain = open(
            &key,
            &header[40..112],
            &slot_aad(&header[..40], b"password"),
        )?;
        let master = Zeroizing::new(
            plain
                .as_slice()
                .try_into()
                .map_err(|_| VaultError::InvalidFormat)?,
        );
        *self = Self::with_master(header, master)?;
        Ok(())
    }
    /// Recovery rotates credentials. Old header backups retain their old access.
    pub fn recover(
        header: &[u8],
        recovery: &[u8],
        pass: &[u8],
        device: &[u8; 32],
    ) -> Result<(Vec<u8>, Zeroizing<String>, Self)> {
        Self::recover_with(header, recovery, UnlockKind::Passphrase, pass, device)
    }
    fn recover_with(
        header: &[u8],
        recovery: &[u8],
        kind: UnlockKind,
        pass: &[u8],
        device: &[u8; 32],
    ) -> Result<(Vec<u8>, Zeroizing<String>, Self)> {
        kind.validate(pass)?;
        let master = Self::recovery_master(header, recovery)?;
        let new_recovery = random_secret()?;
        let mut next = kind.magic().to_vec();
        next.extend_from_slice(&header[8..24]);
        next.extend_from_slice(&random::<16>()?);
        let key = pass_key(pass, device, &next[24..40])?;
        let pw = seal(&key, &master[..], &slot_aad(&next, b"password"))?;
        let rec = seal(&new_recovery, &master[..], &slot_aad(&next, b"recovery"))?;
        next.extend(pw);
        next.extend(rec);
        let vault = Self::with_master(&next, master)?;
        Ok((next, Zeroizing::new(hex(&new_recovery[..])), vault))
    }
    fn recovery_master(header: &[u8], recovery: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
        UnlockKind::from_header(header)?;
        let recovery = recovery_bytes(recovery)?;
        let master = open(
            &recovery,
            &header[112..],
            &slot_aad(&header[..40], b"recovery"),
        )?;
        Ok(Zeroizing::new(
            master
                .as_slice()
                .try_into()
                .map_err(|_| VaultError::InvalidFormat)?,
        ))
    }

    fn open_recovery_source(header: &[u8], recovery: &[u8]) -> Result<Self> {
        Self::with_master(header, Self::recovery_master(header, recovery)?)
    }

    pub fn verify_recovery_source(header: &[u8], recovery: &[u8]) -> Result<()> {
        Self::recovery_master(header, recovery).map(|_| ())
    }
    pub fn lock(&mut self) {
        self.session = None;
    }
    pub fn set_timeout(&mut self, minutes: u32) {
        if let Some(session) = &mut self.session {
            session.timeout = (minutes != 0).then(|| Duration::from_secs(u64::from(minutes) * 60));
            session
                .reads
                .deadline(session.timeout.map(|t| session.touched + t));
        }
        self.expire();
    }
    pub fn touch(&mut self) {
        self.expire();
        if let Some(session) = &mut self.session {
            session.touched = Instant::now();
            session
                .reads
                .deadline(session.timeout.map(|t| session.touched + t));
        }
    }
    pub fn is_unlocked(&mut self) -> bool {
        self.expire();
        self.session.is_some()
    }
    fn expire(&mut self) {
        if self.session.as_ref().is_some_and(|s| {
            s.timeout
                .is_some_and(|timeout| s.touched.elapsed() >= timeout)
        }) {
            self.lock();
        }
    }
    fn session(&mut self) -> Result<&mut Session> {
        self.expire();
        let s = self.session.as_mut().ok_or(VaultError::Locked)?;
        s.touched = Instant::now();
        s.reads.deadline(s.timeout.map(|t| s.touched + t));
        Ok(s)
    }
    pub fn import(&mut self, name: &str, media: &[u8]) -> Result<EncryptedObject> {
        self.import_with_id(name, media, random::<16>()?)
    }

    fn import_with_id(
        &mut self,
        name: &str,
        media: &[u8],
        id: [u8; 16],
    ) -> Result<EncryptedObject> {
        if media.is_empty() || media.len() > MAX_MEDIA || name.len() > 255 {
            return Err(VaultError::TooLarge);
        }
        let session = self.session()?;
        let data_key = random_secret()?;
        let mut prefix = OBJECT_MAGIC.to_vec();
        prefix.extend_from_slice(&session.vault_id);
        prefix.extend_from_slice(&id);
        let wrapped = seal(
            &session.master,
            &data_key[..],
            &slot_aad(&prefix, b"data-key"),
        )?;
        prefix.extend(wrapped);
        let mut payload = Zeroizing::new(Vec::with_capacity(2 + name.len() + media.len()));
        payload.extend_from_slice(&(name.len() as u16).to_le_bytes());
        payload.extend_from_slice(name.as_bytes());
        payload.extend_from_slice(media);
        let content = seal(&data_key, &payload, &prefix)?;
        prefix.extend(content);
        Ok(EncryptedObject { envelope: prefix })
    }
    /// Identify the vault named by an envelope header. Authenticating the full
    /// envelope is still required before using or restoring its contents.
    pub fn object_matches_vault(&mut self, blob: &[u8]) -> Result<bool> {
        if blob.len() < 154 || blob.len() > MAX_ENVELOPE || &blob[..8] != OBJECT_MAGIC {
            return Err(VaultError::InvalidFormat);
        }
        Ok(blob[8..24] == self.session()?.vault_id)
    }
    pub fn decrypt(&mut self, blob: &[u8]) -> Result<Photo> {
        if !self.object_matches_vault(blob)? {
            return Err(VaultError::Authentication);
        }
        let session = self.session()?;
        let key = open(
            &session.master,
            &blob[40..112],
            &slot_aad(&blob[..40], b"data-key"),
        )?;
        let key = Zeroizing::new(
            key.as_slice()
                .try_into()
                .map_err(|_| VaultError::InvalidFormat)?,
        );
        let payload = open(&key, &blob[112..], &blob[..112])?;
        photo_payload(&payload)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.reads.revoke();
    }
}
fn photo_payload(payload: &[u8]) -> Result<Photo> {
    if payload.len() < 2 {
        return Err(VaultError::InvalidFormat);
    }
    let len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    if len > 255 || payload.len() <= len + 2 {
        return Err(VaultError::InvalidFormat);
    }
    let name = std::str::from_utf8(&payload[2..2 + len])
        .map_err(|_| VaultError::InvalidFormat)?
        .to_owned();
    Ok(Photo {
        name: Zeroizing::new(name),
        bytes: Zeroizing::new(payload[2 + len..].to_vec()),
    })
}

pub mod duplicates;

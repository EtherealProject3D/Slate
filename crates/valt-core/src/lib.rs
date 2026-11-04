//! Shared vault policy. Stage 1 deliberately cannot import or upload media.
#![forbid(unsafe_code)]

/// Objects accepted by cloud adapters. No public constructor exists until the
/// authenticated encryption engine can produce a validated envelope.
///
/// ```compile_fail
/// use valt_core::EncryptedObject;
/// let plaintext = EncryptedObject { envelope: b"photo".to_vec() };
/// ```
pub struct EncryptedObject {
    envelope: Vec<u8>,
}

impl EncryptedObject {
    /// Versioned authenticated ciphertext, never source media or a key.
    pub fn envelope(&self) -> &[u8] {
        &self.envelope
    }
}

/// Future adapters implement authenticated, TLS-only object transfer.
/// Opaque object identifiers are part of the encrypted envelope design.
/// No raw-byte upload method is provided by the core.
pub trait EncryptedCloudStore {
    type Error;
    fn put(&self, object: &EncryptedObject) -> Result<(), Self::Error>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum VaultError {
    EncryptionNotReady,
}

#[derive(Default)]
pub struct Vault;

impl Vault {
    pub fn import(&self, _media: &[u8]) -> Result<EncryptedObject, VaultError> {
        Err(VaultError::EncryptionNotReady)
    }

    pub fn status(&self) -> &'static str {
        "Vault locked. Secure import is coming soon."
    }
}

pub const ABI_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_fails_closed_for_empty_and_real_media() {
        for media in [b"".as_slice(), b"private photo".as_slice()] {
            assert!(matches!(
                Vault.import(media),
                Err(VaultError::EncryptionNotReady)
            ));
        }
    }
}

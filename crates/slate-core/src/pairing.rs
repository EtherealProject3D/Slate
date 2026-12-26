//! Device-link envelopes. The QR payload is private and is never sent to the
//! relay. The relay sees only the invitation ID, an authenticated request, and
//! an approval encrypted specifically to the requesting device.

use crate::*;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey, StaticSecret};

const INVITE_LIFETIME: u64 = 5 * 60;
const QR_PREFIX: &str = "slate-link-v1:";
const REQUEST: &[u8] = b"slate-link-request-v1";
const APPROVAL: &[u8] = b"slate-link-approval-v1";
const CHECK: &[u8] = b"slate-link-confirmation-v1";
const SOURCE_MATERIAL: usize = 40 + 72 + 32;
const REQUEST_LEN: usize = 32 + 40;
const APPROVAL_LEN: usize = 32 + SOURCE_MATERIAL + 40;

struct Invite {
    id: [u8; 16],
    expires: u64,
    secret: Zeroizing<[u8; 32]>,
}

impl Invite {
    fn validate(&self) -> Result<()> {
        let remaining = self.expires.saturating_sub(now()?);
        if remaining == 0 || remaining > INVITE_LIFETIME {
            return Err(VaultError::Authentication);
        }
        Ok(())
    }

    fn aad(&self, label: &[u8]) -> Vec<u8> {
        [label, &self.id, &self.expires.to_be_bytes()].concat()
    }

    fn code(&self, receiver: &[u8; 32]) -> String {
        let digest = Sha256::new()
            .chain_update(self.aad(CHECK))
            .chain_update(&self.secret[..])
            .chain_update(receiver)
            .finalize();
        let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
        format!("{value:06}")
    }

    fn approval_key(
        &self,
        secret: &StaticSecret,
        other: &[u8; 32],
        pin: &[u8],
    ) -> Result<Zeroizing<[u8; 32]>> {
        let shared = secret.diffie_hellman(&PublicKey::from(*other));
        if !shared.was_contributory() {
            return Err(VaultError::Authentication);
        }
        let mut factor = Zeroizing::new([0; 32]);
        let mut hash = Sha256::new();
        hash.update(self.aad(APPROVAL));
        hash.update(&self.secret[..]);
        hash.update(shared.as_bytes());
        factor.copy_from_slice(&hash.finalize());
        pass_key(pin, &factor, &self.id)
    }
}

/// An outgoing invitation. Approving a request consumes it.
pub struct PairingOffer(Invite);

impl PairingOffer {
    pub fn new() -> Result<Self> {
        Ok(Self(Invite {
            id: random()?,
            expires: now()? + INVITE_LIFETIME,
            secret: random_secret()?,
        }))
    }

    /// Local display only. The capability in this string must stay off Drive.
    pub fn qr_text(&self) -> Zeroizing<String> {
        let secret = Zeroizing::new(hex(&self.0.secret[..]));
        Zeroizing::new(format!(
            "{QR_PREFIX}{}{:016x}{}",
            self.relay_id(),
            self.0.expires,
            *secret
        ))
    }

    pub fn relay_id(&self) -> String {
        hex(&self.0.id)
    }

    pub fn confirmation_code(&self, request: &[u8]) -> Result<String> {
        Ok(self.0.code(&self.receiver(request)?))
    }

    fn receiver(&self, request: &[u8]) -> Result<[u8; 32]> {
        self.0.validate()?;
        if request.len() != REQUEST_LEN {
            return Err(VaultError::InvalidFormat);
        }
        open(&self.0.secret, request, &self.0.aad(REQUEST))?
            .as_slice()
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)
    }

    /// Verify the PIN against the source device before approving the request.
    pub fn approve(
        self,
        store: &mut LocalVault,
        request: &[u8],
        pin: &[u8],
        device: &[u8; 32],
    ) -> Result<Vec<u8>> {
        let receiver = self.receiver(request)?;
        let header = store.pairing_header()?;
        if UnlockKind::from_header(&header)? != UnlockKind::Pin {
            return Err(VaultError::InvalidPin);
        }
        let mut verified = Vault::default();
        verified.unlock(&header, pin, device)?;
        let master = &verified.session()?.master;
        let sender = StaticSecret::from(random::<32>()?);
        let public = PublicKey::from(&sender);
        let key = self.0.approval_key(&sender, &receiver, pin)?;
        let mut material = Zeroizing::new(Vec::with_capacity(SOURCE_MATERIAL));
        material.extend_from_slice(&header[..40]);
        material.extend_from_slice(&header[112..]);
        material.extend_from_slice(&master[..]);
        let ciphertext = seal(&key, &material, &self.0.aad(APPROVAL))?;
        Ok([public.as_bytes().as_slice(), &ciphertext].concat())
    }
}

/// A receiving device's in-memory pairing session. Keep its key off disk.
pub struct PairingJoin {
    invite: Invite,
    receiver: StaticSecret,
}

impl PairingJoin {
    pub fn from_qr(text: &str) -> Result<Self> {
        let raw = text
            .strip_prefix(QR_PREFIX)
            .ok_or(VaultError::InvalidFormat)?;
        if raw.len() != 112 || !raw.as_bytes().iter().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(VaultError::InvalidFormat);
        }
        let invite = Invite {
            id: parse_hex(&raw.as_bytes()[..32])?,
            expires: u64::from_be_bytes(parse_hex(&raw.as_bytes()[32..48])?),
            secret: Zeroizing::new(parse_hex(&raw.as_bytes()[48..])?),
        };
        invite.validate()?;
        Ok(Self {
            invite,
            receiver: StaticSecret::from(random::<32>()?),
        })
    }

    pub fn relay_id(&self) -> String {
        hex(&self.invite.id)
    }

    pub fn confirmation_code(&self) -> String {
        self.invite.code(PublicKey::from(&self.receiver).as_bytes())
    }

    pub fn request(&self) -> Result<Vec<u8>> {
        self.invite.validate()?;
        seal(
            &self.invite.secret,
            PublicKey::from(&self.receiver).as_bytes(),
            &self.invite.aad(REQUEST),
        )
    }

    /// Open the approved envelope and bind the shared vault to this device.
    /// The original recovery slot remains usable on the destination.
    pub fn accept(
        self,
        destination: &mut LocalVault,
        approval: &[u8],
        pin: &[u8],
        device: &[u8; 32],
    ) -> Result<()> {
        self.accept_with_pin(destination, approval, pin, pin, device)
    }

    pub fn accept_with_pin(
        self,
        destination: &mut LocalVault,
        approval: &[u8],
        source_pin: &[u8],
        local_pin: &[u8],
        device: &[u8; 32],
    ) -> Result<()> {
        self.invite.validate()?;
        UnlockKind::Pin.validate(source_pin)?;
        UnlockKind::Pin.validate(local_pin)?;
        if approval.len() != APPROVAL_LEN {
            return Err(VaultError::InvalidFormat);
        }
        let sender = approval[..32]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?;
        let key = self
            .invite
            .approval_key(&self.receiver, &sender, source_pin)?;
        let material = open(&key, &approval[32..], &self.invite.aad(APPROVAL))?;
        let prefix = &material[..40];
        if &prefix[..8] != PIN_MAGIC {
            return Err(VaultError::InvalidFormat);
        }
        let master: Zeroizing<[u8; 32]> = Zeroizing::new(
            material[112..]
                .try_into()
                .map_err(|_| VaultError::InvalidFormat)?,
        );
        let password = pass_key(local_pin, device, &prefix[24..40])?;
        let slot = seal(&password, &master[..], &slot_aad(prefix, b"password"))?;
        let header = [prefix, &slot, &material[40..112]].concat();
        let vault = Vault::with_master(&header, master)?;
        destination.install_paired_header(&header, vault)
    }
}

fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| VaultError::InvalidFormat)
}

fn parse_hex<const N: usize>(raw: &[u8]) -> Result<[u8; N]> {
    if raw.len() != N * 2 {
        return Err(VaultError::InvalidFormat);
    }
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(raw.as_chunks::<2>().0) {
        let digits = std::str::from_utf8(pair).map_err(|_| VaultError::InvalidFormat)?;
        *byte = u8::from_str_radix(digits, 16).map_err(|_| VaultError::InvalidFormat)?;
    }
    Ok(bytes)
}

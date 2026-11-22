//! PIN requests are encrypted to the Windows device. No PIN verifier or vault
//! master key is published for discovery; exporting keys requires local approval.
use crate::*;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey, StaticSecret};
const TTL: u64 = 600;
const MATERIAL: usize = 144;
fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| VaultError::InvalidFormat)
}
fn check_request(packet: &[u8]) -> Result<()> {
    if packet.len() != 100 {
        return Err(VaultError::InvalidFormat);
    }
    let time = u64::from_be_bytes(
        packet[..8]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?,
    );
    let current = now()?;
    if current.saturating_sub(time) > TTL || time > current.saturating_add(120) {
        return Err(VaultError::Authentication);
    }
    Ok(())
}
fn key(
    secret: &StaticSecret,
    public: &[u8; 32],
    host: &[u8; 32],
    prefix: &[u8],
) -> Result<Zeroizing<[u8; 32]>> {
    let shared = secret.diffie_hellman(&PublicKey::from(*public));
    if !shared.was_contributory() {
        return Err(VaultError::Authentication);
    }
    let mut value = Zeroizing::new([0u8; 32]);
    value.copy_from_slice(
        &Sha256::new()
            .chain_update(b"slate-device-connect-v1")
            .chain_update(shared.as_bytes())
            .chain_update(host)
            .chain_update(prefix)
            .finalize(),
    );
    Ok(value)
}
fn aad(label: &[u8], host: &[u8; 32], packet: &[u8]) -> Vec<u8> {
    [label, host, &packet[..56]].concat()
}
fn code(key: &[u8; 32]) -> String {
    let h = Sha256::new()
        .chain_update(b"slate-device-check-v1")
        .chain_update(key)
        .finalize();
    format!(
        "{:06}",
        u32::from_be_bytes(h[..4].try_into().unwrap()) % 1_000_000
    )
}
pub struct ApprovalHost {
    secret: StaticSecret,
}
impl ApprovalHost {
    pub fn from_device_factor(factor: &[u8; 32]) -> Self {
        let mut bytes = Zeroizing::new([0u8; 32]);
        bytes.copy_from_slice(
            &Sha256::new()
                .chain_update(b"slate-approval-device-key-v1")
                .chain_update(factor)
                .finalize(),
        );
        Self {
            secret: StaticSecret::from(*bytes),
        }
    }
    pub fn descriptor(&self) -> [u8; 32] {
        *PublicKey::from(&self.secret).as_bytes()
    }
    pub fn id(&self) -> String {
        hex(&Sha256::digest(self.descriptor())[..16])
    }
    pub fn confirmation_code(&self, request: &[u8]) -> Result<String> {
        check_request(request)?;
        let peer = request[24..56]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?;
        Ok(code(&*key(
            &self.secret,
            peer,
            &self.descriptor(),
            &request[..56],
        )?))
    }
    /// Call only after explicit approval in the unlocked Windows application.
    pub fn approve(
        &self,
        set: &vault_set::VaultSet,
        factor: &[u8; 32],
        request: &[u8],
        parent: &str,
    ) -> Result<(LocalVault, Vec<u8>)> {
        check_request(request)?;
        if parent.is_empty()
            || parent.len() > 256
            || !parent
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return Err(VaultError::InvalidFormat);
        }
        let peer = request[24..56]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?;
        let key = key(&self.secret, peer, &self.descriptor(), &request[..56])?;
        let pin = open(
            &key,
            &request[56..],
            &aad(b"request", &self.descriptor(), request),
        )?;
        UnlockKind::Pin.validate(&pin)?;
        let mut source = set.unlock_pin(&pin, factor)?;
        let header = source.pairing_header()?;
        let mut material = Zeroizing::new(Vec::new());
        material.extend_from_slice(&header[..40]);
        material.extend_from_slice(&header[112..]);
        material.extend_from_slice(&source.vault.session()?.master[..]);
        material.extend_from_slice(&(parent.len() as u16).to_be_bytes());
        material.extend_from_slice(parent.as_bytes());
        let approval = seal(
            &key,
            &material,
            &aad(b"approval", &self.descriptor(), request),
        )?;
        Ok((source, approval))
    }
}
pub struct ApprovalJoin {
    host: [u8; 32],
    secret: StaticSecret,
    pin: Zeroizing<Vec<u8>>,
    packet: Vec<u8>,
}
impl ApprovalJoin {
    pub fn new(descriptor: &[u8], pin: &[u8]) -> Result<Self> {
        UnlockKind::Pin.validate(pin)?;
        let host: [u8; 32] = descriptor
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?;
        let secret = StaticSecret::from(random::<32>()?);
        let mut packet = now()?.to_be_bytes().to_vec();
        packet.extend_from_slice(&random::<16>()?);
        packet.extend_from_slice(PublicKey::from(&secret).as_bytes());
        let key = key(&secret, &host, &host, &packet)?;
        let encrypted = seal(&key, pin, &aad(b"request", &host, &packet))?;
        packet.extend_from_slice(&encrypted);
        Ok(Self {
            host,
            secret,
            pin: Zeroizing::new(pin.to_vec()),
            packet,
        })
    }
    pub fn host_id(&self) -> String {
        hex(&Sha256::digest(self.host)[..16])
    }
    pub fn id(&self) -> String {
        hex(&self.packet[8..24])
    }
    pub fn request(&self) -> &[u8] {
        &self.packet
    }
    pub fn confirmation_code(&self) -> Result<String> {
        Ok(code(&*key(
            &self.secret,
            &self.host,
            &self.host,
            &self.packet[..56],
        )?))
    }
    pub fn accept(
        self,
        set: &vault_set::VaultSet,
        approval: &[u8],
        factor: &[u8; 32],
    ) -> Result<(LocalVault, String)> {
        check_request(&self.packet)?;
        let key = key(&self.secret, &self.host, &self.host, &self.packet[..56])?;
        let material = open(&key, approval, &aad(b"approval", &self.host, &self.packet))?;
        if material.len() < MATERIAL + 2 || material.len() > MATERIAL + 258 {
            return Err(VaultError::InvalidFormat);
        }
        let length =
            u16::from_be_bytes(material[MATERIAL..MATERIAL + 2].try_into().unwrap()) as usize;
        if length == 0 || length != material.len() - MATERIAL - 2 {
            return Err(VaultError::InvalidFormat);
        }
        let parent = std::str::from_utf8(&material[MATERIAL + 2..])
            .map_err(|_| VaultError::InvalidFormat)?;
        if !parent
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return Err(VaultError::InvalidFormat);
        }
        Ok((
            set.accept_connected(&material[..MATERIAL], &self.pin, factor)?,
            parent.into(),
        ))
    }
}
pub(crate) fn install_material(
    destination: &mut LocalVault,
    material: &[u8],
    pin: &[u8],
    factor: &[u8; 32],
) -> Result<()> {
    if material.len() != MATERIAL || &material[..8] != PIN_MAGIC {
        return Err(VaultError::InvalidFormat);
    }
    let prefix = &material[..40];
    let master: Zeroizing<[u8; 32]> = Zeroizing::new(
        material[112..144]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?,
    );
    let password = pass_key(pin, factor, &prefix[24..40])?;
    let slot = seal(&password, &master[..], &slot_aad(prefix, b"password"))?;
    let header = [prefix, &slot, &material[40..112]].concat();
    let vault = Vault::with_master(&header, master)?;
    destination.install_paired_header(&header, vault)
}

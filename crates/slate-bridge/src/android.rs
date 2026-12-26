use jni::{
    JNIEnv,
    objects::{JByteArray, JObject, JString},
    sys::{jbyteArray, jint},
};
use slate_core::{
    LocalVault, UnlockKind, Vault, VaultError,
    pairing::{PairingJoin, PairingOffer},
    vault_set::VaultSet,
};
use std::{
    fmt::Write,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};
use zeroize::Zeroizing;
static STORE: OnceLock<Mutex<Option<(PathBuf, LocalVault)>>> = OnceLock::new();
static CONNECT: OnceLock<Mutex<Vec<slate_core::device_connect::ApprovalJoin>>> = OnceLock::new();
static LINK: OnceLock<Mutex<Option<Link>>> = OnceLock::new();
enum Link {
    Offer(PairingOffer),
    Join(PairingJoin),
}

fn close_session() {
    if let Some(connect) = CONNECT.get()
        && let Ok(mut state) = connect.lock()
    {
        state.clear();
    }
    if let Some(lock) = STORE.get() {
        // A panic may poison the mutex. Recover its guard to clear keys anyway;
        // subsequent commands still fail closed on the poisoned store.
        let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
        *state = None;
    }
}

fn bytes(env: &JNIEnv, array: &JByteArray, limit: usize) -> slate_core::Result<Zeroizing<Vec<u8>>> {
    let length = env
        .get_array_length(array)
        .map_err(|_| VaultError::InvalidFormat)?;
    if length < 0 || length as usize > limit {
        return Err(VaultError::TooLarge);
    }
    env.convert_byte_array(array)
        .map(Zeroizing::new)
        .map_err(|_| VaultError::InvalidFormat)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_etherealproject3d_slate_CoreBridge_call(
    mut env: JNIEnv,
    _object: JObject,
    op: jint,
    root: JString,
    pass: JByteArray,
    device: JByteArray,
    data: JByteArray,
    name: JString,
) -> jbyteArray {
    // Never unwind across JNI. Generic errors contain no paths, passwords or media.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> slate_core::Result<Zeroizing<Vec<u8>>> {
            let root: String = env
                .get_string(&root)
                .map_err(|_| VaultError::InvalidFormat)?
                .into();
            if root.len() > 4096 {
                return Err(VaultError::InvalidFormat);
            }
            let path = PathBuf::from(root);
            let mut guard = STORE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .map_err(|_| VaultError::Locked)?;
            if guard.as_ref().is_none_or(|(p, _)| *p != path) {
                *guard = Some((path.clone(), LocalVault::new(&path)));
            }
            let local = &mut guard.as_mut().ok_or(VaultError::Locked)?.1;
            let output = match op {
                0..=2 | 9 | 10 | 26 => {
                    local.vault.lock();
                    let pass = bytes(&env, &pass, 1024)?;
                    let device = bytes(&env, &device, 32)?;
                    let device: &[u8; 32] = device
                        .as_slice()
                        .try_into()
                        .map_err(|_| VaultError::InvalidFormat)?;
                    match op {
                        0 => {
                            *local = LocalVault::new(&path);
                            local.create(&pass, device)?.as_bytes().to_vec()
                        }
                        1 => {
                            if UnlockKind::Pin.validate(&pass).is_ok() {
                                *local = VaultSet::new(&path).unlock_pin(&pass, device)?;
                            } else {
                                *local = LocalVault::new(&path);
                                local.unlock(&pass, device)?;
                            }
                            Vec::new()
                        }
                        9 => {
                            *local = LocalVault::new(&path);
                            local
                                .create_with(UnlockKind::Pin, &pass, device)?
                                .as_bytes()
                                .to_vec()
                        }
                        2 => {
                            *local = LocalVault::new(&path);
                            let recovery = bytes(&env, &data, 64)?;
                            local.recover(&recovery, &pass, device)?.as_bytes().to_vec()
                        }
                        10 => {
                            let recovery = bytes(&env, &data, 64)?;
                            let (selected, key) =
                                VaultSet::new(&path).recover_pin(&recovery, &pass, device)?;
                            *local = selected;
                            key.as_bytes().to_vec()
                        }
                        26 => {
                            let (selected, key) = VaultSet::new(&path).create_pin(&pass, device)?;
                            *local = selected;
                            key.as_bytes().to_vec()
                        }
                        _ => return Err(VaultError::InvalidFormat),
                    }
                }
                3 => {
                    let data = bytes(&env, &data, slate_core::MAX_MEDIA)?;
                    let name: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    local.import(&name, &data)?.into_bytes()
                }
                4 => local.list()?.join("\n").into_bytes(),
                5 => {
                    let id: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    local.read(&id)?.bytes.to_vec()
                }
                6 => {
                    CONNECT
                        .get_or_init(|| Mutex::new(Vec::new()))
                        .lock()
                        .map_err(|_| VaultError::Locked)?
                        .clear();
                    local.vault.lock();
                    *LINK
                        .get_or_init(|| Mutex::new(None))
                        .lock()
                        .map_err(|_| VaultError::Locked)? = None;
                    Vec::new()
                }
                7 => vec![u8::from(local.vault.is_unlocked())],
                8 => vec![match LocalVault::new(&path).unlock_kind()? {
                    Some(UnlockKind::Passphrase) => 1,
                    _ if VaultSet::new(&path).has_pin_vault()? => 2,
                    _ => 0,
                }],
                11 => {
                    let catalog = local.albums()?;
                    let mut output = String::new();
                    if let Some(index) = catalog.default_album() {
                        let _ = writeln!(output, "D\t{index}");
                    }
                    for album in catalog.names() {
                        let _ = writeln!(output, "A\t{album}");
                    }
                    for id in local.list()? {
                        if let Some(index) = catalog.album_for(&id) {
                            let _ = writeln!(output, "P\t{id}\t{index}");
                        }
                    }
                    output.into_bytes()
                }
                12..=14 | 16..=20 => {
                    let name: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    match op {
                        12 => {
                            local.add_album(&name)?;
                        }
                        13 => {
                            local.delete_empty_album(&name)?;
                        }
                        14 => {
                            let data = bytes(&env, &data, 330_000)?;
                            let ids: Vec<String> = std::str::from_utf8(&data)
                                .map_err(|_| VaultError::InvalidFormat)?
                                .lines()
                                .map(str::to_owned)
                                .collect();
                            if name.is_empty() {
                                local.move_to_album(&ids, None)?;
                            } else {
                                local.move_to_named_album(&ids, &name)?;
                            }
                        }
                        16 => return Ok(Zeroizing::new(local.read_trashed(&name)?.bytes.to_vec())),
                        17 => local.trash_photo(&name)?,
                        18 => local.restore_trashed_photo(&name)?,
                        19 => local.permanently_delete_trashed(&name)?,
                        20 => local
                            .vault
                            .set_timeout(name.parse().map_err(|_| VaultError::InvalidFormat)?),
                        _ => unreachable!(),
                    }
                    Vec::new()
                }
                15 => local.recently_deleted()?.join("\n").into_bytes(),
                21 => {
                    local.purge_expired_trash()?;
                    Vec::new()
                }
                22 => {
                    local.vault.touch();
                    Vec::new()
                }
                23 | 24 => {
                    let id: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    if op == 23 {
                        local.encrypted_object(&id)?
                    } else {
                        let blob = bytes(&env, &data, slate_core::MAX_ENVELOPE)?;
                        match local.vault.object_matches_vault(&blob) {
                            Ok(false) => {
                                let header = bytes(&env, &device, slate_core::HEADER_LEN)?;
                                let recovery = bytes(&env, &pass, 64)?;
                                if header.is_empty()
                                    || recovery.is_empty()
                                    || header.get(8..24) != blob.get(8..24)
                                {
                                    vec![2]
                                } else {
                                    match local
                                        .import_recovered_backup(&id, &blob, &header, &recovery)
                                    {
                                        Ok(restored) => vec![u8::from(restored)],
                                        Err(
                                            VaultError::Authentication | VaultError::InvalidFormat,
                                        ) => vec![3],
                                        Err(e) => return Err(e),
                                    }
                                }
                            }
                            Err(VaultError::InvalidFormat) => vec![3],
                            Err(e) => return Err(e),
                            Ok(true) => match local.restore_encrypted_object(&id, &blob) {
                                Ok(restored) => vec![u8::from(restored)],
                                Err(VaultError::Authentication | VaultError::InvalidFormat) => {
                                    vec![3]
                                }
                                Err(e) => return Err(e),
                            },
                        }
                    }
                }
                25 => {
                    let header = bytes(&env, &device, slate_core::HEADER_LEN)?;
                    let recovery = bytes(&env, &pass, 64)?;
                    vec![u8::from(
                        Vault::verify_recovery_source(&header, &recovery).is_ok(),
                    )]
                }
                27..=34 => {
                    let mut link = LINK
                        .get_or_init(|| Mutex::new(None))
                        .lock()
                        .map_err(|_| VaultError::Locked)?;
                    match op {
                        27 => {
                            local.vault.sync_id()?;
                            let offer = PairingOffer::new()?;
                            let qr = offer.qr_text().as_bytes().to_vec();
                            *link = Some(Link::Offer(offer));
                            qr
                        }
                        28 => {
                            let raw: String = env
                                .get_string(&name)
                                .map_err(|_| VaultError::InvalidFormat)?
                                .into();
                            let join = PairingJoin::from_qr(&raw)?;
                            let result = [
                                join.relay_id().as_bytes(),
                                b"\n",
                                join.confirmation_code().as_bytes(),
                                b"\n",
                                &join.request()?,
                            ]
                            .concat();
                            *link = Some(Link::Join(join));
                            result
                        }
                        29 => {
                            let request = bytes(&env, &data, 1024)?;
                            match link.as_ref() {
                                Some(Link::Offer(offer)) => {
                                    offer.confirmation_code(&request)?.into_bytes()
                                }
                                _ => return Err(VaultError::InvalidFormat),
                            }
                        }
                        30 | 31 => {
                            let raw = bytes(&env, &data, 1024)?;
                            let pin = bytes(&env, &pass, 4)?;
                            let local_pin: String = env
                                .get_string(&name)
                                .map_err(|_| VaultError::InvalidFormat)?
                                .into();
                            let local_pin = Zeroizing::new(local_pin);
                            let factor = bytes(&env, &device, 32)?;
                            let factor = factor
                                .as_slice()
                                .try_into()
                                .map_err(|_| VaultError::InvalidFormat)?;
                            match (op, link.take()) {
                                (30, Some(Link::Offer(offer))) => {
                                    offer.approve(local, &raw, &pin, factor)?
                                }
                                (31, Some(Link::Join(join))) => {
                                    match VaultSet::new(&path).connect_link(
                                        join,
                                        &raw,
                                        &pin,
                                        if local_pin.is_empty() {
                                            &pin
                                        } else {
                                            local_pin.as_bytes()
                                        },
                                        factor,
                                    ) {
                                        Ok(paired) => {
                                            *local = paired;
                                            Vec::new()
                                        }
                                        Err(VaultError::DuplicatePin) => b"PIN_CONFLICT".to_vec(),
                                        Err(error) => return Err(error),
                                    }
                                }
                                _ => return Err(VaultError::InvalidFormat),
                            }
                        }
                        32 => {
                            *link = None;
                            Vec::new()
                        }
                        33 => local.vault.sync_id()?.into_bytes(),
                        34 => {
                            local.capture_sync_changes()?;
                            local.sync_entries()?.join("\n").into_bytes()
                        }
                        _ => unreachable!(),
                    }
                }
                35..=45 | 47..=48 | 77..=78 | 80..=84 | 90..=104 => {
                    let id: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    let blob = bytes(&env, &data, slate_core::MAX_ENVELOPE)?;
                    local.replication_command(op as u32, &id, &blob)?
                }
                46 => {
                    let id: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    let blob = bytes(&env, &data, slate_core::MAX_ENVELOPE)?;
                    match local.read_encrypted_backup(&id, &blob) {
                        Ok(photo) => photo.bytes.to_vec(),
                        Err(VaultError::Authentication | VaultError::InvalidFormat) => Vec::new(),
                        Err(e) => return Err(e),
                    }
                }
                70 => {
                    let id: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    let direction = bytes(&env, &data, 1)?;
                    local.rotate_photo(&id, direction.first() == Some(&1))?;
                    Vec::new()
                }
                71 => {
                    let catalog = local.albums()?;
                    let mut output = String::new();
                    let mut ids = local.list()?;
                    ids.extend(local.recently_deleted()?);
                    for id in ids {
                        output.push_str(&format!("{id}\t{}\n", catalog.rotation(&id)));
                    }
                    output.into_bytes()
                }
                72 => {
                    let id: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    let raw = bytes(&env, &data, 100)?;
                    let text = std::str::from_utf8(&raw).map_err(|_| VaultError::InvalidFormat)?;
                    let (scope, before) = text.split_once('\n').ok_or(VaultError::InvalidFormat)?;
                    local.reorder_photo(&id, before, scope == "all")?;
                    Vec::new()
                }
                73 => {
                    let a: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    let raw = bytes(&env, &data, 32)?;
                    let b = std::str::from_utf8(&raw).map_err(|_| VaultError::InvalidFormat)?;
                    local.ignore_duplicate_pair(&a, b)?;
                    Vec::new()
                }
                74 => {
                    let scope: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    let catalog = local.albums()?;
                    let mut ids = local.list()?;
                    catalog.sort_photos(&mut ids, scope == "all");
                    ids.join("\n").into_bytes()
                }
                76 => {
                    let catalog = local.albums()?;
                    catalog
                        .ignored_pair_ids()
                        .collect::<Vec<_>>()
                        .join("\n")
                        .into_bytes()
                }
                75 => {
                    let a: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    let raw = bytes(&env, &data, 32)?;
                    let b = std::str::from_utf8(&raw).map_err(|_| VaultError::InvalidFormat)?;
                    vec![u8::from(local.albums()?.pair_ignored(&a, b))]
                }
                61 => {
                    let pin = bytes(&env, &pass, 4)?;
                    let raw: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    if raw.len() > 8 * 65 {
                        return Err(VaultError::InvalidFormat);
                    }
                    let mut state = CONNECT
                        .get_or_init(|| Mutex::new(Vec::new()))
                        .lock()
                        .map_err(|_| VaultError::Locked)?;
                    state.clear();
                    let mut output = String::new();
                    for descriptor in raw.lines() {
                        let descriptor = parse_descriptor(descriptor)?;
                        let join =
                            slate_core::device_connect::ApprovalJoin::new(&descriptor, &pin)?;
                        writeln!(
                            output,
                            "{} {} {} {}",
                            join.host_id(),
                            join.id(),
                            join.confirmation_code()?,
                            slate_core::hex(join.request())
                        )
                        .map_err(|_| VaultError::InvalidFormat)?;
                        state.push(join);
                    }
                    if state.is_empty() {
                        return Err(VaultError::InvalidFormat);
                    }
                    output.into_bytes()
                }
                62 => {
                    let selector: String = env
                        .get_string(&name)
                        .map_err(|_| VaultError::InvalidFormat)?
                        .into();
                    let factor = bytes(&env, &device, 32)?;
                    let factor = factor
                        .as_slice()
                        .try_into()
                        .map_err(|_| VaultError::InvalidFormat)?;
                    let approval = bytes(&env, &data, 1024)?;
                    let mut state = CONNECT
                        .get_or_init(|| Mutex::new(Vec::new()))
                        .lock()
                        .map_err(|_| VaultError::Locked)?;
                    let index = state
                        .iter()
                        .position(|j| format!("{} {}", j.host_id(), j.id()) == selector)
                        .ok_or(VaultError::InvalidFormat)?;
                    let join = state.remove(index);
                    match join.accept(&VaultSet::new(&path), &approval, factor) {
                        Ok((paired, parent)) => {
                            *local = paired;
                            state.clear();
                            parent.into_bytes()
                        }
                        Err(VaultError::DuplicatePin) => b"PIN_CONFLICT".to_vec(),
                        Err(error) => return Err(error),
                    }
                }
                63 => {
                    CONNECT
                        .get_or_init(|| Mutex::new(Vec::new()))
                        .lock()
                        .map_err(|_| VaultError::Locked)?
                        .clear();
                    Vec::new()
                }
                68 => {
                    let active = local.vault.is_unlocked();
                    if active {
                        local.vault.touch();
                    }
                    vec![u8::from(active)]
                }
                64 => {
                    CONNECT
                        .get_or_init(|| Mutex::new(Vec::new()))
                        .lock()
                        .map_err(|_| VaultError::Locked)?
                        .clear();
                    VaultSet::new(&path).remove_current(local)?;
                    *local = LocalVault::new(&path);
                    Vec::new()
                }
                _ => return Err(VaultError::InvalidFormat),
            };
            Ok(Zeroizing::new(output))
        },
    ));
    match result {
        Ok(Ok(output)) => match env.byte_array_from_slice(&output) {
            Ok(array) => array.into_raw(),
            Err(_) => {
                close_session();
                let _ = env.throw_new(
                    "java/lang/IllegalStateException",
                    "Unable to return vault data.",
                );
                std::ptr::null_mut()
            }
        },
        error => {
            // Expected album validation failures can be corrected in the UI.
            if !matches!(
                &error,
                Ok(Err(VaultError::InvalidAlbumName
                    | VaultError::DuplicateAlbum
                    | VaultError::AlbumLimit
                    | VaultError::AlbumNotFound
                    | VaultError::AlbumNotEmpty))
            ) {
                close_session();
            }
            let message = match error {
                Ok(Err(e)) => e.to_string(),
                _ => "Vault operation failed.".to_owned(),
            };
            let _ = env.throw_new("java/lang/IllegalStateException", message);
            std::ptr::null_mut()
        }
    }
}

fn parse_descriptor(raw: &str) -> slate_core::Result<[u8; 32]> {
    if raw.len() != 64 {
        return Err(VaultError::InvalidFormat);
    }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(raw.as_bytes().as_chunks::<2>().0) {
        *byte = u8::from_str_radix(
            std::str::from_utf8(pair).map_err(|_| VaultError::InvalidFormat)?,
            16,
        )
        .map_err(|_| VaultError::InvalidFormat)?;
    }
    Ok(bytes)
}

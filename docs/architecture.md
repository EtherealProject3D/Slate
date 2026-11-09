# Stage 2 architecture and v1 formats

Rust owns vault key generation, wrapping, authentication, photo envelopes, bounded
parsing and encrypted file persistence. Windows calls Rust directly; Android Compose
uses a narrow JNI command interface. There is one session per app process. UI/platform
layers own OS key stores, pickers, photo decoding and lifecycle notifications.

## Keys

Creation generates a random 32-byte master key, random 32-byte recovery key, 16-byte
vault ID and 16-byte Argon2 salt. The UI separately generates a random 32-byte device
factor and stores it protected by DPAPI or Android Keystore. Passphrase bytes + the
device factor as Argon2's secret input derive a 32-byte wrapping key. The master key
is independently wrapped under that key and the recovery key. No password hash,
plaintext key, photo, or metadata is persisted.

Each import creates a new random 32-byte data key and 16-byte object ID. Data keys
are wrapped under the master; photo filename and bytes are encrypted under the data
key. Every encryption uses a fresh 24-byte nonce from OS randomness and a 16-byte tag.
No custom cipher or unauthenticated encryption is used. Recovery rewraps the same
master under new credential slots; photos do not need to be rewritten.

## Header: exactly 184 bytes

| Offset | Bytes | Meaning |
| --- | --- | --- |
| 0 | 8 | `VLTK0001` for passphrases or `VLTP0001` for four-digit Windows PINs |
| 8 | 16 | Random vault ID |
| 24 | 16 | Argon2id salt |
| 40 | 72 | Password slot: nonce 24 + encrypted master 32 + tag 16 |
| 112 | 72 | Recovery slot: same layout |

Password slot AAD is bytes 0..40 followed by ASCII `password`; recovery slot AAD
uses the same prefix followed by `recovery`. Each slot authenticates its own
ciphertext independently; unlocking one does not validate the unused slot.

## Photo object

| Offset | Bytes | Meaning |
| --- | --- | --- |
| 0 | 8 | `VLTO0001` |
| 8 | 16 | Vault ID |
| 24 | 16 | Random object ID; lowercase hex forms the disk filename |
| 40 | 72 | Wrapped data key: nonce + encrypted key + tag |
| 112 | variable | Photo payload: nonce 24 + ciphertext + tag 16 |

Data-key AAD is bytes 0..40 followed by ASCII `data-key`. Photo AAD is bytes 0..112,
binding the object to its wrapped data key. Decrypted payload is filename byte length
(u16 little endian), UTF-8 filename (at most 255 bytes), then media bytes (1..20 MiB).
UI decoders accept JPEG/PNG only and enforce additional dimension limits. Entire
media (including EXIF) stays encrypted. Windows creates gallery thumbnails in
memory while unlocked. Video streaming is deferred.

Malformed/unknown versions, truncated/extended ciphertext, altered IDs, nonce or
tags, wrong vaults and wrong keys are rejected before returning a decrypted photo.
Sessions hold zeroizing master-key buffers and expire after five minutes without
successful vault access. UI errors close the session, as do lifecycle lock events.

## Files and platform protection

`vault.header` contains only the encrypted slots above. `<object-id>.vobj` contains
an encrypted photo envelope. The platform-specific device-factor file is ciphertext:
`device.dpapi` on Windows, or `device.keystore` on Android. Neither contains a plaintext
master key. OS protection is an extra device factor, not a substitute for the vault
passphrase. A recovery key bypasses a lost device factor with access to encrypted files.
Creation never overwrites an existing header. Photo files publish only after full
ciphertext writes; incomplete temporary ciphertext is ignored by enumeration.

On Windows, `albums.vcat` is an authenticated catalog of album names and object
membership, encrypted under the vault master with a separate album purpose and
vault ID in its associated data. Mutations serialize through an advisory lock and
replace the catalog atomically. Existing photos without membership appear in
Main Album. Back up the encrypted catalog with the header and photo objects to
preserve organization. Locking clears the catalog, thumbnails and viewer pixels
from the Windows app's owned buffers.

Windows can authorize a Google account in the system browser using a loopback
callback, PKCE and a random state. It confirms the account and the My Drive
folder before creating a folder or saving the destination. The authorization
uses the per-file `drive.file` scope, and the account and folder ID are
protected locally by DPAPI. Actual cloud storage remains a later stage and
must only receive authenticated ciphertext with opaque identifiers.
No server-held decryption key, plaintext preview, filename, EXIF or thumbnail is
permitted. Authenticated manifests, rollback strategy, recovery export, key rotation,
provider authorization and integration tests must precede upload enablement.
Sync and multi-device key distribution remain deferred.

References: [RustCrypto AEAD](https://docs.rs/chacha20poly1305/0.10.1/chacha20poly1305/),
[Argon2](https://docs.rs/argon2/0.5.3/argon2/),
[DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata),
[Android Keystore](https://developer.android.com/privacy-and-security/keystore).

# Security boundaries

Stage 2 is a local development milestone, not a security audit or production release.
Keep source originals and backups. Use synthetic/non-sensitive photos for testing.
No cloud media or plaintext media is uploaded. The Windows Google Drive
connection uses the limited `drive.file` scope to look up the account and locate
or create the confirmed folder. OAuth access tokens live in memory during setup.
Windows DPAPI protects the saved account and folder ID.

## Implemented protections

- RustCrypto XChaCha20-Poly1305 authenticated encryption, OS randomness, random
  per-photo data keys wrapped by a random vault master key. Nonces are 24 random bytes.
- Argon2id v0x13, 64 MiB, 3 passes, 1 lane derives the passphrase slot key using a
  random salt and a separate 32-byte device secret. Parameters are fixed by format v1;
  untrusted files cannot request unbounded KDF work. Passphrases must be 12+
  characters. New Windows vaults use a four-digit PIN and a distinct header tag.
- Device secret protected by user-scoped Windows DPAPI or Android Keystore AES-GCM.
  Keystore requires an unlocked device on API 28+; the app still requires its passphrase.
  Windows delays further PIN attempts for 30 seconds after five failures in the
  running app. Restarting resets that delay. Anyone who obtains the device
  factor and encrypted header can try the 10,000 PINs offline.
- Separate random 256-bit recovery key wraps the same master key without the
  device factor. Recovery can replace a lost device factor and rotates both slots.
- Versioned bounded binary parsing; authenticated object/vault IDs and key slots;
  no publicly constructible ciphertext object; opaque disk filenames.
- Media and original filename encrypted together. EXIF remains inside encrypted media.
  Android uses the generic filename `Photo`; no plaintext thumbnail cache is created.
- Core locks after 5 minutes without successful vault activity. Platform timers clear
  displayed media. Android also locks on stop; Windows locks on app deactivation or
  session-change notification. Android epoch guards prevent stale worker results from
  reopening the UI after locking. A running operation finishes before its queued lock.
- Secret Rust buffers clear on drop; owned Windows pixel buffers clear on lock;
  Android input arrays clear and displayed bitmaps are erased/recycled on lock.
- Bounded photo inputs, decoder dimensions and allocation budgets. Files are staged
  as ciphertext and published without overwriting existing objects. Recovery header
  replacement is atomic on the supported local filesystems, but not a backup system.

## Important remaining limits

Java/Compose strings, OS edit controls, decoders, graphics drivers and allocator copies
cannot all be reliably zeroized. Screen capture flags are best effort and do not
protect against cameras, administrators, malware, kernel access or memory inspection.
This is protection for data at rest, not a defense against a compromised unlocked OS.

The local object list is unauthenticated. Removal, replay of old objects, rollback of
an old header, and filesystem metadata leakage (counts, sizes, timing) are not prevented.
Old header backups retain their old password/recovery access; resetting credentials
does not revoke copies already held by an attacker. Vault/master-key rotation and an
authenticated manifest are required before cloud transfer. Object IDs prevent path
traversal/substitution at the API boundary; a malicious local filesystem is outside
this development milestone's trusted-directory assumption.

Recovery keys are shown only after create/reset. Store them separately from the vault.
Copying a recovery key through the OS clipboard may leave it in clipboard history;
Slate does not automatically copy it or modify global clipboard history. The recovery
key needs `vault.header` plus `.vobj` files. Backup/recovery export UI is deferred.
Android uninstall removes app-private media; recovery cannot reconstruct deleted files.

No telemetry/crash upload is configured. Never add media, credentials, recovery keys,
keystores, dumps or personal fixture files to GitHub. Signing, cloud authorization,
manifest rollback protection, streaming/video encryption, biometric flows and a
professional security review remain prerequisites for a production release.

Report issues privately to the repository owner. Do not post secrets or real private
media in GitHub issues. A dedicated private disclosure channel is not configured.

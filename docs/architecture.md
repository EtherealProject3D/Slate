# Storage and platform architecture

Status: Stage 1 design, not implemented cryptography or a security audit.

Windows uses native Win32 UI from Rust initially; Android uses native Compose UI
with a narrow JNI bridge. Rust owns vault state, cryptography, manifests, and
encrypted storage semantics. Native UI layers must never implement crypto.

## Data path

1. User selects media through OS pickers; stream into the shared core.
2. Core generates an independent random data key per object and encrypts media
   locally with a maintained authenticated-encryption library. Proposed primitive:
   XChaCha20-Poly1305; review library, nonce handling and format before implementation.
3. Encrypt thumbnails, filenames, MIME types, EXIF, album membership and manifests.
   Never use original filenames or content hashes as public object keys.
4. Wrap data keys with a random vault master key. Protect that key locally using
   Windows DPAPI / Android Keystore, gated by appropriate device authentication.
   A short PIN is only a local UI gate, never the sole cloud encryption key.
5. Upload only versioned authenticated envelopes and wrapped keys over TLS using
   short-lived scoped authorization. Backend account authentication does not unlock
   the vault. Server-side encryption is defense in depth, never a substitute.
6. Download ciphertext, authenticate it, then decrypt on device into bounded memory
   for display. No plaintext disk cache, thumbnails, logs or crash attachments.

Cloud provider remains undecided. A future broker authorizes user-scoped opaque
objects and issues short-lived transfer URLs. It never receives master/data keys,
plaintext media, thumbnails or metadata. Avoid transfer URLs in logs. Keep storage
private and enforce authorization on every request. Provider can still observe
sizes, timing and account/network information; padding is a later design decision.

## Format and trust boundaries

Future envelope contains format version, algorithm, random object ID, nonce,
ciphertext/tag and wrapped data key. Bind object ID, vault ID, content kind and
version as authenticated associated data. Reject unsupported versions, malformed
sizes, corrupted data and wrong keys before exposing plaintext. Design bounded
chunked video encryption with authenticated ordering and final-length checks;
do not invent ad hoc streaming crypto. Replay/rollback protection requires a
separate authenticated manifest/version strategy before production.

`EncryptedObject` has private fields and no constructor in Stage 1. `Vault::import`
always returns `EncryptionNotReady`. The cloud trait accepts only that object type;
there is no concrete cloud implementation or arbitrary-byte upload API. This is
an API guardrail, not proof that arbitrary future adapters are secure.

## Lifecycle and recovery

Lock on background, timeout and workstation lock. Release keys and decoded media,
zeroize owned secret buffers where feasible, cancel work and redact diagnostics.
Disable Android backups and screen capture; review Windows capture protection,
clipboard, paging, GPU buffers and OS crash dumps before handling real media.
Original picker files remain outside Valt; deleting originals needs explicit consent.

Recovery is unresolved: implement a reviewed passphrase/recovery-key wrapping design
(Argon2id with versioned, bounded parameters if passphrases are used), key rotation
and recovery tests before enabling uploads. Lost keys otherwise mean lost media.
Never introduce a server-held decryption key as a recovery shortcut.

Cloud-backed means explicit upload/download in a later implementation stage.
Automatic device sync, conflict resolution, multi-device key distribution, background
transfers and sharing are out of Stage 1 scope.

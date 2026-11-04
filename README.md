# Valt

Private Windows and Android photo vault. Product name **Valt**, private repository
**EtherealProject3D/Vault**. Development milestone: Stage 2 local encrypted photos.

## Implemented

- Shared Rust core: authenticated photo/filename encryption, independent per-photo
  data keys, passphrase unlocking, recovery-key reset, explicit lock and 5-minute expiry.
- Windows native Win32 UI with user-scoped DPAPI device-factor protection, JPEG/PNG
  import, in-memory viewing, lock on app deactivation and workstation-session changes.
- Android Compose UI with Keystore device-factor protection, JNI integration,
  private storage, picker/import/view, background locking and screen-capture protection.
- ARM64 + x86_64 Android native packaging; Windows/Linux Rust checks; Android
  build/lint and emulator JNI/Keystore integration test in GitHub Actions.

**Development software, not audited or ready for irreplaceable media.** Cloud
uploads and sync are disabled. No cloud adapter or network permission exists.
Video, albums, export, encrypted thumbnails, biometric unlock, recovery-kit export
and multi-device use are not implemented. Keep original photos and independent backups.

## Try the milestone

Run `cargo run -p valt-windows` with Rust 1.99 and MSVC build tools on Windows.
Android build/install instructions are in [apps/android/README.md](apps/android/README.md).

1. Enter a passphrase with at least 12 characters and create the vault.
2. Record the 64-character random recovery key separately. It disappears on lock.
3. Import a JPEG/PNG photo (up to 20 MiB, 8192 pixels per side, 32 million pixels).
4. Lock, unlock with the passphrase, and view the photo without plaintext disk files.

Windows data lives in `%LOCALAPPDATA%/EtherealProject3D/Valt`, outside the source
checkout and OneDrive by default. Android uses `noBackupFilesDir/vault`. Android
locks when the system picker backgrounds it; unlock again to finish the selected import.
Original files stay where they were. No automatic original deletion occurs.

For recovery, enter the recovery key and a **new** passphrase, then choose Recover.
Record the newly issued recovery key; the old key no longer opens the current
header. Recovery needs the encrypted vault files; the key alone cannot restore
deleted files or an uninstalled Android app. See [security](SECURITY.md).

## Checks

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo clippy -p valt-bridge --target aarch64-linux-android --locked -- -D warnings
```

See [format and architecture](docs/architecture.md), [security boundaries](SECURITY.md),
and [roadmap](docs/roadmap.md). GitHub Actions publishes a development Android APK;
release signing and distribution are not configured.

Debug-only `--smoke-test` uses a fresh temporary vault and permits screenshots of
synthetic test data. Release builds always use the normal data location and screen
capture protection; this test flag has no effect there.

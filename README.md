# Valt

Private Windows and Android photo/video vault. Repository: **EtherealProject3D/Vault**
(the repository was created as Vault; the product name remains Valt).

## Stage 1

- Shared Rust workspace: `valt-core` policy and ciphertext-only cloud contract.
- `valt-bridge`: C ABI and Android JNI version handshake scaffold.
- Windows: Rust native Win32 informational shell, not a vault browser yet.
- Android: Kotlin/Jetpack Compose Material shell; Rust bridge declaration is not
  loaded or packaged yet. Platform UI code is intentionally native, with vault
  behavior owned by Rust.
- Cloud-backed encrypted storage architecture; no provider deployed or configured.
- CI: Rust formatting/lint/tests/build on Windows and Linux, Android shell build
  and lint, Android Rust cross-check.

**This is a development scaffold, not a usable secure vault.** Imports fail closed;
there is no encryption engine, unlock flow, media persistence, or network adapter.
No media can be uploaded by this version. Sync is explicitly deferred.

## Development

Install the Rust toolchain in `rust-toolchain.toml` and Windows MSVC build tools.

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p valt-windows
```

Android requires JDK 17, Android SDK 36, and Gradle 8.13. Open `apps/android` in
Android Studio, or run `gradle :app:assembleDebug :app:lintDebug` there. No Gradle
wrapper is checked in yet. CI provisions the pinned Gradle version.

Read [architecture](docs/architecture.md), [security](SECURITY.md), and
[development roadmap](docs/roadmap.md) before adding storage or media handling.

Toolchain compatibility references: [Android build tooling](https://developer.android.com/build/releases/about-agp),
[Kotlin Gradle support](https://kotlinlang.org/docs/gradle-configure-project.html).

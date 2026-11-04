# Android development

Requires JDK 17, Gradle 8.13, Android SDK 36, NDK 28.2.13676358 and Rust 1.99.
Install Rust targets `aarch64-linux-android` and `x86_64-linux-android`, then:

```text
cargo install cargo-ndk --version 4.1.2 --locked
cargo ndk -t arm64-v8a -t x86_64 -o target/android-jni build -p valt-bridge --release --locked
```

Run those commands from the repository root, with ANDROID_NDK_HOME pointing to
the installed NDK. Set `RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384` for
16 KiB page compatibility. In `apps/android`, run:

```text
gradle :app:assembleDebug :app:lintDebug
gradle :app:connectedDebugAndroidTest
```

The second command needs an unlocked emulator/device. CI builds ARM64 and x86_64
native libraries, packages the app, then tests JNI/Keystore on an x86_64 emulator.
The libraries are required: the app never silently falls back to plaintext storage.

Use a 12+ character passphrase. Save the displayed recovery key separately.
Selecting a photo backgrounds and locks Valt; unlock again to finish importing it.
Only JPEG/PNG up to 20 MiB and 32 million pixels are accepted. Originals are kept.
No network/media permission or cloud adapter exists.

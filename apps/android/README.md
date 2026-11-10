# Android development

Requires JDK 17, Gradle 8.13, Android SDK 36, NDK 28.2.13676358 and Rust 1.99.
Install Rust targets `aarch64-linux-android` and `x86_64-linux-android`, then:

```text
cargo install cargo-ndk --version 4.1.2 --locked
cargo ndk -t arm64-v8a -t x86_64 -o target/slate-android-jni build -p slate-bridge --release --locked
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

New vaults use a four-digit PIN. Existing vaults still use their passphrase.
Save the displayed recovery key separately. Recovery on this device can set a new PIN.
Use **Import photos** to select up to 50 images in Android’s photo picker. If Slate
locks while the picker is open, enter your PIN and tap the keypad’s check button
to unlock and finish the import.
Only JPEG/PNG up to 20 MiB and 32 million pixels are accepted. Originals are kept.
No network/media permission or cloud adapter exists.

The CI `slate-android-preview` artifact builds **Slate Tablet** with its own
application ID and vault. For tablet builds that can update each other, sign the
CI APK locally using `sign-tablet.ps1` and the Android SDK's `apksigner.jar`.
The script keeps the reusable signing key in Local AppData on the signing PC.
Future installs must use the same key and an increased Android version code.

## Upgrade an existing installation

Slate uses the Kotlin and JNI namespace `com.etherealproject3d.slate` and retains
the installed application ID `com.etherealproject3d.valt`. A same-signed update
reuses `noBackupFilesDir/vault` and its existing Android Keystore device factor.
The v1 Keystore alias and authenticated data remain part of that storage format.

Install over Valt with `adb install -r path/to/app-debug.apk`. If Android rejects
the signing certificate, rebuild with the original signing key. Debug APKs
built on different machines or CI runners can use different debug keys. Keep the
old installation if you cannot sign the update with its key. Uninstalling or
clearing app storage deletes the encrypted files, and a recovery key alone
cannot restore them.

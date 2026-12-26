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

### Google Drive on Slate Tablet

Enable the Google Drive API in the Google Cloud project used by Slate. Under
Google Auth Platform, create an **Android** OAuth client for the package
`com.etherealproject3d.valt.tablet`. For the signed Slate Tablet test APK, use
SHA-1 `C4:81:C5:B6:7A:5D:B8:15:58:C0:FF:4B:35:A8:82:C6:2F:64:B4:94`.
If the OAuth consent screen is in Testing, add the Google account as a test user.
Use the fingerprint of the installed build if signing it with a different key.

### Link devices and sync a vault

Install the current shared-vault Windows and Android builds on your devices.
Connect both apps to the same Google account and Google Cloud project.
On the device with the library you want to share, unlock that vault, open
**Google Drive → Link a device**, and display the QR code. In Windows, the
link controls are in **Settings**.

On the receiving Android device, choose **Connect to an existing vault** at
setup, or **Google Drive → Connect existing vault** if it already has a vault.
Scan the QR and connect the same Google account. Compare the six-digit code
on both devices. Approve on the source device with the vault PIN, then enter
that same PIN on the receiving device. Invitations expire after five minutes.
To connect a Windows receiver, use **Scan QR image** or paste the invitation
copied from Android into the Windows link screen.

An invitation connects one specific vault. Enter its source PIN, then optionally
choose a different unused PIN on the receiving device. Existing unrelated vaults
are never combined because their PINs match. A PIN collision asks you to choose
another device PIN. Create additional vaults from Settings → Create another vault.

Transfers are manual. On the device where you made changes, open **Google Drive**
and choose **Upload changes**. On the other device, choose **Download changes**.

In **Google Drive → Manage backups**, browse photo previews from the unlocked
vault and tap previews to select cloud copies. **Delete from Drive** asks for
confirmation before moving selected copies to Google Drive Trash. Device photos
stay in Slate, and **Upload backup** can upload them again. Previews are decrypted
in memory without importing photos. Other vaults' backups cannot be previewed or
selected. Windows offers the same manager with pages of previews.
Google may request consent again when connecting to Drive.
Photos, albums, moves, and Trash changes transfer through encrypted records.
Permanent deletion wins over a stale restore from an offline device. Photos
already uploaded to Drive remain encrypted backup objects after local deletion.
Wait for the transfer to finish before closing Slate. The separate **Restore
from Drive** tools remain available for recovering individual backup objects.

In Slate, open **Google Drive**, connect the account, and choose an accessible
**Slate Vault** folder or create one. Unlock again if Android’s consent screen
backgrounds Slate. Drive receives only encrypted photo objects. **Restore all**
restores missing backups and reports which ones Slate could open.

To copy Windows backups into Slate Tablet, on the PC copy only `vault.header`
from `%LOCALAPPDATA%\EtherealProject3D\Valt` to a location the tablet can open.
In Slate Tablet, open **Google Drive → Choose Windows vault header** and select
that copy. Unlock and reconnect Drive if prompted, choose the folder that contains
the Windows backups, then tap **Restore all** or restore a single backup. Enter
the 64-character Windows recovery key that matches the header. Slate verifies
each backup and encrypts the restored photo under the tablet vault’s own key.
Keep the recovery key separate from the header and enter it only inside Slate.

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


## Vault folders and manual transfers (0.3.0)

Each vault has a stable, opaque 64-character subfolder under the connected Slate
Vault parent. Subfolder names contain no PINs or friendly vault labels. Linked
Windows and Android devices derive the same name from the shared vault identity.
The unlocked Drive page shows a short vault identity so you can match devices.

To add a second vault, unlock it on Windows, open Google Drive, and select Add
another device. On the tablet select Connect existing vault, scan that vault's
invitation, compare the code, and enter the source PIN. The optional device PIN
must be unused by another vault. Pairing no longer combines unrelated vaults
because their PINs happen to match. Repeat the invitation for each vault.

Choose Upload changes on the source and Download changes on the other device.
Transfers remain manual. After moving photos from A to B, upload both vaults,
then download each on the tablet. A reflects removals and B receives the photos.
The first transfer copies authenticated legacy root backups and matching change
records into the vault subfolder, verifies writes, and retains the originals.
Only the active vault's subfolder is used for new backups and Manage backups.

Manage backups supports grid/list views, thumbnail sizing, and Hide thumbnails.
Hidden previews use neutral placeholders and are not downloaded for display.
Windows fits the number of visible items to the window, with wheel/page browsing.


## Vault management and connection status (0.4.0)

Google Drive separates Vault management from Backups. Create new vault offers a
new empty vault or a vault from backup. Delete current vault removes only the
unlocked vault from this device after confirmation, preserving other vaults,
shared connection settings, and all Drive copies.

To connect a Windows vault on a tablet, keep Slate open and unlocked in Google
Drive on Windows. On the tablet choose Create new vault → Create vault from
backup and enter that vault's Windows PIN. Compare the displayed six-digit code
and approve on Windows. Windows selects the vault matching the encrypted PIN
request, connects the tablet, prepares its backup, and signals the tablet to
perform its first download. Later upload/download transfers stay manual. Keep
both apps open during setup. PINs and PIN verifiers are never published for
discovery; requests are encrypted to the Windows device and approval keys are
bound to that request's receiver key.

Connection status distinguishes Connected, Not connected, and Needs sign-in.
Saved authorization is reused where supported; expiration or revoked consent
still requires sign-in. Vault selection and backup-folder readiness are separate
from Google account connection status.

Main albums, photos, Trash, and Manage backups have grid/list and Hide thumbnails
controls. Thumbnail size is adjustable. Windows uses mouse-wheel row scrolling
instead of next/previous-page controls and reuses in-memory thumbnails while
scrolling. Hidden thumbnails use neutral placeholders and are not decoded for
display. Settings persist locally, separately for the gallery and backup manager.


## Transfer recovery (0.4.1)

Library transfers show folder discovery, compatibility checks, cloud records,
photo counts, and finalization. These stages refresh the active session while
foreground work continues. Cancel transfer stops network work, finishes safe
interruption recovery, and keeps authorization available for a manual retry
without locking. Already downloaded photos are retained. First-download setup
is cleared only after the download actually starts; a temporary viewer/import
conflict leaves the handoff queued for retry.


## Manual sync and Trash cleanup (0.6.0)

Update Windows and Android together. **Cloud & Vaults → Sync now** previews both
directions before **Start sync**. More options provides Upload only, Download
only, and Full verification. Retry failed items resumes from current inventory;
successful photo transfers are not repeated. There is no automatic background sync.

**Trash → Delete forever → Also remove the Google Drive backup** optionally
moves exactly those cloud copies to Google Drive Trash. Offline or failed removal
requests remain encrypted on this device and can be retried in Cloud & Vaults.
Downloading unknown cloud library changes may be required before removal.

Preparation caches the authenticated journal index and verified photo checksums
in encrypted local files. New/changed photos are verified in small batches; the
unchanged library is not reread on every transfer. Full verification deliberately
checks every file and takes longer. Install the signed preview over the existing
Slate app; do not uninstall it to update.


## Unified cloud browser and default album (0.7.0)

Install the signed update over the current app, and update Windows to 0.7.0 too.
Use Sync now for normal library transfer. Browse cloud backups replaces the
separate individual-recovery section. Filter All backups, Not on this device, or
Deleted in Slate; restore or remove selected copies, or remove all shown after
confirmation. Select all is limited to the current filter. View options contains
grid/list, hidden thumbnails, and thumbnail size. Device photos are kept when
removing cloud copies. Permanently deleted backups recover as new photo copies.

Open Main Album and choose Remove Main Album when another album exists. Choose
a replacement, then confirm Use this album. Photos (including Trash membership)
are preserved, new imports use the replacement, and manual sync shares the new
default with other updated devices. The viewer now uses large labeled rotation
buttons with at least 48 dp touch targets.

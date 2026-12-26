# Slate

Slate is a photo vault for Windows and Android. Keep photos on your device and manually sync encrypted backups between devices using Google Drive.

## Installing Slate 0.8.2

Download the [Windows executable](https://github.com/EtherealProject3D/Slate/releases/download/v0.8.2/Slate-Windows-0.8.2.exe) or [Android APK](https://github.com/EtherealProject3D/Slate/releases/download/v0.8.2/Slate-Android-0.8.2.apk) from the [official release](https://github.com/EtherealProject3D/Slate/releases/tag/v0.8.2). Windows runs as a portable executable. On Android install the APK over your current app to keep your vaults and data.

On Windows, install this release manually if you have 0.8.0 or 0.8.1. On Android, install manually if you have 0.8.0. The new updater works without a GitHub account. Slate removes the old saved update credentials on this device. If you created a GitHub token for Slate, [revoke it on GitHub](https://github.com/settings/personal-access-tokens).

### Moving photos between devices

1. Unlock one vault on the source device. Open **Cloud & Vaults → Sync now**, review the counts and choose **Start sync**. Use **More options → Upload only** to send changes in one direction.
2. Unlock the matching vault on the other device. On a newly linked or empty tablet use **Download vault**. On a device that already has photos, use **Sync now** to review both directions, or **More options → Download only**. **Check status** compares the two libraries without transferring photos.
3. Let Slate stay open and unlocked. If interrupted, reopen that vault and choose Resume. A fresh comparison skips completed photos. An interrupted file can restart from its beginning. Repeat separately for the second vault.

Sync is manual. Bulk photo recovery and cloud deletion remain separate under **Browse cloud backups**. The first upload can add an encrypted catalog of existing library records to speed up first downloads. Earlier backups still work. Each incoming record is authenticated for the unlocked vault. If the catalog is missing or invalid, Slate reads individual records. Android keeps encrypted previews on disk and a bounded set of decoded images in memory.

### Checking for updates

Open **Settings → Slate updates** on Windows or the version card in **Settings** on Android. Select **Check for updates** or turn on **Check on startup**. Update requests go to GitHub without a token. You choose when to install. Both apps verify the signed release metadata and the installer size and SHA-256. Windows keeps the previous executable alongside Slate. Android uses the system installer and may ask you to allow installation from Slate.

### Preparing a release

Run `tools/build-windows-release.ps1` on Windows to avoid embedding local build paths. Creating a branch named `release/X.Y.Z` stages the matching Android candidate in a draft. Sign the APK locally with the existing Android identity. Remove the draft candidate and place both signed-off, versioned packages together in a clean local release folder. Run `tools/sign-update.ps1` with Version, AndroidCode, Notes and Folder. Publish the two packages, JSON and signature together under the matching v-prefixed tag. Keep private signing keys outside this checkout.

Source visibility does not change the [proprietary license](LICENSE).

## Implemented

- Shared Rust core: authenticated photo/filename encryption, independent per-photo
  data keys, PIN and passphrase unlocking, recovery-key reset, explicit lock and 5-minute expiry.
- Windows native Win32 UI with user-scoped DPAPI device-factor protection, JPEG/PNG
  import, in-memory viewing, lock on app deactivation and workstation-session changes.
- Android Compose UI with Keystore device-factor protection, JNI integration,
  private storage, picker/import/view, background locking and screen-capture protection.
- ARM64 + x86_64 Android native packaging; Windows/Linux Rust checks; Android
  build/lint and emulator JNI/Keystore integration test in GitHub Actions.

**Development software, not audited or ready for irreplaceable media.** Cloud
uploads and shared-vault sync are available in the shared-vault development build.
Windows and Android can authorize Google Drive. Device pairing and setup are
described in [the Android guide](apps/android/README.md#link-devices-and-sync-a-vault).
Keep original photos and independent backups.

## Try the milestone

Run `cargo run -p slate-windows` with Rust 1.99 and MSVC build tools on Windows.
Android build/install instructions are in [apps/android/README.md](apps/android/README.md).

1. On Windows, choose and confirm a four-digit Slate PIN. An existing Windows
   passphrase vault opens with its original passphrase. On Android, create your
   vault with a passphrase of at least 12 characters.
2. Record the 64-character random recovery key separately. It disappears on lock.
3. On Windows, choose **Connect Google Drive** or **Continue locally**.
4. On Windows, open **All Photos**, **Main Album**, or create an album with
   **New album**. Use **+ Add photos** to select up to 128 JPEG/PNG images
   in a batch (20 MiB, 16,384 pixels per side, and 50 MP per image, including 8192 × 6144).
5. Click a thumbnail to open the viewer. Press **Left/Right** to browse,
   scroll or press **+/−** to zoom, and drag a zoomed photo to pan.
   **F11** toggles fullscreen. **Esc** exits fullscreen or returns to the gallery.

To move photos together, open an album, choose **Select photos**, click the
thumbnails you want, then choose **Move to album** and pick the destination.
**All Photos** includes every photo. **Main Album** holds photos without a custom album.

## Connect Google Drive on Windows

1. In Google Cloud, create or select a project and enable the Google Drive API.
2. Configure Google Auth Platform and add your Google account as a test user if
   the app is external and in Testing. Create an OAuth client of type **Desktop
   app** and download its JSON. Keep the JSON outside the checkout.
3. In Slate, choose **Connect Google Drive**, then select the downloaded JSON.
   Alternatively, save it as `google-oauth.json` in Slate's local data folder.
4. Choose your Google account in the browser. Return to Slate to review the email
   address and folder, then choose **Confirm destination**. Slate reuses an
   existing app-created folder in My Drive when it finds exactly one. Otherwise
   it creates **Slate Vault** after you confirm. Slate locks while you use the
   browser, so enter your PIN again when you return to the library.

Slate saves the account and folder ID locally. This connection sets a destination.
Photo backup, sync, and restore require a later storage milestone.
See [Google's desktop OAuth setup](https://developers.google.com/identity/protocols/oauth2/native-app).

Android locks when the system picker backgrounds it. Unlock again to finish the
selected import.
Original files stay where they were. No automatic original deletion occurs.

## Upgrading from Stage 2 Valt

- **Windows.** Close Valt and run `Slate.exe` under the same Windows
  account on the same machine. Slate opens the same vault at
  `%LOCALAPPDATA%\EtherealProject3D\Valt`, outside the checkout and OneDrive by
  default, and uses the existing DPAPI device factor.
- **Android.** Install Slate as an update signed with the same key as the
  installed Valt APK. Slate retains the installed app ID, private vault directory
  and Keystore identity. See the [Android upgrade instructions](apps/android/README.md#upgrade-an-existing-installation)
  if Android rejects the update.

Both apps use the existing encrypted files in place. Your current passphrase
and recovery key remain valid across the rename.

## Recovery

On Windows, choose **Forgot PIN?** or **Forgot passphrase?**, then enter the
recovery key and choose a new PIN or passphrase. On Android, enter the recovery
key and a new passphrase, then choose Recover.
Record the newly issued recovery key; the old key no longer opens the current
header. Recovery needs the encrypted vault files; the key alone cannot restore
deleted files or an uninstalled Android app. See [security](SECURITY.md).

## Checks

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo clippy -p slate-bridge --target aarch64-linux-android --locked -- -D warnings
```

See [format and architecture](docs/architecture.md), [security boundaries](SECURITY.md),
and [roadmap](docs/roadmap.md). GitHub Actions publishes a development Android APK;
release signing and distribution are not configured.

Debug-only `--smoke-test` uses a fresh temporary vault and permits screenshots of
synthetic test data. Release builds always use the normal data location and screen
capture protection; this test flag has no effect there.


### Slate 0.5 — library tools

Update **both devices to 0.5** before transferring the new library metadata.
Existing photos, PINs, app identity, and signing keys stay compatible. The Android
launcher label is now Slate; its package name remains unchanged for in-place updates.

- The viewer rotates left/right in 90° steps. Rotation is encrypted metadata;
  original files and original-file exports stay unchanged.
- Windows: drag photos within All Photos or an album. Android: choose Reorder
  photos, then long-press and drag. All Photos and album orders are separate.
- Find duplicates scans locally, labels exact files versus similar-photo
  candidates, and offers side-by-side review. Trash actions are recoverable;
  Not duplicates remembers the pair. Unreadable photos are counted and skipped.
  Each scan shows at most 10,000 candidate pairs; review and rescan large sets.
- Rotation, order, and ignored pairs are included in manual Upload local changes
  and Download cloud changes. Separate rotation/order edits merge independently.
- Cloud & Vaults contains connection, vault management, and backups. Check backup
  status compares encrypted change-record inventories and reports pending local
  and cloud changes, plus photos needing backup. It does not transfer photo data.
  Recover missing photos retrieves individual originals; it does not sync the library.

The selected F5 Blue Slate icon is used on both platforms. Original generated
artwork and the adaptive foreground are in `assets/`; prompts: a faithful single
icon rendition of F5 Stone & Silver with desaturated blue slate facets, followed
by background removal for an adaptive foreground. Both used the built-in image tool.

Deferred: MEGA support and additional slow-connection transfer improvements.


### Slate 0.5.1 — manual backup cleanup

In Cloud & Vaults → Manage backups, choose **Clean up backups** to review cloud
copies of photos recorded in Slate Trash or permanently deleted. The filtered
view includes previews, counts, individual selection, and Select all. Confirm
Remove selected backups to move cloud files to Google Drive Trash; local photos
and library change records are retained. No automatic cloud deletion is enabled.
The duplicate-review screen offers Review cloud backups after moving a copy to Trash.

Cleanup never infers deletion from a missing local file. It rechecks eligibility
at confirmation and blocks if a download is incomplete or unknown cloud changes
need downloading first. Active/restored local photos are protected. Photos in
Slate Trash are excluded from new uploads so cleanup is not immediately undone;
restoring one makes it eligible for backup again. Update both devices before use.


### Slate 0.6.0 — manual sync and selected cloud removal

Update both Windows and Android. In **Cloud & Vaults**, choose **Sync now** to
review photo uploads/downloads and library-change counts, then **Start sync**.
**More options** offers Upload only, Download only, and Full verification.
Recover missing photos and Manage backups remain separate. Transfers are manual;
there is no automatic background sync. Failed photo transfers can be retried
without repeating successful items. A changed cloud inventory requires a new preview.

When permanently deleting selected photos from **Trash**, optionally check
**Also remove the Google Drive backup**. Only those selected photo copies are
moved to Google Drive Trash. The selected photos’ permanent-deletion records are
published first so linked devices can receive the deletion instead of re-uploading
stale copies. Unrelated local edits are not published by this action. An encrypted local removal queue survives restart
and offline failures; retry pending removals in Cloud & Vaults. Unselected photos,
library records, and locally restored active photos are protected. Unknown cloud
library changes must be downloaded before cloud cleanup can proceed safely.

Transfer preparation reuses an encrypted authenticated journal index and verified
ciphertext checksums while local file size and modification time match. It lists
cloud metadata and reads only unseen library records, then transfers needed files.
The first run (or a changed local file) still authenticates photo ciphertext;
progress is shown in small batches. **Full verification** bypasses cached hashes
and authenticates all local photos and each cloud photo. Normal incremental
checks do not promise detection of silent local corruption that preserves both
file size and modification time. Immutable cloud record IDs and encrypted photo
formats remain compatible with earlier builds.


### Slate 0.7.0 — one cloud browser and replaceable Main Album

**Update both Windows and Android before syncing this version's album settings.**
Cloud & Vaults now has **Sync now** for normal transfers and **Browse cloud
backups** for inspection, recovery, and removal. The browser combines the former
individual-recovery and cleanup entry points, with **All backups**, **Not on this
device**, and **Deleted in Slate** filters. Each backup shows its device/deletion
status. Select individual items or Select all shown, then restore missing photos
or remove cloud copies after a count-bearing confirmation. Android also offers
per-photo actions and Remove all shown. Cloud removal moves copies to Google
Drive Trash and keeps device photos intact; active device photos can be uploaded
again by a later manual sync. Unknown library changes must be synced before
recovery or deletion-based cleanup. Recovering a permanently deleted photo makes
a new encrypted copy so terminal deletion records cannot erase the recovery.

Rotation controls are larger labeled buttons, with separate header space to keep
them usable on narrow screens. Android uses at least 48 dp touch targets.

To remove Main Album, create another album first. On Windows right-click Main
Album and choose Remove Main Album; on Android open Main Album and choose Remove
Main Album. Select a replacement and confirm. Existing Main Album photos,
including photos in Trash, move to the replacement; new imports default there.
The replacement default travels with manual library sync and stays private to
that vault. No photos are deleted. If the replacement is later deleted while
empty, Main Album becomes available again as a safe fallback.


### Windows 0.7.1 — responsive image loading

Windows gallery, album covers, Trash, full-size viewer, cloud previews, import
validation, and duplicate analysis now decode images in background work. Wheel
handlers update the viewport and queue only the latest needed images; obsolete
requests are discarded. A memory-only LRU thumbnail cache (up to 128 entries /
48 MiB retained cache data) is shared across gallery and album covers, with nearby
rows prefetched. Large-image decode jobs are serialized to limit peak memory.
Thumbnail rotation happens after shrinking instead of rotating a full-size
original first. Album counts and cover choices are computed when the library
changes, rather than rescanning the library while painting. Grid scrolling avoids
control re-layout, and gallery paints use a back buffer and dirty-tile clipping.

Full-size viewing opens immediately, reusing an available thumbnail while the
original loads. Imports and duplicate checks retain progress/cancel behavior.
Photo read permits are bound to one authenticated object, hold only its data key,
and are revoked on vault lock, session expiry, replacement, or drop. Cached
pixels and pending work are cleared when locking; purging removes the photo's
thumbnail cache entries. No plaintext thumbnail files are created.

Performance regression checks cover latest-viewport coalescing, cache bounds and
reuse, rotation/Trash separation, skipped canceled work, real background decode,
and read-permit authentication/revocation. An opt-in generated-photo timing check
is available with `cargo test -p slate-windows compare_synchronous_decoding_with_coalesced_scroll_scheduling -- --ignored --nocapture`.
This is a Windows performance update; vault and cloud data formats are unchanged.


### Windows 0.7.2 — precise dragging and retained thumbnails

Windows-only update; Android and shared-vault/Drive formats are unchanged.
Drag either half of a thumbnail (or list row) to choose before/after, with a blue
insertion marker and a floating preview. Gaps resolve to the nearest insertion
position. Holding a drag near the gallery top/bottom scrolls through the library;
Escape cancels without saving. Changes still use the existing manual order sync.

Visible previews load first. After a short idle delay, Slate preloads the remaining
photos in the unlocked vault, including Trash. Scrolling reprioritizes visible work;
opening the viewer, importing, or leaving the gallery pauses queued preloading.
One 320-pixel preview serves grid/list sizes and remains in memory until locking,
switching vaults, or closing Slate. This replaces the previous 128-entry/48 MiB
retention limit. Memory use grows with the library (up to 400 KiB per square preview);
full-resolution viewer frames are still loaded on demand.

Windows stores disposable encrypted previews in each local vault's
`windows-thumbnails-v1` directory. A separate random cache key is wrapped by that
vault; it is available only after unlocking. Authenticated previews bind to source
object header, size, modification time, and rotation. Cache corruption or a changed
source falls back to the original; no plaintext preview files are written. This
local cache is excluded from cloud synchronization and permanent deletion removes
cached rotation variants. First-use generation still reads the originals; later
launches can load the small encrypted previews instead.

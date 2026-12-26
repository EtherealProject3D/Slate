use super::shared::{CloudResult, Transfer, ask, progress};
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc,
};
#[derive(Clone, Serialize, Deserialize)]
struct Prepared {
    plan: slate_core::SyncPlan,
    cloud: Inventory,
    changes: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Inventory {
    parent: String,
    folder: Option<String>,
    namespace: String,
    prefix: String,
    rows: Vec<drive::SyncFile>,
    legacy: Vec<drive::SyncFile>,
}
#[derive(Serialize, Deserialize)]
struct Outcome {
    prepared: Option<Prepared>,
    message: String,
    failed: usize,
}
fn describe(plan: &slate_core::SyncPlan) -> String {
    if plan.upload_photos.is_empty()
        && plan.download_photos.is_empty()
        && plan.upload_records.is_empty()
        && plan.download_records == 0
        && plan.missing_photos.is_empty()
        && plan.conflicts.is_empty()
    {
        return "Everything is backed up and up to date.".into();
    }
    format!(
        "Upload {} photos and {} library changes. Download {} photos and {} library changes. {} unavailable photos; {} conflicts.",
        plan.upload_photos.len(),
        plan.upload_records.len(),
        plan.download_photos.len(),
        plan.download_records,
        plan.missing_photos.len(),
        plan.conflicts.len()
    )
}
fn rows(drive: &drive::SavedDrive) -> CloudResult<Vec<drive::SyncFile>> {
    let mut rows = drive.records("", false)?;
    rows.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    Ok(rows)
}
const CATALOG: &str = "slate-catalog-v1-";
fn catalog_meta(name: &str) -> Option<(usize, &str)> {
    let (count, hash) = name.strip_prefix(CATALOG)?.split_once('-')?;
    if count.len() > 6 || !count.bytes().all(|b| b.is_ascii_digit()) || !valid_hash(hash, 64) {
        return None;
    }
    let count = count.parse().ok()?;
    (1..=100_000).contains(&count).then_some((count, hash))
}

pub(super) fn publish_catalog(
    drive: &drive::SavedDrive,
    send: &mpsc::Sender<shared::SyncCall>,
    cancel: &AtomicBool,
    known: Vec<String>,
) {
    // The individual cloud records remain authoritative. An interrupted
    // publication must never invalidate a successful backup.
    if known.is_empty()
        || progress(
            send,
            cancel,
            "Preparing the encrypted backup catalog…".into(),
        )
        .is_err()
    {
        return;
    }
    let Ok(bundle) = ask(send, cancel, 96, "", known.join("\n").into_bytes()) else {
        return;
    };
    let Some(count) = bundle
        .get(8..12)
        .and_then(|n| n.try_into().ok())
        .map(u32::from_le_bytes)
    else {
        return;
    };
    let name = format!(
        "{CATALOG}{count}-{}",
        slate_core::hex(&Sha256::digest(&bundle))
    );
    if !cancel.load(Ordering::Relaxed) {
        let _ = drive.put_record(&name, &bundle, false);
    }
}

fn stage_changes(
    drive: &drive::SavedDrive,
    send: &mpsc::Sender<shared::SyncCall>,
    cancel: &AtomicBool,
    inventory: &[drive::SyncFile],
    records: &BTreeMap<String, drive::SyncFile>,
    changes: &[String],
) -> CloudResult<()> {
    if changes.is_empty() {
        return Ok(());
    }
    progress(
        send,
        cancel,
        "Checking previously downloaded changes…".into(),
    )?;
    let mut staged: BTreeSet<_> = String::from_utf8(ask(send, cancel, 98, "", vec![])?)
        .map_err(|_| "Invalid saved library changes.")?
        .lines()
        .map(str::to_owned)
        .collect();
    let catalog = inventory
        .iter()
        .filter_map(|file| catalog_meta(&file.name).map(|(count, hash)| (count, hash, file)))
        .max_by_key(|row| row.0);
    if changes.iter().filter(|id| !staged.contains(*id)).count() >= 4
        && let Some((_, hash, file)) = catalog
    {
        progress(send, cancel, "Opening the encrypted backup catalog…".into())?;
        // Older, partial and damaged catalogs are safe to ignore. Each staged
        // record is authenticated again in the scope of the unlocked vault.
        if let Ok(blob) = drive.record(file, slate_core::MAX_MEDIA)
            && slate_core::hex(&Sha256::digest(&blob)) == hash
        {
            let ids = String::from_utf8(ask(send, cancel, 97, "", blob)?)
                .map_err(|_| "Invalid catalog response.")?;
            staged.extend(ids.lines().map(str::to_owned));
        }
    }
    let missing: Vec<_> = changes.iter().filter(|id| !staged.contains(*id)).collect();
    let mut done = changes.len() - missing.len();
    for batch in missing.chunks(4) {
        progress(
            send,
            cancel,
            format!(
                "Reading library changes: {done} of {} ready…",
                changes.len()
            ),
        )?;
        // Bound simultaneous requests to four. The existing UI channel still
        // serializes vault access, and each success survives a canceled batch.
        std::thread::scope(|scope| -> CloudResult<()> {
            let mut readers = Vec::new();
            for &id in batch {
                let file = &records[id];
                readers.push(scope.spawn(move || -> CloudResult<()> {
                    if cancel.load(Ordering::Relaxed) {
                        return Err("Sync canceled.");
                    }
                    let blob = drive.record(file, 1024)?;
                    if slate_core::hex(&Sha256::digest(&blob)) != *id
                        || ask(send, cancel, 99, "", blob)? != id.as_bytes()
                    {
                        return Err("Invalid library record.");
                    }
                    Ok(())
                }));
            }
            for reader in readers {
                reader
                    .join()
                    .map_err(|_| "Could not read a library change.")??;
            }
            Ok(())
        })?;
        done += batch.len();
    }
    progress(
        send,
        cancel,
        format!("Verified {done} library changes. Preparing the preview…"),
    )
}

fn valid_hash(id: &str, length: usize) -> bool {
    id.len() == length
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn photo_id(file: &drive::SyncFile) -> Option<&str> {
    file.name
        .strip_suffix(".vobj")
        .filter(|id| valid_hash(id, 32))
}

const MIGRATED: &str = "slate-migration-v1";

fn inventory(
    drive: &mut drive::SavedDrive,
    send: &mpsc::Sender<shared::SyncCall>,
    cancel: &AtomicBool,
) -> CloudResult<Inventory> {
    progress(send, cancel, "Finding this vault in Google Drive…".into())?;
    let vault =
        String::from_utf8(ask(send, cancel, 33, "", vec![])?).map_err(|_| "Invalid vault.")?;
    let namespace =
        String::from_utf8(ask(send, cancel, 47, "", vec![])?).map_err(|_| "Invalid namespace.")?;
    let prefix = format!("slate-sync-{vault}-change-");
    let parent = drive.folder_id().to_owned();
    let folder = drive
        .find_scope(&namespace)?
        .then(|| drive.folder_id().to_owned());
    progress(send, cancel, "Checking the backup list…".into())?;
    let rows = if folder.is_some() {
        rows(drive)?
    } else {
        Vec::new()
    };
    let mut legacy = Vec::new();
    if !rows.iter().any(|file| file.name == MIGRATED) {
        // The old parent may contain photos from other vaults. Only look for
        // its objects when this vault also has journal entries in that folder.
        legacy = drive.parent_records(&prefix)?;
        if !legacy.is_empty() {
            progress(
                send,
                cancel,
                "Checking earlier backups for this vault…".into(),
            )?;
            legacy.extend(
                drive
                    .parent_records("")?
                    .into_iter()
                    .filter(|file| photo_id(file).is_some()),
            );
            legacy.sort_by(|a, b| a.id.cmp(&b.id));
        }
    }
    Ok(Inventory {
        parent,
        folder,
        namespace,
        prefix,
        rows,
        legacy,
    })
}

fn open_upload_destination(
    drive: &mut drive::SavedDrive,
    send: &mpsc::Sender<shared::SyncCall>,
    cancel: &AtomicBool,
    cloud: &Inventory,
) -> CloudResult<()> {
    progress(send, cancel, "Opening this vault’s backup folder…".into())?;
    if cloud.folder.is_none() {
        drive.scope(&cloud.namespace)?;
        if !rows(drive)?.is_empty() {
            return Err("The backup folder changed. Check changes again.");
        }
    }
    if cloud.rows.iter().any(|file| file.name == MIGRATED) {
        return Ok(());
    }
    // Copy only after the user asks to upload. Never remove originals or
    // mark migration complete before all matching copies have succeeded.
    let present: BTreeSet<_> = cloud.rows.iter().map(|file| file.name.as_str()).collect();
    for (i, file) in cloud.legacy.iter().enumerate() {
        if present.contains(file.name.as_str()) {
            continue;
        }
        progress(
            send,
            cancel,
            format!(
                "Checking earlier backups: {} of {}…",
                i + 1,
                cloud.legacy.len()
            ),
        )?;
        if let Some(id) = file.name.strip_prefix(&cloud.prefix) {
            let blob = drive.record(file, 1024)?;
            if slate_core::hex(&Sha256::digest(&blob)) != id {
                return Err("Invalid library record.");
            }
            drive.put_record(&file.name, &blob, false)?;
        } else if let Some(id) = photo_id(file) {
            let blob = drive.record(file, slate_core::MAX_ENVELOPE)?;
            if ask(send, cancel, 48, id, blob.clone())? == [1] {
                drive.put_record(&file.name, &blob, false)?;
            }
        }
    }
    progress(send, cancel, "Finishing backup folder setup…".into())?;
    drive.put_record(MIGRATED, b"complete", false)
}

fn prepare(
    drive: &drive::SavedDrive,
    send: &mpsc::Sender<shared::SyncCall>,
    cancel: &AtomicBool,
    cloud: Inventory,
) -> CloudResult<Prepared> {
    progress(send, cancel, "Checking new library changes…".into())?;
    let local: BTreeSet<_> = String::from_utf8(ask(send, cancel, 34, "", vec![])?)
        .map_err(|_| "Invalid journal.")?
        .lines()
        .map(str::to_owned)
        .collect();
    let mut records = BTreeMap::<String, drive::SyncFile>::new();
    let mut photos = BTreeMap::new();
    for row in cloud.legacy.iter().chain(&cloud.rows) {
        if let Some(id) = row.name.strip_prefix(&cloud.prefix) {
            if !valid_hash(id, 64) {
                return Err("Invalid library change name in Drive.");
            }
            if let Some(previous) = records.insert(id.to_owned(), row.clone())
                && previous.md5_checksum != row.md5_checksum
            {
                return Err("Conflicting library records. Run full verification.");
            }
        } else if let Some(id) = photo_id(row)
            && let Some(previous) = photos.insert(id.to_owned(), row.md5_checksum.clone())
            && previous != row.md5_checksum
        {
            return Err("Conflicting photo backups. Review Manage backups.");
        }
    }
    let changes: Vec<_> = records
        .keys()
        .filter(|id| !local.contains(*id))
        .cloned()
        .collect();
    stage_changes(drive, send, cancel, &cloud.rows, &records, &changes)?;
    let input = slate_core::PlanInput {
        remote_ids: records.keys().cloned().collect(),
        changes: Vec::new(),
        photos,
    };
    progress(
        send,
        cancel,
        "Reusing verified backups; checking new or changed files…".into(),
    )?;
    let bytes = serde_json::to_vec(&input).map_err(|_| "Invalid inventory.")?;
    let needed: Vec<_> = String::from_utf8(ask(send, cancel, 83, "", vec![])?)
        .map_err(|_| "Invalid manifest.")?
        .lines()
        .map(str::to_owned)
        .collect();
    for (batch, ids) in needed.chunks(8).enumerate() {
        progress(
            send,
            cancel,
            format!(
                "Verifying new or changed files: {} of {}…",
                ((batch + 1) * 8).min(needed.len()),
                needed.len()
            ),
        )?;
        ask(send, cancel, 84, "", ids.join("\n").into_bytes())?;
    }
    let plan = serde_json::from_slice(&ask(send, cancel, 82, "", bytes)?)
        .map_err(|_| "Invalid transfer plan.")?;
    Ok(Prepared {
        plan,
        cloud,
        changes,
    })
}
pub(super) fn transfer(
    root: &std::path::Path,
    send: &mpsc::Sender<shared::SyncCall>,
    cancel: &AtomicBool,
    direction: Transfer,
    parent: String,
    prepared: Option<Vec<u8>>,
) -> CloudResult<Vec<u8>> {
    progress(send, cancel, "Connecting to Google Drive…".into())?;
    let mut drive = drive::SavedDrive::connect(root)?.ok_or("Connect Google Drive first.")?;
    if !parent.is_empty() && drive.folder_id() != parent {
        drive.use_folder(root, &parent)?;
    }
    let cloud = inventory(&mut drive, send, cancel)?;
    if matches!(direction, Transfer::Verify) {
        progress(
            send,
            cancel,
            "Full verification: authenticating local files and library records…".into(),
        )?;
        ask(send, cancel, 81, "journal", vec![])?;
        let local: Vec<_> = String::from_utf8(ask(send, cancel, 40, "", vec![])?)
            .map_err(|_| "Invalid library.")?
            .lines()
            .map(str::to_owned)
            .collect();
        for (i, id) in local.iter().enumerate() {
            progress(
                send,
                cancel,
                format!(
                    "Full verification: local photo {} of {}…",
                    i + 1,
                    local.len()
                ),
            )?;
            ask(send, cancel, 81, id, vec![])?;
        }
        let checked = prepare(&drive, send, cancel, cloud)?;
        // Do not download unrelated vaults' photos for verification. A legacy
        // object must have a corresponding local file or authenticated change.
        let relevant: BTreeSet<_> = local
            .iter()
            .chain(&checked.plan.download_photos)
            .chain(&checked.plan.conflicts)
            .map(String::as_str)
            .collect();
        let files: Vec<_> = checked
            .cloud
            .rows
            .iter()
            .filter(|file| photo_id(file).is_some())
            .chain(
                checked
                    .cloud
                    .legacy
                    .iter()
                    .filter(|file| photo_id(file).is_some_and(|id| relevant.contains(id))),
            )
            .collect();
        let mut failed = 0;
        for (i, file) in files.iter().enumerate() {
            progress(
                send,
                cancel,
                format!(
                    "Full verification: cloud photo {} of {}…",
                    i + 1,
                    files.len()
                ),
            )?;
            let result = (|| {
                let bytes = drive.record(file, slate_core::MAX_ENVELOPE)?;
                if ask(send, cancel, 48, file.name.trim_end_matches(".vobj"), bytes)?.first()
                    != Some(&1)
                {
                    return Err("Backup authentication failed.");
                }
                Ok(())
            })();
            if result.is_err() {
                failed += 1;
            }
        }
        return serde_json::to_vec(&Outcome {
            prepared: None,
            message: format!(
                "Full verification finished: {} cloud photos checked; {failed} failed.",
                files.len()
            ),
            failed,
        })
        .map_err(|_| "Couldn’t report verification.");
    }
    let preview = matches!(direction, Transfer::Preview | Transfer::Status);
    let plan = if preview {
        prepare(&drive, send, cancel, cloud)?
    } else if let Some(prepared) = prepared {
        let old: Prepared =
            serde_json::from_slice(&prepared).map_err(|_| "Check changes again.")?;
        if old.cloud != cloud {
            let fresh = prepare(&drive, send, cancel, cloud)?;
            return serde_json::to_vec(&Outcome {
                message: format!(
                    "The backup has changed. Review the updated preview. {}",
                    describe(&fresh.plan)
                ),
                prepared: Some(fresh),
                failed: 0,
            })
            .map_err(|_| "Invalid preview.");
        }
        old
    } else {
        prepare(&drive, send, cancel, cloud)?
    };
    if preview {
        return serde_json::to_vec(&Outcome {
            message: describe(&plan.plan),
            prepared: Some(plan),
            failed: 0,
        })
        .map_err(|_| "Invalid preview.");
    }
    if !plan.plan.conflicts.is_empty() {
        return Err(
            "Some backups conflict with this device. Run Full verification before syncing.",
        );
    }
    let upload = matches!(direction, Transfer::UploadOnly | Transfer::Sync);
    let download = !matches!(direction, Transfer::UploadOnly);
    if upload {
        open_upload_destination(&mut drive, send, cancel, &plan.cloud)?;
    }
    let mut failed = 0;
    let mut uploaded = 0;
    let mut downloaded = 0;
    if download {
        for (index, batch) in plan.changes.chunks(64).enumerate() {
            progress(
                send,
                cancel,
                format!(
                    "Applying library changes: {} of {} ready…",
                    index * 64,
                    plan.changes.len()
                ),
            )?;
            let more = if (index + 1) * 64 < plan.changes.len() {
                "more"
            } else {
                ""
            };
            ask(send, cancel, 100, more, batch.join("\n").into_bytes())?;
        }
        ask(send, cancel, 44, "", vec![])?;
    }
    if upload {
        for (i, id) in plan.plan.upload_records.iter().enumerate() {
            progress(
                send,
                cancel,
                format!(
                    "Uploading library change {} of {}…",
                    i + 1,
                    plan.plan.upload_records.len()
                ),
            )?;
            let blob = ask(send, cancel, 35, id, vec![])?;
            drive.put_missing_record(&format!("{}{id}", plan.cloud.prefix), &blob, false)?;
        }
        let known: BTreeSet<_> = plan
            .cloud
            .rows
            .iter()
            .chain(&plan.cloud.legacy)
            .filter_map(|row| row.name.strip_prefix(&plan.cloud.prefix).map(str::to_owned))
            .chain(plan.plan.upload_records.iter().cloned())
            .collect();
        if !plan.plan.upload_records.is_empty()
            || !plan
                .cloud
                .rows
                .iter()
                .any(|row| catalog_meta(&row.name).is_some_and(|(count, _)| count == known.len()))
        {
            publish_catalog(&drive, send, cancel, known.into_iter().collect());
        }
    }
    if upload {
        for (i, id) in plan.plan.upload_photos.iter().enumerate() {
            progress(
                send,
                cancel,
                format!(
                    "Uploading photo {} of {}…",
                    i + 1,
                    plan.plan.upload_photos.len()
                ),
            )?;
            let result = (|| {
                let blob = ask(send, cancel, 38, id, vec![])?;
                drive.put_missing_record(&format!("{id}.vobj"), &blob, false)
            })();
            if result.is_ok() {
                uploaded += 1;
            } else {
                failed += 1;
            }
        }
    }
    if download {
        let files: BTreeMap<_, _> = plan
            .cloud
            .legacy
            .iter()
            .chain(&plan.cloud.rows)
            .filter_map(|row| photo_id(row).map(|id| (id, row)))
            .collect();
        for (i, id) in plan.plan.download_photos.iter().enumerate() {
            progress(
                send,
                cancel,
                format!(
                    "Downloading photo {} of {}…",
                    i + 1,
                    plan.plan.download_photos.len()
                ),
            )?;
            let result = (|| {
                let file = files.get(id.as_str()).ok_or("Backup unavailable.")?;
                let blob = drive.record(file, slate_core::MAX_ENVELOPE)?;
                ask(send, cancel, 41, id, blob)?;
                Ok::<_, &'static str>(())
            })();
            if result.is_ok() {
                downloaded += 1;
            } else {
                failed += 1;
            }
        }
        progress(send, cancel, "Updating the local photo library…".into())?;
        ask(send, cancel, 39, "", vec![])?;
    }
    let unavailable = plan.plan.missing_photos.len();
    serde_json::to_vec(&Outcome{prepared:None,message:format!("Finished: {uploaded} photos uploaded, {downloaded} downloaded; {failed} failed; {unavailable} unavailable. Successful items won’t be repeated."),failed:failed+unavailable}).map_err(|_|"Couldn’t report sync.")
}
impl App {
    pub(super) fn transfer_marker(&mut self) -> Option<PathBuf> {
        self.store
            .cloud_namespace()
            .ok()
            .map(|namespace| self.root.join(format!("transfer-{namespace}")))
    }
    pub(super) fn interrupted_transfer(&mut self) -> Option<Transfer> {
        match fs::read_to_string(self.transfer_marker()?).ok()?.as_str() {
            "sync" => Some(Transfer::Sync),
            "upload" => Some(Transfer::UploadOnly),
            "download" => Some(Transfer::DownloadOnly),
            _ => None,
        }
    }
    pub(super) fn complete_smart_sync(
        &mut self,
        result: CloudResult<Vec<u8>>,
        direction: Transfer,
    ) {
        let outcome = result.and_then(|bytes| {
            serde_json::from_slice::<Outcome>(&bytes).map_err(|_| "Couldn’t read sync result.")
        });
        match outcome {
            Ok(outcome) => {
                if matches!(direction, Transfer::Status) {
                    self.shared.prepared = None;
                    self.drive_page();
                    text(self.status, &outcome.message);
                    return;
                }
                if outcome.failed == 0
                    && outcome.prepared.is_none()
                    && !matches!(direction, Transfer::Verify)
                    && let Some(path) = self.transfer_marker()
                {
                    let _ = fs::remove_file(path);
                }
                self.shared.retry = self.interrupted_transfer().is_some();
                if let Some(prepared) = outcome.prepared {
                    self.shared.prepared = serde_json::to_vec(&prepared).ok();
                    self.page(Screen::SyncPreview, &outcome.message);
                } else {
                    self.shared.prepared = None;
                    self.backup = drive::BackupCheck::default();
                    if outcome.failed == 0
                        && !matches!(direction, Transfer::Verify)
                        && let Ok(namespace) = self.store.cloud_namespace()
                    {
                        let seconds = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        for side in ["upload", "download"] {
                            if (side == "upload" && !matches!(direction, Transfer::DownloadOnly))
                                || (side == "download"
                                    && !matches!(direction, Transfer::UploadOnly))
                            {
                                let _ = fs::write(
                                    self.root.join(format!("backup-{namespace}-{side}")),
                                    seconds.to_string(),
                                );
                            }
                        }
                    }
                    self.drive_page();
                    text(self.status, &outcome.message);
                }
            }
            Err(error) => {
                self.shared.retry = self.interrupted_transfer().is_some();
                let _ = self.store.resume_sync();
                self.drive_page();
                text(self.status, error);
            }
        }
        self.render();
    }
    pub(super) fn sync_flow_command(&mut self, id: usize) -> Result<()> {
        match id {
            111 => {
                self.shared.prepared = None;
                self.start_shared_transfer(Transfer::Status);
            }
            93 => {
                self.shared.prepared = None;
                self.start_shared_transfer(Transfer::Preview);
            }
            94 => self.start_shared_transfer(Transfer::Sync),
            95 => self.start_shared_transfer(Transfer::UploadOnly),
            96 => self.start_shared_transfer(Transfer::DownloadOnly),
            97 => {
                self.shared.prepared = None;
                self.page(Screen::SyncOptions,"Upload only sends local edits; Download only applies cloud edits here. Full verification checks every local and backed-up file and can take longer.");
            }
            98 => {
                self.shared.prepared = None;
                self.start_shared_transfer(Transfer::Verify);
            }
            99 => {
                self.shared.prepared = None;
                if let Some(direction) = self.interrupted_transfer() {
                    self.start_shared_transfer(direction);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

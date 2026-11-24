use super::shared::{CloudResult, Transfer, ask, progress};
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc,
};
#[derive(Clone, Serialize, Deserialize)]
struct Prepared {
    plan: slate_core::SyncPlan,
    rows: Vec<drive::SyncFile>,
    changes: Vec<(String, Vec<u8>)>,
    prefix: String,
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
fn prepare(
    drive: &mut drive::SavedDrive,
    send: &mpsc::Sender<shared::SyncCall>,
    cancel: &AtomicBool,
) -> CloudResult<Prepared> {
    progress(send, cancel, "Checking new library changes…".into())?;
    let vault =
        String::from_utf8(ask(send, cancel, 33, "", vec![])?).map_err(|_| "Invalid vault.")?;
    let namespace =
        String::from_utf8(ask(send, cancel, 47, "", vec![])?).map_err(|_| "Invalid namespace.")?;
    drive.scope(&namespace)?;
    let local: BTreeSet<_> = String::from_utf8(ask(send, cancel, 34, "", vec![])?)
        .map_err(|_| "Invalid journal.")?
        .lines()
        .map(str::to_owned)
        .collect();
    let prefix = format!("slate-sync-{vault}-change-");
    if !rows(drive)?
        .iter()
        .any(|row| row.name == "slate-migration-v1")
    {
        for file in drive.parent_records()? {
            if file.name.starts_with(&prefix) {
                let blob = drive.record(&file, 1024)?;
                drive.put_record(&file.name, &blob, false)?;
            } else if let Some(id) = file.name.strip_suffix(".vobj") {
                progress(send, cancel, "One-time conversion of older backups…".into())?;
                let blob = drive.record(&file, slate_core::MAX_ENVELOPE)?;
                if ask(send, cancel, 48, id, blob.clone())? == [1] {
                    drive.put_record(&file.name, &blob, false)?;
                }
            }
        }
        drive.put_record("slate-migration-v1", b"complete", false)?;
    }
    let inventory = rows(drive)?;
    let mut records = BTreeMap::<String, drive::SyncFile>::new();
    let mut photos = BTreeMap::new();
    for row in &inventory {
        if let Some(id) = row.name.strip_prefix(&prefix) {
            if let Some(previous) = records.insert(id.to_owned(), row.clone())
                && previous.md5_checksum != row.md5_checksum
            {
                return Err("Conflicting library records. Run full verification.");
            }
        } else if let Some(id) = row.name.strip_suffix(".vobj")
            && let Some(previous) = photos.insert(id.to_owned(), row.md5_checksum.clone())
            && previous != row.md5_checksum
        {
            return Err("Conflicting photo backups. Review Manage backups.");
        }
    }
    let mut changes = Vec::new();
    for (id, row) in &records {
        if !local.contains(id) {
            changes.push((id.clone(), drive.record(row, 1024)?));
        }
    }
    let input = slate_core::PlanInput {
        remote_ids: records.keys().cloned().collect(),
        changes: changes.iter().map(|(_, blob)| blob.clone()).collect(),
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
        rows: inventory,
        changes,
        prefix,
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
    let mut drive = drive::SavedDrive::connect(root)?.ok_or("Connect Google Drive first.")?;
    if !parent.is_empty() && drive.folder_id() != parent {
        drive.use_folder(root, &parent)?;
    }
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
        let namespace =
            String::from_utf8(ask(send, cancel, 47, "", vec![])?).map_err(|_| "Invalid vault.")?;
        drive.scope(&namespace)?;
        let all = rows(&drive)?;
        let files: Vec<_> = all
            .iter()
            .filter(|row| row.name.ends_with(".vobj"))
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
    let namespace =
        String::from_utf8(ask(send, cancel, 47, "", vec![])?).map_err(|_| "Invalid vault.")?;
    drive.scope(&namespace)?;
    let plan = if matches!(direction, Transfer::Preview) {
        prepare(&mut drive, send, cancel)?
    } else if let Some(prepared) = prepared {
        let old: Prepared =
            serde_json::from_slice(&prepared).map_err(|_| "Check changes again.")?;
        if rows(&drive)? != old.rows {
            let fresh = prepare(&mut drive, send, cancel)?;
            return serde_json::to_vec(&Outcome {
                message: format!(
                    "Cloud changes changed. Review the updated preview. {}",
                    describe(&fresh.plan)
                ),
                prepared: Some(fresh),
                failed: 0,
            })
            .map_err(|_| "Invalid preview.");
        }
        old
    } else {
        prepare(&mut drive, send, cancel)?
    };
    if matches!(direction, Transfer::Preview) {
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
    let upload = !matches!(direction, Transfer::DownloadOnly);
    let download = !matches!(direction, Transfer::UploadOnly);
    let mut failed = 0;
    let mut uploaded = 0;
    let mut downloaded = 0;
    if download {
        for (id, blob) in &plan.changes {
            if ask(send, cancel, 36, "", blob.clone())? != id.as_bytes() {
                return Err("Invalid library record.");
            }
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
            drive.put_missing_record(&format!("{}{id}", plan.prefix), &blob, false)?;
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
                let file = plan
                    .rows
                    .iter()
                    .find(|r| r.name == format!("{id}.vobj"))
                    .ok_or("Backup unavailable.")?;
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
        ask(send, cancel, 39, "", vec![])?;
    }
    let unavailable = plan.plan.missing_photos.len();
    serde_json::to_vec(&Outcome{prepared:None,message:format!("Finished: {uploaded} photos uploaded, {downloaded} downloaded; {failed} failed; {unavailable} unavailable. Successful items won’t be repeated."),failed:failed+unavailable}).map_err(|_|"Couldn’t report sync.")
}
impl App {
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
                self.shared.retry = outcome.failed > 0;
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
                self.shared.retry = true;
                let _ = self.store.resume_sync();
                self.drive_page();
                text(self.status, error);
            }
        }
        self.render();
    }
    pub(super) fn sync_flow_command(&mut self, id: usize) -> Result<()> {
        match id {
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
                self.start_shared_transfer(Transfer::Sync);
            }
            _ => {}
        }
        Ok(())
    }
}

use std::{
    collections::HashSet,
    sync::{Arc, mpsc},
    thread,
};

use super::*;

pub(super) const LIST_ID: usize = 104;

#[derive(Default)]
pub(super) struct Restore {
    entries: Vec<(String, drive::RemoteBackup)>,
    job: Option<Job>,
}

impl Restore {
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }
}

enum Request {
    Scan(HashSet<String>),
    Restore(Vec<(String, drive::RemoteBackup)>),
}

enum Event {
    Count(usize),
    File(
        String,
        drive::RemoteBackup,
        std::result::Result<Vec<u8>, &'static str>,
    ),
    Done(std::result::Result<(), &'static str>),
}

struct Job {
    canceled: Arc<AtomicBool>,
    events: mpsc::Receiver<Event>,
    restoring: bool,
    total: usize,
    completed: usize,
    restored: usize,
    skipped: usize,
    failed: usize,
}

impl Job {
    fn start(root: PathBuf, namespace: String, request: Request) -> Self {
        let restoring = matches!(request, Request::Restore(_));
        let canceled = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&canceled);
        let (send, events) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let result = transfer(&root, &namespace, request, &worker_cancel, &send);
            let _ = send.send(Event::Done(result));
        });
        Self {
            canceled,
            events,
            restoring,
            total: 0,
            completed: 0,
            restored: 0,
            skipped: 0,
            failed: 0,
        }
    }

    fn summary(&self) -> String {
        format!(
            "{} restored · {} already local · {} could not be restored",
            self.restored, self.skipped, self.failed
        )
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Relaxed);
    }
}

fn transfer(
    root: &std::path::Path,
    namespace: &str,
    request: Request,
    canceled: &AtomicBool,
    events: &mpsc::SyncSender<Event>,
) -> std::result::Result<(), &'static str> {
    let mut drive =
        drive::SavedDrive::connect(root)?.ok_or("Connect Google Drive before restoring photos.")?;
    if canceled.load(Ordering::Relaxed) {
        return Ok(());
    }
    drive.scope(namespace)?;
    let empty = HashSet::new();
    let excluded = match &request {
        Request::Scan(excluded) => excluded,
        Request::Restore(_) => &empty,
    };
    let available = drive.backups(excluded, canceled)?;
    let entries: Vec<_> = match request {
        Request::Scan(_) => available
            .into_iter()
            .map(|(id, backup)| (id, backup, true))
            .collect(),
        Request::Restore(selected) => selected
            .into_iter()
            .map(|(id, backup)| {
                let matches = available.get(&id) == Some(&backup);
                (id, backup, matches)
            })
            .collect(),
    };
    if events.send(Event::Count(entries.len())).is_err() {
        return Ok(());
    }
    for (id, backup, matches) in entries {
        if canceled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let result = if matches {
            drive.download(&backup)
        } else {
            Err("This backup changed or is no longer available.")
        };
        if events.send(Event::File(id, backup, result)).is_err() {
            return Ok(());
        }
    }
    Ok(())
}

impl App {
    pub(super) fn clear_drive_restore(&mut self) {
        self.drive_restore = Restore::default();
        unsafe {
            SendMessageW(self.flow.restore_list, LB_RESETCONTENT, 0, 0);
        }
    }

    pub(super) fn open_drive_restore(&mut self) -> Result<()> {
        let excluded = self
            .store
            .list()?
            .into_iter()
            .chain(self.store.recently_deleted()?)
            .collect();
        self.clear_drive_restore();
        self.drive_restore.job = Some(Job::start(
            self.root.clone(),
            self.store.cloud_namespace()?,
            Request::Scan(excluded),
        ));
        self.page(
            Screen::DriveRestore,
            "Looking for encrypted backups in your saved Drive folder…",
        );
        Ok(())
    }

    pub(super) fn drive_restore_selection_changed(&mut self) {
        if self.flow.screen == Screen::DriveRestore {
            self.activity();
            self.render();
        }
    }

    pub(super) fn start_drive_restore(&mut self) -> Result<()> {
        if self.drive_restore.busy() {
            return Ok(());
        }
        let list = self.flow.restore_list;
        let selected: Vec<_> = self
            .drive_restore
            .entries
            .iter()
            .enumerate()
            .filter(|(row, _)| unsafe { SendMessageW(list, LB_GETSEL, *row, 0) } > 0)
            .map(|(_, entry)| entry.clone())
            .collect();
        if selected.is_empty() {
            return Ok(());
        }
        if self.store.list()?.len() + selected.len() > 10_000 {
            text(
                self.status,
                "Select fewer photos to stay within the 10,000-photo vault limit.",
            );
            return Ok(());
        }
        self.drive_restore.job = Some(Job::start(
            self.root.clone(),
            self.store.cloud_namespace()?,
            Request::Restore(selected),
        ));
        self.page(
            Screen::DriveRestore,
            "Preparing to restore selected photos…",
        );
        Ok(())
    }

    pub(super) fn leave_drive_restore(&mut self) {
        let message = self
            .drive_restore
            .job
            .as_ref()
            .filter(|job| job.restoring)
            .map(|job| format!("Restore stopped. {}", job.summary()));
        if message.is_some() {
            self.backup = drive::BackupCheck::default();
        }
        self.clear_drive_restore();
        self.drive_page();
        if let Some(message) = message {
            text(self.status, &message);
        }
    }

    pub(super) fn poll_drive_restore(&mut self) {
        let Some(job) = &mut self.drive_restore.job else {
            return;
        };
        let event = match job.events.try_recv() {
            Ok(event) => event,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Event::Done(Err("The backup connection ended. Try again."))
            }
        };
        match event {
            Event::Count(total) => {
                job.total = total;
                text(
                    self.status,
                    if job.restoring {
                        "Downloading selected backups…"
                    } else {
                        "Verifying backups for this vault…"
                    },
                );
            }
            Event::File(id, backup, downloaded) => {
                job.completed += 1;
                match downloaded {
                    Ok(bytes) if job.restoring => {
                        match self.store.restore_encrypted_object(&id, &bytes) {
                            Ok(true) => job.restored += 1,
                            Ok(false) => job.skipped += 1,
                            Err(VaultError::Locked) => {
                                self.lock();
                                return;
                            }
                            Err(_) => job.failed += 1,
                        }
                    }
                    Ok(bytes) => match self.store.inspect_encrypted_object(&id, &bytes) {
                        Ok(name) => {
                            let safe_name = Zeroizing::new(drive::display_name(&name));
                            let label =
                                Zeroizing::new(format!("{}  ·  {}", safe_name.as_str(), &id[..8]));
                            let row = unsafe {
                                SendMessageW(
                                    self.flow.restore_list,
                                    LB_ADDSTRING,
                                    0,
                                    wide(&label).as_ptr() as isize,
                                )
                            };
                            if row >= 0 {
                                self.drive_restore.entries.push((id, backup));
                            } else {
                                job.failed += 1;
                            }
                        }
                        Err(VaultError::Locked) => {
                            self.lock();
                            return;
                        }
                        Err(_) => job.failed += 1,
                    },
                    Err(_) => job.failed += 1,
                }
                let action = if job.restoring {
                    "Restoring"
                } else {
                    "Checking"
                };
                text(
                    self.status,
                    &format!("{action} backup {} of {}…", job.completed, job.total),
                );
            }
            Event::Done(result) => self.finish_drive_restore(result),
        }
    }

    fn finish_drive_restore(&mut self, result: std::result::Result<(), &'static str>) {
        let Some(job) = self.drive_restore.job.take() else {
            return;
        };
        let message = match (
            result,
            job.restoring,
            self.drive_restore.entries.len(),
            job.failed,
        ) {
            (Err(error), true, _, _) => format!("{error} {}", job.summary()),
            (Err(error), false, _, _) => error.into(),
            (Ok(()), true, _, _) => job.summary(),
            (Ok(()), false, 0, 0) => {
                "No backups to restore. Photos still in Slate’s Trash can be restored there.".into()
            }
            (Ok(()), false, count, 0) => {
                format!("{count} available. Click photos to select or deselect them.")
            }
            (Ok(()), false, count, failed) => format!(
                "{count} available · {failed} could not be verified. Click photos to select."
            ),
        };
        if job.restoring {
            self.backup = drive::BackupCheck::default();
            self.clear_drive_restore();
            self.drive_page();
            text(self.status, &message);
        } else {
            self.page(Screen::DriveRestore, &message);
        }
    }
}
